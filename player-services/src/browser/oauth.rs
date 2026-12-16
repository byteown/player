use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use url::Url;

use crate::Error;

const CALLBACK: &str = "/callback";
const MAX_AGE: Duration = Duration::from_secs(180);
pub(super) struct PendingAuth {
    listener: TcpListener,
    pub redirect: Url,
    pub verifier: String,
    state: String,
    expires: Instant,
}

impl PendingAuth {
    #[cfg(test)]
    pub fn start(client_id: &str, authorization: Url, scope: &str) -> Result<(Self, Url), Error> {
        Self::start_with_redirect(client_id, authorization, scope, None)
    }

    pub fn start_with_redirect(
        client_id: &str,
        mut authorization: Url,
        scope: &str,
        fixed_redirect: Option<(u16, &str)>,
    ) -> Result<(Self, Url), Error> {
        let (bind_port, callback_path) = fixed_redirect.unwrap_or((0, CALLBACK));
        let listener =
            TcpListener::bind((Ipv4Addr::LOCALHOST, bind_port)).map_err(|_| Error::Unavailable)?;
        listener
            .set_nonblocking(true)
            .map_err(|_| Error::Unavailable)?;
        let port = listener
            .local_addr()
            .map_err(|_| Error::Unavailable)?
            .port();
        let redirect = Url::parse(&format!("http://127.0.0.1:{port}{callback_path}"))
            .map_err(|_| Error::Unavailable)?;
        let verifier = secret()?;
        let state = secret()?;
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        authorization.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", client_id),
            ("scope", scope),
            ("redirect_uri", redirect.as_str()),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
            ("state", &state),
        ]);
        Ok((
            Self {
                listener,
                redirect,
                verifier,
                state,
                expires: Instant::now() + MAX_AGE,
            },
            authorization,
        ))
    }

    pub fn receive(&self, timeout: Duration) -> Result<Option<String>, Error> {
        let until = Instant::now() + timeout.min(MAX_AGE);
        loop {
            let now = Instant::now();
            if now >= self.expires {
                return Err(Error::Cancelled);
            }
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    let result = callback(&mut stream, &self.redirect, &self.state);
                    let (status, body) = match &result {
                        Ok(_) => ("200 OK", "Вернитесь в Player для завершения входа."),
                        Err(Error::Cancelled) => ("200 OK", "Вход отменён."),
                        _ => ("400 Bad Request", "Некорректный ответ авторизации."),
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    match result {
                        Ok(code) => return Ok(Some(code)),
                        Err(Error::Cancelled) => return Err(Error::Cancelled),
                        _ => {}
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => return Err(Error::Unavailable),
            }
            if Instant::now() >= until {
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(15));
        }
    }
}

fn secret() -> Result<String, Error> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| Error::Unavailable)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn callback(stream: &mut TcpStream, redirect: &Url, state: &str) -> Result<String, Error> {
    stream
        .set_nonblocking(false)
        .map_err(|_| Error::Unavailable)?;
    stream
        .set_read_timeout(Some(Duration::from_millis(400)))
        .map_err(|_| Error::Unavailable)?;
    stream
        .set_write_timeout(Some(Duration::from_millis(400)))
        .map_err(|_| Error::Unavailable)?;
    let mut first = String::new();
    BufReader::new(stream.take(8192))
        .read_line(&mut first)
        .map_err(|_| Error::InvalidResponse)?;
    if !first.ends_with("\r\n") {
        return Err(Error::InvalidResponse);
    }
    parse_request(&first, redirect, state)
}

fn parse_request(first: &str, redirect: &Url, state: &str) -> Result<String, Error> {
    let mut line = first.split_ascii_whitespace();
    let (Some("GET"), Some(path), Some("HTTP/1.1" | "HTTP/1.0"), None) =
        (line.next(), line.next(), line.next(), line.next())
    else {
        return Err(Error::InvalidResponse);
    };
    let expected = format!("{}?", redirect.path());
    if !path.starts_with(&expected) || path.contains('#') {
        return Err(Error::InvalidResponse);
    }
    let url = redirect.join(path).map_err(|_| Error::InvalidResponse)?;
    let mut response_state = None;
    let mut code = None;
    let mut error = None;
    for (key, value) in url.query_pairs() {
        let slot = match key.as_ref() {
            "state" => &mut response_state,
            "code" => &mut code,
            "error" => &mut error,
            _ => continue,
        };
        if slot.replace(value.into_owned()).is_some() {
            return Err(Error::InvalidResponse);
        }
    }
    let valid_state = response_state
        .is_some_and(|candidate| bool::from(candidate.as_bytes().ct_eq(state.as_bytes())));
    if !valid_state {
        return Err(Error::InvalidResponse);
    }
    match (code, error) {
        (None, Some(error)) if error == "access_denied" => Err(Error::Cancelled),
        (Some(code), None) if !code.is_empty() && code.len() <= 4096 => Ok(code),
        _ => Err(Error::InvalidResponse),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_accepts_the_exact_callback_and_unique_matching_state() {
        let redirect = Url::parse("http://127.0.0.1:1234/callback").unwrap();
        assert_eq!(
            parse_request(
                "GET /callback?state=known&code=sample HTTP/1.1\r\n",
                &redirect,
                "known"
            )
            .unwrap(),
            "sample"
        );
        assert_eq!(
            parse_request(
                "GET /callback?state=known&error=access_denied HTTP/1.1\r\n",
                &redirect,
                "known"
            ),
            Err(Error::Cancelled)
        );
        for request in [
            "GET /callback?state=known&state=known&code=a HTTP/1.1",
            "GET /callback?state=wrong&code=a HTTP/1.1",
            "GET /callback?code=a HTTP/1.1",
            "GET /callback?state=known&code=a&error=access_denied HTTP/1.1",
            "GET //evil.test/callback?state=known&code=a HTTP/1.1",
            "POST /callback?state=known&code=a HTTP/1.1",
        ] {
            assert_eq!(
                parse_request(request, &redirect, "known"),
                Err(Error::InvalidResponse)
            );
        }

        let login_redirect = Url::parse("http://127.0.0.1:8898/login").unwrap();
        assert_eq!(
            parse_request(
                "GET /login?state=known&code=spotify_ok HTTP/1.1\r\n",
                &login_redirect,
                "known"
            )
            .unwrap(),
            "spotify_ok"
        );
        assert_eq!(
            parse_request(
                "GET /callback?state=known&code=wrongpath HTTP/1.1\r\n",
                &login_redirect,
                "known"
            ),
            Err(Error::InvalidResponse)
        );
    }

    #[test]
    fn browser_url_has_pkce_and_an_ephemeral_loopback_callback() {
        let (session, url) = PendingAuth::start(
            "fixture",
            Url::parse("https://accounts.spotify.com/authorize").unwrap(),
            "user-library-read",
        )
        .unwrap();
        assert_eq!(url.host_str(), Some("accounts.spotify.com"));
        assert_eq!(session.redirect.host_str(), Some("127.0.0.1"));
        assert_eq!(session.redirect.path(), CALLBACK);
        let params: std::collections::HashMap<_, _> = url.query_pairs().collect();
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(
            params["code_challenge"],
            URL_SAFE_NO_PAD.encode(Sha256::digest(session.verifier.as_bytes()))
        );
        assert_eq!(params["redirect_uri"], session.redirect.as_str());
        assert_ne!(params["state"], session.verifier);
    }

    #[test]
    fn loopback_returns_the_code_only_for_the_active_state() {
        let (session, _url) = PendingAuth::start(
            "fixture",
            Url::parse("https://accounts.spotify.com/authorize").unwrap(),
            "user-library-read",
        )
        .unwrap();
        let address = session.listener.local_addr().unwrap();
        let valid = format!(
            "GET /callback?code=example&state={} HTTP/1.1\r\n\r\n",
            session.state
        );
        let browser = std::thread::spawn(move || {
            for (request, status) in [
                (
                    "GET /callback?state=wrong&code=sample HTTP/1.1\r\n\r\n",
                    "400",
                ),
                (valid.as_str(), "200"),
            ] {
                let mut stream = TcpStream::connect(address).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                stream.write_all(request.as_bytes()).unwrap();
                let mut response = String::new();
                stream.read_to_string(&mut response).unwrap();
                assert!(response.starts_with(&format!("HTTP/1.1 {status} ")));
                assert!(!response.contains("example"));
            }
        });
        assert_eq!(
            session.receive(Duration::from_secs(3)).unwrap().as_deref(),
            Some("example")
        );
        browser.join().unwrap();
    }
}
