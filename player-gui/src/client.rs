use std::{net::IpAddr, sync::Mutex, time::Duration};

use crate::session_vault::SessionVault;

#[cfg(all(test, windows))]
mod tests;
use serde::{Deserialize, Serialize};
use url::{Host, Url};

use player_library::v1::Update;
pub use player_library::v1::{Change, Service, Snapshot as Library, Track};

#[derive(Deserialize)]
struct Session {
    token: String,
    expires_at: i64,
}

#[derive(Deserialize, Serialize)]
struct SavedSession {
    token: String,
    expires_at: i64,
    login: String,
}

impl SavedSession {
    fn is_valid(&self) -> bool {
        self.token.len() == 64
            && self.token.bytes().all(|b| b.is_ascii_hexdigit())
            && (3..=64).contains(&self.login.len())
            && self
                .login
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    }

    fn expired(&self) -> bool {
        std::time::UNIX_EPOCH
            .elapsed()
            .is_ok_and(|age| self.expires_at <= 0 || age.as_secs() >= self.expires_at as u64)
    }
}

#[derive(Serialize)]
pub struct RestoredSession {
    login: String,
    library: Library,
}

#[derive(Serialize)]
struct Credentials {
    login: String,
    password: String,
}

#[derive(Serialize)]
pub struct Changed {
    pub library: Library,
    pub conflict: bool,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientError {
    InvalidCredentials,
    InvalidRegistration,
    LoginUnavailable,
    GuestNoticeRequired,
    GuestUnavailable,
    SignedOut,
    SessionStorage,
    InvalidTrack,
    Unavailable,
    TooManyRequests,
    Unexpected,
}

pub struct Client {
    base_url: Url,
    agent: ureq::Agent,
    session: Mutex<Option<SavedSession>>,
    vault: SessionVault,
}

impl Client {
    pub fn new(base_url: &str) -> Option<Self> {
        let base_url = Url::parse(base_url).ok()?;
        let loopback = match base_url.host()? {
            Host::Ipv4(ip) => IpAddr::V4(ip).is_loopback(),
            Host::Ipv6(ip) => IpAddr::V6(ip).is_loopback(),
            Host::Domain(domain) => domain == "localhost",
        };
        if !(base_url.scheme() == "https" || base_url.scheme() == "http" && loopback)
            || base_url.path() != "/"
            || !base_url.username().is_empty()
            || base_url.password().is_some()
            || base_url.query().is_some()
            || base_url.fragment().is_some()
        {
            return None;
        }

        let mut config = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(8)))
            .http_status_as_error(false);
        if loopback {
            config = config.proxy(None);
        }

        Some(Self {
            vault: SessionVault::new(base_url.as_str()),
            base_url,
            agent: config.build().into(),
            session: Mutex::new(None),
        })
    }

    pub fn sign_in(&self, login: String, password: String) -> Result<Library, ClientError> {
        self.authenticate("v1/session", Credentials { login, password })
    }

    pub fn register(&self, login: String, password: String) -> Result<Library, ClientError> {
        self.authenticate("v1/accounts", Credentials { login, password })
    }

    fn authenticate(&self, path: &str, credentials: Credentials) -> Result<Library, ClientError> {
        let mut current = self.session.lock().map_err(|_| ClientError::Unexpected)?;
        let mut response = self
            .agent
            .post(self.endpoint(path))
            .send_json(&credentials)
            .map_err(|_| ClientError::Unavailable)?;

        let status = response.status().as_u16();
        match (path, status) {
            ("v1/session", 401) => return Err(ClientError::InvalidCredentials),
            ("v1/accounts", 400 | 422) => return Err(ClientError::InvalidRegistration),
            ("v1/accounts", 409) => return Err(ClientError::LoginUnavailable),
            _ => validate_status(status)?,
        }
        let session: Session = response
            .body_mut()
            .read_json()
            .map_err(|_| ClientError::Unexpected)?;
        let session = SavedSession {
            token: session.token,
            expires_at: session.expires_at,
            login: credentials.login.to_ascii_lowercase(),
        };
        if !session.is_valid() || session.expired() {
            return Err(ClientError::Unexpected);
        }
        let library = self.read_library(&session.token)?;
        let mut encoded = serde_json::to_vec(&session).map_err(|_| ClientError::Unexpected)?;
        self.vault
            .write(&mut encoded)
            .map_err(|_| ClientError::SessionStorage)?;
        *current = Some(session);

        Ok(library)
    }

    pub fn sign_out(&self) -> Result<(), ClientError> {
        let mut current = self.session.lock().map_err(|_| ClientError::Unexpected)?;
        if let Some(session) = current.as_ref() {
            self.remove_saved(&session.token)?;
        }
        if let Some(session) = current.take() {
            let response = self
                .agent
                .delete(self.endpoint("v1/session"))
                .header("Authorization", format!("Bearer {}", session.token))
                .call()
                .map_err(|_| ClientError::Unavailable)?;
            validate_status(response.status().as_u16())?;
        }

        Ok(())
    }

    pub fn restore(&self) -> Result<Option<RestoredSession>, ClientError> {
        let mut current = self.session.lock().map_err(|_| ClientError::Unexpected)?;
        let Some(saved) = self.read_saved()? else {
            return Ok(None);
        };
        if saved.expired() {
            self.remove_saved(&saved.token)?;
            *current = None;
            return Err(ClientError::SignedOut);
        }
        match self.read_library(&saved.token) {
            Ok(library) => {
                let login = saved.login.clone();
                *current = Some(saved);
                Ok(Some(RestoredSession { login, library }))
            }
            Err(ClientError::SignedOut) => {
                self.remove_saved(&saved.token)?;
                *current = None;
                Err(ClientError::SignedOut)
            }
            Err(error) => Err(error),
        }
    }

    fn read_saved(&self) -> Result<Option<SavedSession>, ClientError> {
        let Some(bytes) = self.vault.read().map_err(|_| ClientError::SessionStorage)? else {
            return Ok(None);
        };
        let saved: SavedSession =
            serde_json::from_slice(&bytes).map_err(|_| ClientError::SessionStorage)?;
        if !saved.is_valid() {
            return Err(ClientError::SessionStorage);
        }
        Ok(Some(saved))
    }

    fn remove_saved(&self, token: &str) -> Result<(), ClientError> {
        if self
            .read_saved()?
            .is_some_and(|session| session.token == token)
        {
            self.vault
                .clear()
                .map_err(|_| ClientError::SessionStorage)?;
        }
        Ok(())
    }

    pub fn library(&self) -> Result<Library, ClientError> {
        let current = self.session.lock().map_err(|_| ClientError::Unexpected)?;
        let session = current.as_ref().ok_or(ClientError::SignedOut)?;

        self.read_library(&session.token)
    }

    pub fn music_library(&self) -> Result<player_library::Library, ClientError> {
        let current = self.session.lock().map_err(|_| ClientError::Unexpected)?;
        let session = current.as_ref().ok_or(ClientError::SignedOut)?;
        self.read_snapshot("v2/likes", &session.token)
    }

    pub fn change(&self, base_revision: i64, change: Change) -> Result<Changed, ClientError> {
        let current = self.session.lock().map_err(|_| ClientError::Unexpected)?;
        let session = current.as_ref().ok_or(ClientError::SignedOut)?;
        let update = Update {
            base_revision,
            changes: vec![change],
        };
        if !update.is_valid() {
            return Err(ClientError::InvalidTrack);
        }
        let response = self
            .agent
            .post(self.endpoint("v1/likes/changes"))
            .header("Authorization", format!("Bearer {}", session.token))
            .send_json(&update)
            .map_err(|_| ClientError::Unavailable)?;
        let status = response.status().as_u16();
        let conflict = status == 409;
        if !conflict {
            validate_status(status)?;
        }
        drop(response);

        Ok(Changed {
            library: self.read_library(&session.token)?,
            conflict,
        })
    }

    fn read_library(&self, token: &str) -> Result<Library, ClientError> {
        self.read_snapshot("v1/likes", token)
    }

    fn read_snapshot<T: serde::de::DeserializeOwned>(
        &self,
        route: &str,
        token: &str,
    ) -> Result<T, ClientError> {
        let mut response = self
            .agent
            .get(self.endpoint(route))
            .header("Authorization", format!("Bearer {token}"))
            .call()
            .map_err(|_| ClientError::Unavailable)?;
        validate_status(response.status().as_u16())?;
        response
            .body_mut()
            .read_json()
            .map_err(|_| ClientError::Unexpected)
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }
}

fn validate_status(status: u16) -> Result<(), ClientError> {
    match status {
        200..=299 => Ok(()),
        400 | 422 => Err(ClientError::InvalidTrack),
        401 => Err(ClientError::SignedOut),
        429 => Err(ClientError::TooManyRequests),
        _ => Err(ClientError::Unexpected),
    }
}
