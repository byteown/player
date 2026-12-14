use std::time::Duration;

use super::{Client, ClientError, ConnectionStatus, SavedSession};
use crate::session_vault::SessionVault;
#[cfg(feature = "yandex-playback")]
use player_library::Service;
use player_services::{Accounts, Authorization, Error, yandex::Yandex};

pub(super) struct Provider {
    scope: String,
    adapter: Yandex,
}

impl Client {
    fn with_yandex<T>(
        &self,
        operation: impl FnOnce(&SavedSession, &mut Yandex) -> Result<T, ClientError>,
    ) -> Result<T, ClientError> {
        let session = self
            .session
            .lock()
            .map_err(|_| ClientError::Unexpected)?
            .as_ref()
            .filter(|s| !s.expired())
            .cloned()
            .ok_or(ClientError::SignedOut)?;
        let client_id = std::env::var("PLAYER_YANDEX_CLIENT_ID")
            .map_err(|_| ClientError::YandexConfiguration)?;
        let scope = format!("yandex/{}/{}/{}", self.base_url, session.login, client_id);
        let mut service = self.yandex.lock().map_err(|_| ClientError::Unexpected)?;
        if service
            .as_ref()
            .is_none_or(|provider| provider.scope != scope)
        {
            let vault = SessionVault::new(&scope);
            let secret = std::env::var("PLAYER_YANDEX_CLIENT_SECRET")
                .ok()
                .filter(|s| !s.is_empty());
            let adapter = Yandex::new(&client_id, secret, Box::new(vault))
                .map_err(|_| ClientError::YandexConfiguration)?;
            *service = Some(Provider { scope, adapter });
        }
        let provider = service.as_mut().expect("Yandex is initialized");
        operation(&session, &mut provider.adapter)
    }

    pub fn yandex_status(&self) -> Result<ConnectionStatus, ClientError> {
        match self
            .with_yandex(|session, adapter| self.provider_status(session, adapter, provider_error))
        {
            Err(ClientError::YandexConfiguration) => Ok(ConnectionStatus::unconfigured()),
            other => other,
        }
    }

    pub fn yandex_begin(&self) -> Result<(url::Url, String), ClientError> {
        self.with_yandex(
            |_, adapter| match adapter.begin_connect().map_err(provider_error)? {
                Authorization::Device { url, user_code, .. } => Ok((url, user_code)),
                _ => Err(ClientError::YandexUnavailable),
            },
        )
    }

    pub fn yandex_cancel(&self) -> Result<(), ClientError> {
        self.with_yandex(|_, adapter| {
            adapter.cancel_connect();
            Ok(())
        })
    }

    pub fn yandex_finish(&self) -> Result<bool, ClientError> {
        self.with_yandex(|_, adapter| match adapter.finish_connect(Duration::ZERO) {
            Ok(_) => Ok(true),
            Err(Error::PendingAuthorization) => Ok(false),
            Err(error) => Err(provider_error(error)),
        })
    }

    pub fn yandex_candidates(
        &self,
        query: &str,
    ) -> Result<Vec<player_library::Track>, ClientError> {
        use player_services::Catalog;
        self.with_yandex(|_, adapter| {
            adapter
                .restore()
                .map_err(provider_error)?
                .ok_or(ClientError::YandexDisconnected)?;
            adapter
                .search(query, std::num::NonZeroUsize::new(12).unwrap())
                .map_err(provider_error)
        })
    }

    pub fn yandex_import(&self) -> Result<(), ClientError> {
        self.with_yandex(|session, adapter| {
            self.import_provider(
                session,
                adapter,
                provider_error,
                ClientError::YandexConflict,
            )
        })
    }
    pub fn yandex_disconnect(&self) -> Result<(), ClientError> {
        self.with_yandex(|session, adapter| {
            self.disconnect_provider(session, adapter, provider_error)
        })
    }

    #[cfg(feature = "yandex-playback")]
    pub fn yandex_play(
        &self,
        id: &str,
    ) -> Result<Box<dyn player_services::PlaybackSession>, ClientError> {
        self.with_yandex(|_, adapter| {
            use player_services::Playback;
            adapter
                .restore()
                .map_err(provider_error)?
                .ok_or(ClientError::YandexDisconnected)?;
            adapter
                .start(
                    &player_library::SourceId::Remote {
                        service: Service::YandexMusic,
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
        Error::AuthorizationRequired | Error::Cancelled => ClientError::YandexDisconnected,
        Error::RateLimited { .. } => ClientError::YandexRateLimited,
        _ => ClientError::YandexUnavailable,
    }
}
