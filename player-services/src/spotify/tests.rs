use super::*;
use serde_json::{Value, json};

fn item(id: &str, local: bool) -> Value {
    json!({"track": {
        "id":id,
        "is_local":local,
        "name":"Song",
        "artists":[{"name":"Artist"}],
        "album":{"name":"Album","images":[
            {"url":"https://i.scdn.co/image/big","width":640},
            {"url":"https://i.scdn.co/image/small","width":160}
        ]},
        "external_ids":{"isrc":"USAAA2400123"},
        "duration_ms":180000
    }})
}

#[test]
fn validates_raw_pagination_before_filtering_local_spotify_files() {
    let saved = json!({"items":[item("1234567890123456789012",false),item("local",true),{"track":null}],
        "next":"https://api.spotify.com/v1/me/tracks?offset=3&limit=3", "offset":0,"total":4});
    let mapped = serde_json::from_value::<SavedPage>(saved.clone())
        .unwrap()
        .into_likes(0, None)
        .unwrap();
    assert_eq!(mapped.next.as_deref(), Some("3:4"));
    assert_eq!(mapped.tracks.len(), 1);
    let meta = &mapped.tracks[0].metadata;
    assert_eq!(meta.duration_ms, Some(180_000));
    assert_eq!(meta.isrc.as_deref(), Some("USAAA2400123"));
    assert_eq!(
        meta.cover_url.as_deref(),
        Some("https://i.scdn.co/image/small")
    );
    for next in [
        Value::Null,
        json!("https://example.test/v1/me/tracks?offset=3"),
        json!("https://api.spotify.com/v1/me/tracks?offset=0"),
        json!("https://api.spotify.com/v1/me/tracks?offset=3&offset=0"),
    ] {
        let mut malformed = saved.clone();
        malformed["next"] = next;
        assert!(matches!(
            serde_json::from_value::<SavedPage>(malformed)
                .unwrap()
                .into_likes(0, None),
            Err(Error::InvalidResponse)
        ));
    }
    assert!(matches!(
        serde_json::from_value::<SavedPage>(saved)
            .unwrap()
            .into_likes(0, Some(5)),
        Err(Error::InvalidResponse)
    ));
}

#[test]
fn rejects_missing_remote_ids_and_unsafe_cover_urls() {
    let mut invalid = item("invalid", false);
    let track = serde_json::from_value::<SavedItem>(invalid.clone())
        .unwrap()
        .track
        .unwrap();
    assert!(matches!(track.into_track(), Err(Error::InvalidResponse)));
    invalid["track"]["id"] = json!("1234567890123456789012");
    invalid["track"]["album"]["images"] = json!([{"url":"http://127.0.0.1/","width":160}]);
    let track = serde_json::from_value::<SavedItem>(invalid)
        .unwrap()
        .track
        .unwrap()
        .into_track()
        .unwrap()
        .unwrap();
    assert_eq!(track.metadata.cover_url, None);
}

#[test]
fn begin_connect_replaces_pending_listener_and_retries_short_rate_limits() {
    use crate::Accounts;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    struct NoStore;
    impl CredentialStore for NoStore {
        fn load(&self) -> std::io::Result<Option<Vec<u8>>> {
            Ok(None)
        }
        fn store(&self, _payload: &mut [u8]) -> std::io::Result<()> {
            Ok(())
        }
        fn clear(&self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut spotify = Spotify::new_default(Box::new(NoStore)).unwrap();
    let first = spotify.begin_connect().unwrap();
    let second = spotify.begin_connect().unwrap();
    assert!(matches!(first, crate::Authorization::Browser { .. }));
    assert!(matches!(second, crate::Authorization::Browser { .. }));
    spotify.cancel_connect();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for status in ["429 Too Many Requests\r\nRetry-After: 0", "200 OK"] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 512];
            let _ = stream.read(&mut buf);
            let body = if status.starts_with("200") {
                r#"{"ok":true}"#
            } else {
                ""
            };
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    let url = format!("http://{addr}/test");
    let out: Value = crate::browser::send_with_backoff(|| agent.get(&url).call()).unwrap();
    assert_eq!(out["ok"], true);
    server.join().unwrap();

    let long_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let long_addr = long_listener.local_addr().unwrap();
    let long_server = std::thread::spawn(move || {
        let (mut stream, _) = long_listener.accept().unwrap();
        let mut buf = [0_u8; 512];
        let _ = stream.read(&mut buf);
        stream
            .write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 3600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
    });
    let long_url = format!("http://{long_addr}/long");
    let err =
        crate::browser::send_with_backoff::<Value>(|| agent.get(&long_url).call()).unwrap_err();
    assert_eq!(
        err,
        Error::RateLimited {
            retry_after: Some(std::time::Duration::from_secs(3600))
        }
    );
    long_server.join().unwrap();
}

#[test]
fn optional_spotify_fields_do_not_block_saved_tracks() {
    let mut raw = item("1234567890123456789012", false);
    raw["track"].as_object_mut().unwrap().remove("is_local");
    raw["track"]["external_ids"]["isrc"] = json!("invalid");
    raw["track"]["album"]["name"] = json!("");
    let track = serde_json::from_value::<SavedItem>(raw)
        .unwrap()
        .track
        .unwrap()
        .into_track()
        .unwrap()
        .unwrap();
    assert!(track.metadata.isrc.is_none());
    assert!(track.metadata.album.is_none());
    assert!(track.metadata.cover_url.is_some());
}

#[test]
fn tries_other_spotify_images_if_preferred_url_is_rejected() {
    let mut raw = item("1234567890123456789012", false);
    raw["track"]["album"]["images"][1]["url"] = json!("http://example.test/unsafe");
    let track = serde_json::from_value::<SavedItem>(raw)
        .unwrap()
        .track
        .unwrap()
        .into_track()
        .unwrap()
        .unwrap();
    assert_eq!(
        track.metadata.cover_url.as_deref(),
        Some("https://i.scdn.co/image/big")
    );
}
