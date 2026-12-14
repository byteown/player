use std::time::Duration;

use super::{Client, ClientError, ConnectionStatus, SavedSession};
use crate::session_vault::SessionVault;
#[cfg(feature = "spotify-playback")]
use player_library::Service;
use player_services::{Accounts, Authorization, Error, spotify::Spotify};

pub(super) struct Provider {
    scope: String,
    adapter: Spotify,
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

    pub fn spotify_status(&self) -> Result<ConnectionStatus, ClientError> {
        match self
            .with_spotify(|session, adapter| self.provider_status(session, adapter, provider_error))
        {
            Err(ClientError::SpotifyConfiguration) => Ok(ConnectionStatus::unconfigured()),
            other => other,
        }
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
            self.import_provider(
                session,
                adapter,
                provider_error,
                ClientError::SpotifyConflict,
            )
        })
    }
    pub fn spotify_disconnect(&self) -> Result<(), ClientError> {
        self.with_spotify(|session, adapter| {
            self.disconnect_provider(session, adapter, provider_error)
        })
    }

    #[cfg(feature = "spotify-playback")]
    pub fn spotify_play(
        &self,
        id: &str,
        position: Duration,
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
        _ => ClientError::SpotifyUnavailable,
    }
}
