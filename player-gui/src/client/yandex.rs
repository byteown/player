use std::time::Duration;

use super::{Client, ClientError, ConnectionStatus, SavedSession};
use crate::{
    provider_config::{self, AppCredentials},
    session_vault::SessionVault,
};
use player_library::Service;
use player_services::{Accounts, Authorization, Error, yandex::Yandex};

pub(super) struct Provider {
    scope: String,
    creds: AppCredentials,
    adapter: Yandex,
}

impl Client {
    fn with_yandex<T>(
        &self,
        operation: impl FnOnce(&SavedSession, &AppCredentials, &mut Yandex) -> Result<T, ClientError>,
    ) -> Result<T, ClientError> {
        let session = self.active_session()?;
        let creds = provider_config::load_credentials(
            Service::YandexMusic,
            self.base_url.as_str(),
            &session.login,
        )?
        .ok_or(ClientError::YandexConfiguration)?;
        let scope = format!(
            "yandex/{}/{}/{}",
            self.base_url, session.login, creds.client_id
        );
        let mut service = self.yandex.lock().map_err(|_| ClientError::Unexpected)?;
        if service
            .as_ref()
            .is_none_or(|provider| provider.scope != scope || provider.creds != creds)
        {
            let vault = SessionVault::new(&scope);
            let adapter = Yandex::new(
                &creds.client_id,
                creds.client_secret.clone(),
                Box::new(vault),
            )
            .map_err(|_| ClientError::YandexConfiguration)?;
            *service = Some(Provider {
                scope,
                creds: creds.clone(),
                adapter,
            });
        }
        let provider = service.as_mut().expect("Yandex is initialized");
        operation(&session, &provider.creds, &mut provider.adapter)
    }

    pub fn yandex_status(&self) -> Result<ConnectionStatus, ClientError> {
        match self.with_yandex(|session, creds, adapter| {
            self.provider_status(session, adapter, creds, provider_error)
        }) {
            Err(ClientError::YandexConfiguration) => Ok(ConnectionStatus::unconfigured(
                provider_config::is_env_locked_for(Service::YandexMusic),
            )),
            other => other,
        }
    }

    pub fn yandex_begin(&self) -> Result<(url::Url, String), ClientError> {
        self.with_yandex(
            |_, _, adapter| match adapter.begin_connect().map_err(provider_error)? {
                Authorization::Device { url, user_code, .. } => Ok((url, user_code)),
                _ => Err(ClientError::YandexUnavailable),
            },
        )
    }

    pub fn yandex_cancel(&self) -> Result<(), ClientError> {
        self.with_yandex(|_, _, adapter| {
            adapter.cancel_connect();
            Ok(())
        })
    }

    pub fn yandex_finish(&self) -> Result<bool, ClientError> {
        self.with_yandex(
            |_, _, adapter| match adapter.finish_connect(Duration::ZERO) {
                Ok(_) => Ok(true),
                Err(Error::PendingAuthorization) => Ok(false),
                Err(error) => Err(provider_error(error)),
            },
        )
    }

    pub fn yandex_candidates(
        &self,
        query: &str,
    ) -> Result<Vec<player_library::Track>, ClientError> {
        use player_services::Catalog;
        self.with_yandex(|_, _, adapter| {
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
        self.with_yandex(|session, _, adapter| {
            self.import_provider(
                session,
                adapter,
                provider_error,
                ClientError::YandexConflict,
            )
        })
    }
    pub fn yandex_disconnect(&self) -> Result<(), ClientError> {
        self.with_yandex(|session, _, adapter| {
            self.disconnect_provider(session, adapter, provider_error)
        })
    }

    #[cfg(feature = "yandex-playback")]
    pub fn yandex_play(
        &self,
        id: &str,
    ) -> Result<Box<dyn player_services::PlaybackSession>, ClientError> {
        self.with_yandex(|_, _, adapter| {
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
