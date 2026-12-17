use std::{
    collections::HashMap,
    net::IpAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use crate::outbox::{Outbox, Pending};
use crate::session_vault::SessionVault;

mod provider;
mod spotify;
#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests;
mod yandex;
mod youtube;
pub use provider::{ConnectionStatus, ProviderSyncReport};
use serde::{Deserialize, Serialize};
use url::{Host, Url};
pub use yandex::YandexBegin;
pub use youtube::YoutubeBegin;

pub use player_library::v1::{Change, Service, Snapshot as Library, Track};
use player_library::{Recording, Settings, Sort, SourceId, sync, v1::Update};

#[derive(Deserialize)]
struct Session {
    token: String,
    expires_at: i64,
}

#[derive(Clone, Deserialize, Serialize)]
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
    library: LibraryView,
}

#[derive(Serialize)]
pub struct LibraryView {
    #[serde(flatten)]
    pub snapshot: Library,
    pub settings: Settings,
    pub recordings: Vec<Recording>,
    pub hidden: Vec<SourceId>,
    pub pending: usize,
    pub offline: bool,
}

impl From<Library> for LibraryView {
    fn from(snapshot: Library) -> Self {
        Self {
            snapshot,
            settings: Settings::default(),
            recordings: Vec::new(),
            hidden: Vec::new(),
            pending: 0,
            offline: false,
        }
    }
}

#[derive(Serialize)]
struct Credentials {
    login: String,
    password: String,
}

#[derive(Serialize)]
pub struct Changed {
    pub library: LibraryView,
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
    AccountStorage,
    InvalidServerUrl,
    ServerLocked,
    ServerSignOutRequired,
    ProviderConfigLocked,
    SpotifyConfiguration,
    SpotifyDisconnected,
    SpotifyUnavailable,
    SpotifyIncomplete,
    SpotifyAccessDenied,
    SpotifyRateLimited,
    SpotifyConflict,
    YandexConfiguration,
    YandexDisconnected,
    YandexUnavailable,
    YandexRateLimited,
    YandexTrackUnavailable,
    YandexConflict,
    PlaybackDevice,
    YoutubeConfiguration,
    YoutubeDisconnected,
    YoutubeUnavailable,
    YoutubeRateLimited,
    YoutubeConflict,
    YoutubeIncomplete,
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
    outbox: Option<Outbox>,
    retry: Mutex<Option<(Instant, u32)>>,
    spotify: Mutex<Option<spotify::Provider>>,
    yandex: Mutex<Option<yandex::Provider>>,
    yandex_token: Arc<Mutex<Option<String>>>,
    youtube: Mutex<Option<youtube::Provider>>,
    provider_cooldowns: Mutex<HashMap<player_library::Service, Instant>>,
}

impl Client {
    pub fn new(base_url: &str, cache_path: Option<PathBuf>) -> Option<Self> {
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
            outbox: cache_path.map(Outbox::new),
            retry: Mutex::new(None),
            spotify: Mutex::new(None),
            yandex: Mutex::new(None),
            yandex_token: Arc::new(Mutex::new(None)),
            youtube: Mutex::new(None),
            provider_cooldowns: Mutex::new(HashMap::new()),
        })
    }

    pub fn sign_in(&self, login: String, password: String) -> Result<LibraryView, ClientError> {
        self.authenticate("v1/session", Credentials { login, password })
    }

    pub fn register(&self, login: String, password: String) -> Result<LibraryView, ClientError> {
        self.authenticate("v1/accounts", Credentials { login, password })
    }

    fn authenticate(
        &self,
        path: &str,
        credentials: Credentials,
    ) -> Result<LibraryView, ClientError> {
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
        let view = if let Some(outbox) = &self.outbox {
            let scope = self.scope(&session);
            let library = self.read_sync_snapshot(&session.token)?;
            outbox
                .save_snapshot(&scope, &library)
                .map_err(cache_error)?;
            let (snapshot, pending) = outbox
                .project(&scope)
                .map_err(cache_error)?
                .ok_or(ClientError::AccountStorage)?;
            LibraryView {
                recordings: snapshot.recordings(),
                hidden: outbox.hidden(&scope).map_err(cache_error)?,
                snapshot: snapshot.library,
                settings: snapshot.settings,
                pending,
                offline: false,
            }
        } else {
            self.read_library(&session.token)?.into()
        };
        let mut encoded = serde_json::to_vec(&session).map_err(|_| ClientError::Unexpected)?;
        self.vault
            .write(&mut encoded)
            .map_err(|_| ClientError::SessionStorage)?;
        self.clear_retry()?;
        *current = Some(session);

        Ok(view)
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

        if let Ok(mut cooldowns) = self.provider_cooldowns.lock() {
            cooldowns.clear();
        }
        self.clear_yandex_token();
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
        match self.sync(&saved, true) {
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
        if let Ok(mut cooldowns) = self.provider_cooldowns.lock() {
            cooldowns.clear();
        }
        self.clear_yandex_token();
        Ok(())
    }

    pub fn library(
        &self,
        force: bool,
        revision: Option<i64>,
    ) -> Result<Option<LibraryView>, ClientError> {
        let current = self.session.lock().map_err(|_| ClientError::Unexpected)?;
        let session = current.as_ref().ok_or(ClientError::SignedOut)?;

        self.sync_view(session, force, if force { None } else { revision })
    }

    pub fn set_hidden(
        &self,
        sources: Vec<SourceId>,
        hidden: bool,
    ) -> Result<Vec<SourceId>, ClientError> {
        if sources.is_empty()
            || sources.len() > 100_000
            || sources
                .iter()
                .any(|id| !id.is_valid() || id.service().is_none())
        {
            return Err(ClientError::InvalidTrack);
        }
        let current = self.session.lock().map_err(|_| ClientError::Unexpected)?;
        let session = current
            .as_ref()
            .filter(|s| !s.expired())
            .ok_or(ClientError::SignedOut)?;
        let scope = self.scope(session);
        let outbox = self.outbox.as_ref().ok_or(ClientError::AccountStorage)?;
        outbox
            .set_hidden(&scope, &sources, hidden)
            .map_err(cache_error)?;
        outbox.hidden(&scope).map_err(cache_error)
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
        if let Some(outbox) = &self.outbox {
            let scope = self.scope(session);
            outbox
                .queue(&scope, &sync::Change::Likes(update.changes[0].clone()))
                .map_err(cache_error)?;
            let library = self.sync(session, false)?;
            return Ok(Changed {
                library,
                conflict: false,
            });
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
            library: self.read_library(&session.token)?.into(),
            conflict,
        })
    }

    fn read_library(&self, token: &str) -> Result<Library, ClientError> {
        self.read_snapshot("v1/likes", token)
    }

    fn read_sync_snapshot(&self, token: &str) -> Result<sync::Snapshot, ClientError> {
        self.read_snapshot("v2/sync", token)
    }

    pub fn sort(&self, sort: Sort) -> Result<LibraryView, ClientError> {
        let current = self.session.lock().map_err(|_| ClientError::Unexpected)?;
        let session = current.as_ref().ok_or(ClientError::SignedOut)?;
        let outbox = self.outbox.as_ref().ok_or(ClientError::AccountStorage)?;
        outbox
            .queue(
                &self.scope(session),
                &sync::Change::Sort(sync::SortChange { sort }),
            )
            .map_err(cache_error)?;
        self.sync(session, false)
    }

    fn sync(&self, session: &SavedSession, force: bool) -> Result<LibraryView, ClientError> {
        self.sync_view(session, force, None)?
            .ok_or(ClientError::Unexpected)
    }

    fn sync_view(
        &self,
        session: &SavedSession,
        force: bool,
        revision: Option<i64>,
    ) -> Result<Option<LibraryView>, ClientError> {
        if session.expired() {
            self.remove_saved(&session.token)?;
            return Err(ClientError::SignedOut);
        }
        let Some(outbox) = &self.outbox else {
            return self
                .read_library(&session.token)
                .map(|view| Some(view.into()));
        };
        let scope = self.scope(session);
        let delayed = self
            .retry
            .lock()
            .map_err(|_| ClientError::Unexpected)?
            .is_some_and(|(next, _)| next > Instant::now());
        let offline = if delayed && !force {
            true
        } else {
            match self.sync_online(session, outbox, &scope, revision) {
                Ok(false) => {
                    self.clear_retry()?;
                    return Ok(None);
                }
                Ok(true) => {
                    self.clear_retry()?;
                    false
                }
                Err(ClientError::SignedOut) => {
                    self.remove_saved(&session.token)?;
                    return Err(ClientError::SignedOut);
                }
                Err(ClientError::Unavailable | ClientError::TooManyRequests) => {
                    let mut retry = self.retry.lock().map_err(|_| ClientError::Unexpected)?;
                    let attempt = retry.map_or(0, |(_, attempt)| (attempt + 1).min(5));
                    *retry = Some((Instant::now() + Duration::from_secs(2 << attempt), attempt));
                    true
                }
                Err(error) => return Err(error),
            }
        };
        let (snapshot, pending) = outbox
            .project(&scope)
            .map_err(cache_error)?
            .ok_or(ClientError::Unavailable)?;
        Ok(Some(LibraryView {
            recordings: snapshot.recordings(),
            hidden: outbox.hidden(&scope).map_err(cache_error)?,
            snapshot: snapshot.library,
            settings: snapshot.settings,
            pending,
            offline,
        }))
    }

    fn sync_online(
        &self,
        session: &SavedSession,
        outbox: &Outbox,
        scope: &str,
        revision: Option<i64>,
    ) -> Result<bool, ClientError> {
        // Only skip projection if both the displayed revision and durable cache
        // agree and there is no local operation (including a lost response).
        let mut snapshot = if let Some(revision) = revision
            && outbox
                .can_skip_snapshot(scope, revision)
                .map_err(cache_error)?
        {
            let mut response = self
                .agent
                .get(self.endpoint("v2/sync"))
                .header("Authorization", format!("Bearer {}", session.token))
                .header("x-player-revision", revision.to_string())
                .call()
                .map_err(|_| ClientError::Unavailable)?;
            let status = response.status().as_u16();
            if status == 204 {
                return Ok(false);
            }
            validate_status(status)?;
            response
                .body_mut()
                .with_config()
                .limit(64 * 1024 * 1024)
                .read_json()
                .map_err(|_| ClientError::Unexpected)?
        } else {
            self.read_sync_snapshot(&session.token)?
        };
        outbox
            .save_snapshot(scope, &snapshot)
            .map_err(cache_error)?;
        for _ in 0..8 {
            let Some(pending) = outbox
                .freeze_head(scope, snapshot.library.revision)
                .map_err(cache_error)?
            else {
                break;
            };
            let conflict = self.submit(session, &pending)?;
            snapshot = self.read_sync_snapshot(&session.token)?;
            if conflict {
                // After a proven 409, reapply this explicit local action on the
                // current snapshot. Never rebase just because a response was lost.
                outbox
                    .save_snapshot(scope, &snapshot)
                    .map_err(cache_error)?;
                outbox.rebase(scope, &pending.key).map_err(cache_error)?;
            } else {
                outbox
                    .acknowledge(scope, &pending.key, &snapshot)
                    .map_err(cache_error)?;
            }
        }
        Ok(true)
    }

    fn submit(&self, session: &SavedSession, pending: &Pending) -> Result<bool, ClientError> {
        let response = self
            .agent
            .post(self.endpoint("v2/likes/changes"))
            .header("Authorization", format!("Bearer {}", session.token))
            .header("Idempotency-Key", &pending.key)
            .send_json(&pending.update)
            .map_err(|_| ClientError::Unavailable)?;
        let status = response.status().as_u16();
        if status != 409 {
            validate_status(status)?;
        }
        Ok(status == 409)
    }

    pub fn is_signed_in(&self) -> bool {
        self.session
            .lock()
            .is_ok_and(|current| current.as_ref().is_some_and(|s| !s.expired()))
    }

    pub fn playback_scope(&self, login: &str) -> Result<String, ClientError> {
        let current = self.session.lock().map_err(|_| ClientError::Unexpected)?;
        current
            .as_ref()
            .filter(|s| !s.expired() && s.login.eq_ignore_ascii_case(login))
            .map(|s| self.scope(s))
            .ok_or(ClientError::SignedOut)
    }

    pub fn save_provider_config(
        &self,
        service: Service,
        client_id: String,
        client_secret: Option<String>,
    ) -> Result<ConnectionStatus, ClientError> {
        let session = self.active_session()?;
        crate::provider_config::save_credentials(
            service,
            self.base_url.as_str(),
            &session.login,
            &client_id,
            client_secret.as_deref(),
        )?;
        self.reset_provider(service)?;
        self.provider_connection_status(service)
    }

    pub fn clear_provider_config(&self, service: Service) -> Result<ConnectionStatus, ClientError> {
        let session = self.active_session()?;
        crate::provider_config::clear_credentials(service, self.base_url.as_str(), &session.login)?;
        self.reset_provider(service)?;
        self.provider_connection_status(service)
    }

    fn active_session(&self) -> Result<SavedSession, ClientError> {
        self.session
            .lock()
            .map_err(|_| ClientError::Unexpected)?
            .as_ref()
            .filter(|s| !s.expired())
            .cloned()
            .ok_or(ClientError::SignedOut)
    }

    fn reset_provider(&self, service: Service) -> Result<(), ClientError> {
        match service {
            Service::Spotify => {
                *self.spotify.lock().unwrap_or_else(|poisoned| {
                    let mut guard = poisoned.into_inner();
                    *guard = None;
                    guard
                }) = None;
            }
            Service::YandexMusic => {
                *self.yandex.lock().unwrap_or_else(|poisoned| {
                    let mut guard = poisoned.into_inner();
                    *guard = None;
                    guard
                }) = None;
                self.clear_yandex_token();
            }
            Service::YouTube => {
                *self.youtube.lock().unwrap_or_else(|poisoned| {
                    let mut guard = poisoned.into_inner();
                    *guard = None;
                    guard
                }) = None;
            }
        }
        if let Ok(mut cooldowns) = self.provider_cooldowns.lock() {
            cooldowns.clear();
        }
        Ok(())
    }

    fn provider_connection_status(
        &self,
        service: Service,
    ) -> Result<ConnectionStatus, ClientError> {
        match service {
            Service::Spotify => self.spotify_status(),
            Service::YandexMusic => self.yandex_status(),
            Service::YouTube => self.youtube_status(),
        }
    }

    fn scope(&self, session: &SavedSession) -> String {
        format!("{}\n{}", self.base_url, session.login)
    }

    fn clear_retry(&self) -> Result<(), ClientError> {
        *self.retry.lock().map_err(|_| ClientError::Unexpected)? = None;
        if let Ok(mut cooldowns) = self.provider_cooldowns.lock() {
            cooldowns.clear();
        }
        Ok(())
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
            .with_config()
            .limit(64 * 1024 * 1024)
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
        500..=599 => Err(ClientError::Unavailable),
        _ => Err(ClientError::Unexpected),
    }
}

fn cache_error(_error: rusqlite::Error) -> ClientError {
    ClientError::AccountStorage
}
