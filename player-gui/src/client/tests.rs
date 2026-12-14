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
fn restores_windows_session_and_revokes_it_on_signout() {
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
        let app = Client::new(&url).unwrap();
        assert_eq!(
            app.sign_in("Listener".into(), "fixture password".into())
                .unwrap()
                .revision,
            7
        );
    }
    let app = Client::new(&url).unwrap();
    let restored = app.restore().unwrap().unwrap();
    assert_eq!(restored.login, "listener");
    assert_eq!(restored.library.revision, 7);
    app.sign_out().unwrap();
    assert!(app.restore().unwrap().is_none());
    server.join().unwrap();
}

#[test]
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
            Client::new(&url).unwrap().restore(),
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
            let mut size = 0;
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
                if name.eq_ignore_ascii_case("content-length") {
                    size = value.trim().parse::<usize>().unwrap();
                }
            }
            if request_line.starts_with("POST ") {
                reader.read_exact(&mut vec![0; size]).unwrap();
            } else {
                assert!(auth_matches);
            }
            write!(socket,"HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
        }
    });
    (url, join)
}
