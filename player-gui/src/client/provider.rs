use std::time::{Duration, Instant};

use super::{Client, ClientError, SavedSession, validate_status};
use crate::provider_config::{AppCredentials, mask_client_id};
use player_library::{ConnectionInfo, Service, sync::ProviderImport};
use player_services::{Accounts, Catalog, Error, SyncLimits, read_all_likes};
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
pub struct ConnectionStatus {
    pub configured: bool,
    pub connected: bool,
    pub account: Option<ConnectionInfo>,
    pub env_locked: bool,
    pub client_id_hint: Option<String>,
    pub has_secret: bool,
    pub using_default: bool,
    pub auth_mode: &'static str,
}

#[derive(Debug, Default, Serialize)]
pub struct ProviderSyncReport {
    pub synced: Vec<Service>,
    pub changed: bool,
    pub rate_limited: Vec<Service>,
}

#[derive(Deserialize)]
struct RevisionResponse {
    revision: i64,
}

impl Client {
    pub(super) fn provider_status(
        &self,
        session: &SavedSession,
        adapter: &mut dyn Accounts,
        creds: Option<&AppCredentials>,
        auth_mode: &'static str,
        provider_error: fn(Error) -> ClientError,
    ) -> Result<ConnectionStatus, ClientError> {
        let local = adapter
            .restore()
            .or_else(|error| {
                if error == Error::AuthorizationRequired {
                    Ok(None)
                } else {
                    Err(error)
                }
            })
            .map_err(provider_error)?;
        let library: player_library::Library = self.read_snapshot("v2/likes", &session.token)?;
        let synced = library
            .connections
            .into_iter()
            .find(|info| info.service == Accounts::service(adapter));
        let connected = local.is_some();
        let account = match (local, synced) {
            (Some(local), Some(synced)) if local.account_id == synced.account_id => Some(synced),
            (local, synced) => local.or(synced),
        };
        Ok(ConnectionStatus {
            configured: true,
            connected,
            account,
            env_locked: creds.is_some_and(|c| c.env_locked),
            client_id_hint: creds.map(|c| mask_client_id(&c.client_id)),
            has_secret: creds.is_some_and(|c| c.client_secret.is_some()),
            using_default: creds.is_none(),
            auth_mode,
        })
    }

    pub(super) fn import_provider(
        &self,
        session: &SavedSession,
        adapter: &mut (impl Accounts + Catalog),
        provider_error: fn(Error) -> ClientError,
        conflict: ClientError,
    ) -> Result<bool, ClientError> {
        adapter
            .restore()
            .map_err(provider_error)?
            .ok_or(provider_error(Error::AuthorizationRequired))?;
        let service = Accounts::service(adapter);
        let before = self.read_sync_snapshot(&session.token)?;
        let snapshot = read_all_likes(adapter as &mut dyn Catalog, SyncLimits::default())
            .map_err(provider_error)?;
        let mut base_revision = before.library.revision;
        let mut body = ProviderImport {
            base_revision,
            connection: snapshot.connection,
            tracks: snapshot.tracks,
        };
        for attempt in 0..2 {
            let mut response = self
                .agent
                .put(self.endpoint("v2/imports"))
                .header("Authorization", format!("Bearer {}", session.token))
                .send_json(&body)
                .map_err(|_| ClientError::Unavailable)?;
            let status = response.status().as_u16();
            if status == 409 {
                if attempt == 0 {
                    let retry_before = self.read_sync_snapshot(&session.token)?;
                    base_revision = retry_before.library.revision;
                    body.base_revision = base_revision;
                    continue;
                }
                return Err(conflict);
            }
            validate_status(status)?;
            let updated: RevisionResponse = response
                .body_mut()
                .read_json()
                .map_err(|_| ClientError::Unexpected)?;
            self.clear_provider_cooldown(service);
            return Ok(updated.revision != base_revision);
        }
        Err(conflict)
    }

    pub(super) fn disconnect_provider(
        &self,
        session: &SavedSession,
        adapter: &mut dyn Accounts,
        provider_error: fn(Error) -> ClientError,
    ) -> Result<(), ClientError> {
        let response = self
            .agent
            .delete(self.endpoint(&format!("v2/imports/{}", adapter.service().as_str())))
            .header("Authorization", format!("Bearer {}", session.token))
            .call()
            .map_err(|_| ClientError::Unavailable)?;
        validate_status(response.status().as_u16())?;
        self.clear_provider_cooldown(adapter.service());
        adapter.disconnect().map_err(provider_error)
    }

    pub(super) fn is_provider_cooled_down(&self, service: Service) -> bool {
        let Ok(mut cooldowns) = self.provider_cooldowns.lock() else {
            return false;
        };
        match cooldowns.get(&service) {
            Some(until) if Instant::now() < *until => true,
            Some(_) => {
                cooldowns.remove(&service);
                false
            }
            None => false,
        }
    }

    pub(super) fn set_provider_cooldown(&self, service: Service, duration: Duration) {
        let clamped = duration.clamp(Duration::from_secs(60), Duration::from_secs(3600));
        if let Ok(mut cooldowns) = self.provider_cooldowns.lock() {
            cooldowns.insert(service, Instant::now() + clamped);
        }
    }

    pub(super) fn clear_provider_cooldown(&self, service: Service) {
        if let Ok(mut cooldowns) = self.provider_cooldowns.lock() {
            cooldowns.remove(&service);
        }
    }

    pub fn sync_connected_providers(&self) -> Result<ProviderSyncReport, ClientError> {
        let _ = self.active_session()?;
        let mut report = ProviderSyncReport::default();
        for service in [Service::Spotify, Service::YandexMusic, Service::YouTube] {
            if self.is_provider_cooled_down(service) {
                continue;
            }
            let outcome = match service {
                Service::Spotify => self.try_sync_spotify(),
                Service::YandexMusic => self.try_sync_yandex(),
                Service::YouTube => self.try_sync_youtube(),
            };
            match outcome {
                Ok(Some(changed)) => {
                    report.synced.push(service);
                    report.changed |= changed;
                }
                Ok(None) => {}
                Err(ClientError::SignedOut) => return Err(ClientError::SignedOut),
                Err(
                    ClientError::SpotifyRateLimited
                    | ClientError::YandexRateLimited
                    | ClientError::YoutubeRateLimited,
                ) => {
                    self.set_provider_cooldown(service, Duration::from_secs(300));
                    report.rate_limited.push(service);
                }
                Err(_) => {}
            }
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use player_library::{Metadata, SourceId, Track};
    use player_services::{Authorization, CatalogCapabilities, LikePage};
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        num::NonZeroUsize,
        thread,
    };

    struct FixtureProvider {
        info: ConnectionInfo,
        tracks: Vec<Track>,
    }

    impl Accounts for FixtureProvider {
        fn service(&self) -> Service {
            self.info.service
        }
        fn connection(&self) -> Result<Option<ConnectionInfo>, Error> {
            Ok(Some(self.info.clone()))
        }
        fn begin_connect(&mut self) -> Result<Authorization, Error> {
            Err(Error::Unsupported)
        }
        fn finish_connect(&mut self, _timeout: Duration) -> Result<ConnectionInfo, Error> {
            Err(Error::Unsupported)
        }
        fn cancel_connect(&mut self) {}
        fn restore(&mut self) -> Result<Option<ConnectionInfo>, Error> {
            Ok(Some(self.info.clone()))
        }
        fn disconnect(&mut self) -> Result<(), Error> {
            Ok(())
        }
    }

    impl Catalog for FixtureProvider {
        fn service(&self) -> Service {
            self.info.service
        }
        fn capabilities(&self) -> CatalogCapabilities {
            CatalogCapabilities {
                likes: true,
                metadata: true,
                search: false,
                recommendations: false,
            }
        }
        fn connection(&self) -> Result<ConnectionInfo, Error> {
            Ok(self.info.clone())
        }
        fn likes_page(&mut self, cursor: Option<&str>) -> Result<LikePage, Error> {
            if cursor.is_some() {
                return Err(Error::InvalidResponse);
            }
            Ok(LikePage {
                tracks: self.tracks.clone(),
                next: None,
                total: Some(self.tracks.len()),
            })
        }
        fn track(&mut self, _source: &SourceId) -> Result<Track, Error> {
            Err(Error::TrackUnavailable)
        }
        fn search(&mut self, _query: &str, _limit: NonZeroUsize) -> Result<Vec<Track>, Error> {
            Ok(vec![])
        }
    }

    fn spawn_mock_server(
        responses: Vec<(&'static str, u16, String)>,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let handle = thread::spawn(move || {
            for (expected, status, body) in responses {
                let (mut socket, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with(expected), "got {line} expected {expected}");
                let mut size = 0usize;
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, val)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        size = val.trim().parse().unwrap();
                    }
                }
                if size > 0 {
                    let mut payload = vec![0; size];
                    reader.read_exact(&mut payload).unwrap();
                }
                write!(
                    socket,
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        (url, handle)
    }

    #[test]
    fn import_provider_retries_conflict_once_and_detects_revision_changes() {
        let snap_rev3 = r#"{"revision":3,"tracks":[]}"#.to_owned();
        let snap_rev4 = r#"{"revision":4,"tracks":[]}"#.to_owned();
        let (url, server) = spawn_mock_server(vec![
            ("GET /v2/sync", 200, snap_rev3),
            ("PUT /v2/imports", 409, r#"{"revision":4}"#.into()),
            ("GET /v2/sync", 200, snap_rev4.clone()),
            ("PUT /v2/imports", 200, r#"{"revision":5}"#.into()),
            ("GET /v2/sync", 200, snap_rev4),
            ("PUT /v2/imports", 200, r#"{"revision":4}"#.into()),
        ]);
        let client = Client::new(&url, None).unwrap();
        let session = SavedSession {
            token: "a".repeat(64),
            expires_at: i64::MAX,
            login: "listener".into(),
        };
        let mut adapter = FixtureProvider {
            info: ConnectionInfo {
                service: Service::Spotify,
                account_id: "acct".into(),
                display_name: "Listener".into(),
                last_sync_at: None,
            },
            tracks: vec![Track {
                source: SourceId::Remote {
                    service: Service::Spotify,
                    track_id: "1234567890123456789012".into(),
                },
                metadata: Metadata {
                    title: "Song".into(),
                    artists: vec!["Artist".into()],
                    ..Metadata::default()
                },
            }],
        };

        let changed = client
            .import_provider(
                &session,
                &mut adapter,
                |_| ClientError::Unexpected,
                ClientError::SpotifyConflict,
            )
            .unwrap();
        assert!(changed);

        let unchanged = client
            .import_provider(
                &session,
                &mut adapter,
                |_| ClientError::Unexpected,
                ClientError::SpotifyConflict,
            )
            .unwrap();
        assert!(!unchanged);
        server.join().unwrap();
    }

    #[test]
    fn provider_cooldown_tracks_rate_limits_and_clears() {
        let client = Client::new("http://127.0.0.1:8080/", None).unwrap();
        assert!(!client.is_provider_cooled_down(Service::Spotify));
        client.set_provider_cooldown(Service::Spotify, Duration::from_secs(120));
        assert!(client.is_provider_cooled_down(Service::Spotify));
        assert!(!client.is_provider_cooled_down(Service::YandexMusic));
        client.clear_provider_cooldown(Service::Spotify);
        assert!(!client.is_provider_cooled_down(Service::Spotify));

        {
            let mut guard = client.session.lock().unwrap();
            *guard = Some(SavedSession {
                token: "a".repeat(64),
                expires_at: i64::MAX,
                login: "listener".into(),
            });
        }
        client.set_provider_cooldown(Service::Spotify, Duration::from_secs(120));
        client.set_provider_cooldown(Service::YandexMusic, Duration::from_secs(120));
        client.set_provider_cooldown(Service::YouTube, Duration::from_secs(120));
        let report = client.sync_connected_providers().unwrap();
        assert!(report.synced.is_empty());
        assert!(!report.changed);
        assert!(report.rate_limited.is_empty());
    }

    #[cfg(feature = "spotify-playback")]
    #[test]
    fn spotify_tls_initializes_under_unified_features() {
        player_services::spotify::init_tls();
    }
}
