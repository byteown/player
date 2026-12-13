use std::{net::IpAddr, sync::Mutex, time::Duration};

use serde::{Deserialize, Serialize};
use url::{Host, Url};

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Service {
    Spotify,
    YandexMusic,
    #[serde(rename = "youtube")]
    YouTube,
}

impl Service {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Spotify => "spotify",
            Self::YandexMusic => "yandex_music",
            Self::YouTube => "youtube",
        }
    }

    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "spotify" => Some(Self::Spotify),
            "yandex_music" => Some(Self::YandexMusic),
            "youtube" => Some(Self::YouTube),
            _ => None,
        }
    }
}

#[derive(Deserialize, Serialize)]
pub struct Track {
    pub service: Service,
    pub track_id: String,
    pub title: String,
    pub artist: String,
}

#[derive(Deserialize, Serialize)]
pub struct Library {
    pub revision: i64,
    pub tracks: Vec<Track>,
}

#[derive(Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Change {
    Like { track: Track },
    Unlike { service: Service, track_id: String },
}

#[derive(Deserialize)]
struct Session {
    token: String,
}

#[derive(Serialize)]
struct Credentials {
    login: String,
    password: String,
}

#[derive(Serialize)]
struct ChangeRequest {
    base_revision: i64,
    changes: [Change; 1],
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
    InvalidTrack,
    Unavailable,
    TooManyRequests,
    Unexpected,
}

pub struct Client {
    base_url: Url,
    agent: ureq::Agent,
    session: Mutex<Option<Session>>,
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
        let library = self.read_library(&session.token)?;
        *current = Some(session);

        Ok(library)
    }

    pub fn sign_out(&self) -> Result<(), ClientError> {
        let mut current = self.session.lock().map_err(|_| ClientError::Unexpected)?;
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

    pub fn library(&self) -> Result<Library, ClientError> {
        let current = self.session.lock().map_err(|_| ClientError::Unexpected)?;
        let session = current.as_ref().ok_or(ClientError::SignedOut)?;

        self.read_library(&session.token)
    }

    pub fn change(&self, base_revision: i64, change: Change) -> Result<Changed, ClientError> {
        let current = self.session.lock().map_err(|_| ClientError::Unexpected)?;
        let session = current.as_ref().ok_or(ClientError::SignedOut)?;
        let response = self
            .agent
            .post(self.endpoint("v1/likes/changes"))
            .header("Authorization", format!("Bearer {}", session.token))
            .send_json(&ChangeRequest {
                base_revision,
                changes: [change],
            })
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
        let mut response = self
            .agent
            .get(self.endpoint("v1/likes"))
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
