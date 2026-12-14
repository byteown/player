use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
};

use super::*;

struct Cleanup(SessionVault);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = self.0.clear();
    }
}

fn future_expiry() -> i64 {
    std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() as i64 + 600
}

#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "needs an isolated Secret Service session"
)]
fn persists_offline_edits_and_reuses_the_frozen_request_after_lost_reply() {
    let token = "d".repeat(64);
    let session = serde_json::json!({"token":token, "expires_at":future_expiry()}).to_string();
    let initial = r#"{"revision":7,"tracks":[]}"#;
    let concurrent = r#"{"revision":9,"tracks":[{"service":"youtube","track_id":"second","title":"Another","artist":""}]}"#;
    let applied = r#"{"revision":10,"tracks":[{"service":"spotify","track_id":"first","title":"Saved","artist":""}]}"#;
    let latest = r#"{"revision":11,"tracks":[]}"#;
    let (url, server) = serve(
        vec![
            ("POST /v1/session", 200, session),
            ("GET /v2/sync", 200, initial.into()),
            ("GET /v2/sync", 204, String::new()),
            ("GET /v2/sync", 503, String::new()),
            ("GET /v2/sync", 503, String::new()),
            ("GET /v2/sync", 200, concurrent.into()),
            ("POST /v2/likes/changes", 503, String::new()),
            ("GET /v2/sync", 200, applied.into()),
            ("POST /v2/likes/changes", 200, r#"{"revision":10}"#.into()),
            ("GET /v2/sync", 200, latest.into()),
        ],
        token,
    );
    let _vault = Cleanup(SessionVault::new(&url));
    let cache = std::env::temp_dir().join(format!(
        "player-outbox-{}-{}.sqlite3",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    ));
    {
        let client = Client::new(&url, Some(cache.clone())).unwrap();
        client
            .sign_in("Listener".into(), "fixture password".into())
            .unwrap();
        assert!(client.library(false, Some(7)).unwrap().is_none());
        let change = Change::Like {
            track: Track {
                service: Service::Spotify,
                track_id: "first".into(),
                title: "Saved".into(),
                artist: String::new(),
            },
        };
        let result = client.change(7, change).unwrap().library;
        assert!(result.offline);
        assert_eq!(result.pending, 1);
        assert_eq!(result.snapshot.tracks[0].track_id, "first");
    }
    let client = Client::new(&url, Some(cache.clone())).unwrap();
    let offline = client.restore().unwrap().unwrap().library;
    assert!(offline.offline);
    assert_eq!(offline.pending, 1);
    let failed = client.library(true, None).unwrap().unwrap();
    assert!(failed.offline);
    assert_eq!(failed.pending, 1);
    assert_eq!(client.library(false, Some(7)).unwrap().unwrap().pending, 1);
    let online = client.library(true, None).unwrap().unwrap();
    assert!(!online.offline);
    assert_eq!(online.pending, 0);
    assert_eq!(online.snapshot.revision, 11);
    assert!(online.snapshot.tracks.is_empty());
    server.join().unwrap();
    std::fs::remove_file(cache).unwrap();
}

#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "needs an isolated Secret Service session"
)]
fn restores_desktop_session_and_revokes_it_on_signout() {
    let token = "b".repeat(64);
    let response = serde_json::json!({"token":token, "expires_at":future_expiry()}).to_string();
    let library = r#"{"revision":7,"tracks":[]}"#;
    let (url, server) = serve(
        vec![
            ("POST /v1/session", 200, response),
            ("GET /v1/likes", 200, library.into()),
            ("GET /v1/likes", 200, library.into()),
            ("DELETE /v1/session", 204, String::new()),
        ],
        token,
    );
    let cleanup = Cleanup(SessionVault::new(&url));
    assert!(cleanup.0.read().unwrap().is_none());
    {
        let app = Client::new(&url, None).unwrap();
        assert_eq!(
            app.sign_in("Listener".into(), "fixture password".into())
                .unwrap()
                .snapshot
                .revision,
            7
        );
    }
    let app = Client::new(&url, None).unwrap();
    let restored = app.restore().unwrap().unwrap();
    assert_eq!(restored.login, "listener");
    assert_eq!(restored.library.snapshot.revision, 7);
    app.sign_out().unwrap();
    assert!(app.restore().unwrap().is_none());
    server.join().unwrap();
}

#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "needs an isolated Secret Service session"
)]
fn drops_expired_or_revoked_persistent_session() {
    let token = "c".repeat(64);
    let (url, server) = serve(vec![("GET /v1/likes", 401, String::new())], token.clone());
    let saved = Cleanup(SessionVault::new(&url));
    assert!(saved.0.read().unwrap().is_none());
    for expiry in [1, future_expiry()] {
        let mut payload = serde_json::to_vec(&SavedSession {
            token: token.clone(),
            login: "listener".into(),
            expires_at: expiry,
        })
        .unwrap();
        saved.0.write(&mut payload).unwrap();
        assert!(matches!(
            Client::new(&url, None).unwrap().restore(),
            Err(ClientError::SignedOut)
        ));
        assert!(saved.0.read().unwrap().is_none());
    }
    server.join().unwrap();
}

fn serve(
    responses: Vec<(&'static str, u16, String)>,
    token: String,
) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    // A nonblocking accept keeps a failing test from leaving its worker stuck.
    listener.set_nonblocking(true).unwrap();
    let join = thread::spawn(move || {
        let mut last_attempt = None;
        for (request_line, status, body) in responses {
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("Failed to accept test request: {error}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with(request_line));
            let mut auth_matches = false;
            let mut revision = None;
            let mut size = 0;
            let mut key = None;
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                let (name, value) = line.split_once(':').unwrap();
                if name.eq_ignore_ascii_case("authorization") {
                    auth_matches = value
                        .trim()
                        .strip_prefix("Bearer ")
                        .is_some_and(|value| value == token);
                }
                if name.eq_ignore_ascii_case("x-player-revision") {
                    revision = Some(value.trim().to_owned());
                }
                if name.eq_ignore_ascii_case("content-length") {
                    size = value.trim().parse::<usize>().unwrap();
                }
                if name.eq_ignore_ascii_case("idempotency-key") {
                    key = Some(value.trim().to_owned());
                }
            }
            if request_line == "GET /v2/sync" {
                assert_eq!(revision.as_deref(), (status == 204).then_some("7"));
            }
            if request_line.starts_with("POST ") {
                let mut payload = vec![0; size];
                reader.read_exact(&mut payload).unwrap();
                if request_line == "POST /v2/likes/changes" {
                    let signature = (key.expect("idempotency key"), payload);
                    assert_eq!(signature.0.len(), 32);
                    if let Some(previous) = &last_attempt {
                        assert_eq!(&signature, previous);
                    }
                    last_attempt = Some(signature);
                }
            }
            if request_line != "POST /v1/session" {
                assert!(auth_matches);
            }
            write!(socket,"HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
        }
    });
    (url, join)
}
