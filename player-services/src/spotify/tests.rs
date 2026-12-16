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
