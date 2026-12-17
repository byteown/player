use std::time::Duration;

use super::{Client, ClientError, ConnectionStatus, SavedSession};
use crate::{
    provider_config::{self, AppCredentials},
    session_vault::SessionVault,
};
use player_library::Service;
use player_services::{Accounts, Authorization, Error, spotify::Spotify};

pub(super) struct Provider {
    scope: String,
    creds: Option<AppCredentials>,
    adapter: Spotify,
}

impl Client {
    fn with_spotify<T>(
        &self,
        operation: impl FnOnce(
            &SavedSession,
            Option<&AppCredentials>,
            &mut Spotify,
        ) -> Result<T, ClientError>,
    ) -> Result<T, ClientError> {
        let session = self.active_session()?;
        let creds = provider_config::load_credentials(
            Service::Spotify,
            self.base_url.as_str(),
            &session.login,
        )?;
        let access = if cfg!(feature = "spotify-playback") {
            "streaming"
        } else {
            "catalog"
        };
        let effective_id = creds
            .as_ref()
            .map_or(player_services::spotify::DEFAULT_CLIENT_ID, |c| {
                c.client_id.as_str()
            });
        let scope = format!(
            "spotify/{access}/{}/{}/{}",
            self.base_url, session.login, effective_id
        );
        let mut service = self.spotify.lock().unwrap_or_else(|poisoned| {
            let mut guard = poisoned.into_inner();
            *guard = None;
            guard
        });
        if service
            .as_ref()
            .is_none_or(|provider| provider.scope != scope || provider.creds != creds)
        {
            let vault = SessionVault::new(&scope);
            let adapter = match creds.as_ref() {
                Some(custom) => Spotify::new(&custom.client_id, Box::new(vault)),
                None => Spotify::new_default(Box::new(vault)),
            }
            .map_err(|_| ClientError::SpotifyConfiguration)?;
            *service = Some(Provider {
                scope,
                creds: creds.clone(),
                adapter,
            });
        }
        let provider = service.as_mut().expect("Spotify is initialized");
        operation(&session, provider.creds.as_ref(), &mut provider.adapter)
    }

    pub fn spotify_status(&self) -> Result<ConnectionStatus, ClientError> {
        self.with_spotify(|session, creds, adapter| {
            self.provider_status(session, adapter, creds, "pkce", provider_error)
        })
    }

    pub fn spotify_begin(&self) -> Result<url::Url, ClientError> {
        self.with_spotify(|_, _, adapter| {
            match adapter.begin_connect().map_err(provider_error)? {
                Authorization::Browser { url } => Ok(url),
                _ => Err(ClientError::SpotifyUnavailable),
            }
        })
    }

    pub fn spotify_cancel(&self) -> Result<(), ClientError> {
        self.with_spotify(|_, _, adapter| {
            adapter.cancel_connect();
            Ok(())
        })
    }

    pub fn spotify_finish(&self) -> Result<bool, ClientError> {
        self.with_spotify(|_, _, adapter| {
            match adapter.finish_connect(Duration::from_millis(100)) {
                Ok(_) => {
                    self.clear_provider_cooldown(Service::Spotify);
                    Ok(true)
                }
                Err(Error::PendingAuthorization) => Ok(false),
                Err(error) => Err(provider_error(error)),
            }
        })
    }

    pub fn spotify_import(&self) -> Result<(), ClientError> {
        self.clear_provider_cooldown(Service::Spotify);
        self.with_spotify(|session, _, adapter| {
            self.import_provider(
                session,
                adapter,
                provider_error,
                ClientError::SpotifyConflict,
            )
            .map(|_| ())
        })
    }

    pub(super) fn try_sync_spotify(&self) -> Result<Option<bool>, ClientError> {
        self.with_spotify(|session, _, adapter| {
            match adapter.restore() {
                Ok(Some(_)) => {}
                Ok(None) | Err(Error::AuthorizationRequired) => return Ok(None),
                Err(error) => return Err(provider_error(error)),
            }
            self.import_provider(
                session,
                adapter,
                provider_error,
                ClientError::SpotifyConflict,
            )
            .map(Some)
        })
    }
    pub fn spotify_disconnect(&self) -> Result<(), ClientError> {
        self.with_spotify(|session, _, adapter| {
            self.disconnect_provider(session, adapter, provider_error)
        })
    }

    #[cfg(feature = "spotify-playback")]
    pub fn spotify_play(
        &self,
        id: &str,
        position: Duration,
    ) -> Result<Box<dyn player_services::PlaybackSession>, ClientError> {
        self.with_spotify(|_, _, adapter| {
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
                    position,
                )
                .map_err(provider_error)
        })
    }
}

fn provider_error(error: Error) -> ClientError {
    match error {
        Error::AuthorizationRequired | Error::Cancelled => ClientError::SpotifyDisconnected,
        Error::RateLimited { .. } => ClientError::SpotifyRateLimited,
        Error::Unsupported => ClientError::SpotifyAccessDenied,
        Error::InvalidResponse | Error::AccountChanged | Error::LimitReached => {
            ClientError::SpotifyIncomplete
        }
        _ => ClientError::SpotifyUnavailable,
    }
}
