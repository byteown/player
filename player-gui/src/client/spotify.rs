use std::time::Duration;

use player_library::{ConnectionInfo, Service, sync::ProviderImport};
use player_services::{
    Accounts, Authorization, Catalog, Error, SyncLimits, read_all_likes, spotify::Spotify,
};
use serde::Serialize;

use super::{Client, ClientError, SavedSession, validate_status};
use crate::session_vault::SessionVault;

pub(super) struct Provider {
    scope: String,
    adapter: Spotify,
}

#[derive(Serialize)]
pub struct SpotifyStatus {
    pub configured: bool,
    pub connected: bool,
    pub account: Option<ConnectionInfo>,
}

impl Client {
    fn with_spotify<T>(
        &self,
        operation: impl FnOnce(&SavedSession, &mut Spotify) -> Result<T, ClientError>,
    ) -> Result<T, ClientError> {
        let session = self
            .session
            .lock()
            .map_err(|_| ClientError::Unexpected)?
            .as_ref()
            .filter(|s| !s.expired())
            .cloned()
            .ok_or(ClientError::SignedOut)?;
        let client_id = std::env::var("PLAYER_SPOTIFY_CLIENT_ID")
            .map_err(|_| ClientError::SpotifyConfiguration)?;
        let access = if cfg!(feature = "spotify-playback") {
            "streaming"
        } else {
            "catalog"
        };
        let scope = format!(
            "spotify/{access}/{}/{}/{}",
            self.base_url, session.login, client_id
        );
        let mut service = self.spotify.lock().map_err(|_| ClientError::Unexpected)?;
        if service
            .as_ref()
            .is_none_or(|provider| provider.scope != scope)
        {
            let vault = SessionVault::new(&scope);
            let adapter = Spotify::new(&client_id, Box::new(vault))
                .map_err(|_| ClientError::SpotifyConfiguration)?;
            *service = Some(Provider { scope, adapter });
        }
        let provider = service.as_mut().expect("Spotify is initialized");
        operation(&session, &mut provider.adapter)
    }

    pub fn spotify_status(&self) -> Result<SpotifyStatus, ClientError> {
        let result = self.with_spotify(|session, adapter| {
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
            let library: player_library::Library =
                self.read_snapshot("v2/likes", &session.token)?;
            let synced = library
                .connections
                .into_iter()
                .find(|info| info.service == Service::Spotify);
            let connected = local.is_some();
            let account = match (local, synced) {
                (Some(local), Some(synced)) if local.account_id == synced.account_id => {
                    Some(synced)
                }
                (local, synced) => local.or(synced),
            };
            Ok(SpotifyStatus {
                configured: true,
                connected,
                account,
            })
        });
        if matches!(result, Err(ClientError::SpotifyConfiguration)) {
            return Ok(SpotifyStatus {
                configured: false,
                connected: false,
                account: None,
            });
        }
        result
    }

    pub fn spotify_begin(&self) -> Result<url::Url, ClientError> {
        self.with_spotify(
            |_, adapter| match adapter.begin_connect().map_err(provider_error)? {
                Authorization::Browser { url } => Ok(url),
                _ => Err(ClientError::SpotifyUnavailable),
            },
        )
    }

    pub fn spotify_cancel(&self) -> Result<(), ClientError> {
        self.with_spotify(|_, adapter| {
            adapter.cancel_connect();
            Ok(())
        })
    }

    pub fn spotify_finish(&self) -> Result<bool, ClientError> {
        self.with_spotify(
            |_, adapter| match adapter.finish_connect(Duration::from_millis(100)) {
                Ok(_) => Ok(true),
                Err(Error::PendingAuthorization) => Ok(false),
                Err(error) => Err(provider_error(error)),
            },
        )
    }

    pub fn spotify_import(&self) -> Result<(), ClientError> {
        self.with_spotify(|session, adapter| {
            adapter
                .restore()
                .map_err(provider_error)?
                .ok_or(ClientError::SpotifyDisconnected)?;
            let before = self.read_sync_snapshot(&session.token)?;
            let snapshot = read_all_likes(adapter as &mut dyn Catalog, SyncLimits::default())
                .map_err(provider_error)?;
            let body = ProviderImport {
                base_revision: before.library.revision,
                connection: snapshot.connection,
                tracks: snapshot.tracks,
            };
            let response = self
                .agent
                .put(self.endpoint("v2/imports"))
                .header("Authorization", format!("Bearer {}", session.token))
                .send_json(&body)
                .map_err(|_| ClientError::Unavailable)?;
            let status = response.status().as_u16();
            if status == 409 {
                return Err(ClientError::SpotifyConflict);
            }
            validate_status(status)
        })
    }

    pub fn spotify_disconnect(&self) -> Result<(), ClientError> {
        self.with_spotify(|session, adapter| {
            let response = self
                .agent
                .delete(self.endpoint("v2/imports/spotify"))
                .header("Authorization", format!("Bearer {}", session.token))
                .call()
                .map_err(|_| ClientError::Unavailable)?;
            validate_status(response.status().as_u16())?;
            adapter.disconnect().map_err(provider_error)
        })
    }

    #[cfg(feature = "spotify-playback")]
    pub fn spotify_play(
        &self,
        id: &str,
    ) -> Result<Box<dyn player_services::PlaybackSession>, ClientError> {
        self.with_spotify(|_, adapter| {
            use player_services::Playback;
            adapter
                .restore()
                .map_err(provider_error)?
                .ok_or(ClientError::SpotifyDisconnected)?;
            adapter
                .start(
                    &player_library::SourceId::Remote {
                        service: Service::Spotify,
                        track_id: id.into(),
                    },
                    Duration::ZERO,
                )
                .map_err(provider_error)
        })
    }
}

fn provider_error(error: Error) -> ClientError {
    match error {
        Error::AuthorizationRequired | Error::Cancelled => ClientError::SpotifyDisconnected,
        Error::RateLimited { .. } => ClientError::SpotifyRateLimited,
        _ => ClientError::SpotifyUnavailable,
    }
}
