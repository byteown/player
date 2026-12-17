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
    creds: Option<AppCredentials>,
    adapter: Yandex,
}

pub enum YandexBegin {
    BrowserToken(url::Url),
    Device { url: url::Url, user_code: String },
}

impl Client {
    fn ensure_yandex_provider<'a>(
        service: &'a mut Option<Provider>,
        base_url: &url::Url,
        login: &str,
        creds: &Option<AppCredentials>,
    ) -> Result<&'a mut Provider, ClientError> {
        let effective_id = creds
            .as_ref()
            .map_or(player_services::yandex::DEFAULT_CLIENT_ID, |c| {
                c.client_id.as_str()
            });
        let scope = format!("yandex/{base_url}/{login}/{effective_id}");
        if service
            .as_ref()
            .is_none_or(|provider| provider.scope != scope || &provider.creds != creds)
        {
            let vault = SessionVault::new(&scope);
            let adapter = match creds.as_ref() {
                Some(custom) => Yandex::new(
                    &custom.client_id,
                    custom.client_secret.clone(),
                    Box::new(vault),
                ),
                None => Yandex::new_default(Box::new(vault)),
            }
            .map_err(|_| ClientError::YandexConfiguration)?;
            *service = Some(Provider {
                scope,
                creds: creds.clone(),
                adapter,
            });
        }
        Ok(service.as_mut().expect("Yandex is initialized"))
    }

    fn with_yandex<T>(
        &self,
        operation: impl FnOnce(
            &SavedSession,
            Option<&AppCredentials>,
            &mut Yandex,
        ) -> Result<T, ClientError>,
    ) -> Result<T, ClientError> {
        let session = self.active_session()?;
        let creds = provider_config::load_credentials(
            Service::YandexMusic,
            self.base_url.as_str(),
            &session.login,
        )?;
        let mut service = self.yandex.lock().unwrap_or_else(|poisoned| {
            let mut guard = poisoned.into_inner();
            *guard = None;
            guard
        });
        let provider =
            Self::ensure_yandex_provider(&mut service, &self.base_url, &session.login, &creds)?;
        operation(&session, provider.creds.as_ref(), &mut provider.adapter)
    }

    #[cfg(feature = "yandex-playback")]
    pub fn warm_yandex_token(&self) {
        if self
            .yandex_token
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some()
        {
            return;
        }
        let Ok(session) = self.active_session() else {
            return;
        };
        let Ok(creds) = provider_config::load_credentials(
            Service::YandexMusic,
            self.base_url.as_str(),
            &session.login,
        ) else {
            return;
        };
        let Ok(mut service) = self.yandex.try_lock() else {
            return;
        };
        let Ok(provider) =
            Self::ensure_yandex_provider(&mut service, &self.base_url, &session.login, &creds)
        else {
            return;
        };
        if provider.adapter.restore().ok().flatten().is_some() {
            self.cache_yandex_token(&mut provider.adapter);
        }
    }

    pub(super) fn clear_yandex_token(&self) {
        let mut guard = self
            .yandex_token
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = None;
    }

    fn cache_yandex_token(&self, adapter: &mut Yandex) {
        #[cfg(feature = "yandex-playback")]
        {
            let token = adapter.access_token().ok();
            let mut guard = self
                .yandex_token
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = token;
        }
        #[cfg(not(feature = "yandex-playback"))]
        let _ = adapter;
    }

    pub fn yandex_status(&self) -> Result<ConnectionStatus, ClientError> {
        self.with_yandex(|session, creds, adapter| {
            let mode = if creds.is_some() {
                "device"
            } else {
                "browser_token"
            };
            let status = self.provider_status(session, adapter, creds, mode, provider_error)?;
            if status.connected {
                self.cache_yandex_token(adapter);
            } else {
                self.clear_yandex_token();
            }
            Ok(status)
        })
    }

    pub fn yandex_begin(&self) -> Result<YandexBegin, ClientError> {
        self.with_yandex(|_, creds, adapter| {
            if creds.is_some() {
                match adapter.begin_connect().map_err(provider_error)? {
                    Authorization::Device { url, user_code, .. } => {
                        Ok(YandexBegin::Device { url, user_code })
                    }
                    _ => Err(ClientError::YandexUnavailable),
                }
            } else {
                Ok(YandexBegin::BrowserToken(adapter.authorize_url()))
            }
        })
    }

    pub fn yandex_complete_input(&self, input: String) -> Result<(), ClientError> {
        let (access_token, expires_in) =
            player_services::yandex::parse_oauth_input(&input).map_err(provider_error)?;
        self.yandex_complete_token(access_token, expires_in)
    }

    pub fn yandex_complete_token(
        &self,
        access_token: String,
        expires_in: Option<u64>,
    ) -> Result<(), ClientError> {
        self.with_yandex(|_, _, adapter| {
            adapter
                .complete_token_login(&access_token, expires_in)
                .map(|_| {
                    self.clear_provider_cooldown(Service::YandexMusic);
                    self.cache_yandex_token(adapter);
                })
                .map_err(provider_error)
        })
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
                Ok(_) => {
                    self.clear_provider_cooldown(Service::YandexMusic);
                    self.cache_yandex_token(adapter);
                    Ok(true)
                }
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
        self.clear_provider_cooldown(Service::YandexMusic);
        self.with_yandex(|session, _, adapter| {
            let result = self
                .import_provider(
                    session,
                    adapter,
                    provider_error,
                    ClientError::YandexConflict,
                )
                .map(|_| ());
            if result.is_ok() {
                self.cache_yandex_token(adapter);
            }
            result
        })
    }

    pub(super) fn try_sync_yandex(&self) -> Result<Option<bool>, ClientError> {
        self.with_yandex(|session, _, adapter| {
            match adapter.restore() {
                Ok(Some(_)) => {}
                Ok(None) | Err(Error::AuthorizationRequired) => {
                    self.clear_yandex_token();
                    return Ok(None);
                }
                Err(error) => return Err(provider_error(error)),
            }
            self.cache_yandex_token(adapter);
            self.import_provider(
                session,
                adapter,
                provider_error,
                ClientError::YandexConflict,
            )
            .map(Some)
        })
    }
    pub fn yandex_disconnect(&self) -> Result<(), ClientError> {
        self.with_yandex(|session, _, adapter| {
            self.clear_yandex_token();
            self.disconnect_provider(session, adapter, provider_error)
        })
    }

    #[cfg(feature = "yandex-playback")]
    pub fn yandex_play(
        &self,
        id: &str,
        position: Duration,
    ) -> Result<Box<dyn player_services::PlaybackSession>, ClientError> {
        let cached = self
            .yandex_token
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let token = match cached {
            Some(token) => token,
            None => self.with_yandex(|_, _, adapter| {
                adapter
                    .restore()
                    .map_err(provider_error)?
                    .ok_or(ClientError::YandexDisconnected)?;
                let token = adapter.access_token().map_err(provider_error)?;
                let mut guard = self
                    .yandex_token
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                *guard = Some(token.clone());
                Ok(token)
            })?,
        };
        let token_cache = std::sync::Arc::clone(&self.yandex_token);
        player_services::yandex::start_with_token_and_auth_reset(
            token,
            id.to_owned(),
            position,
            Box::new(move || {
                let mut guard = token_cache
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                *guard = None;
            }),
        )
        .map_err(provider_error)
    }

    #[cfg(feature = "yandex-playback")]
    pub fn yandex_prefetch(&self, id: &str) {
        self.warm_yandex_token();
        let token = self
            .yandex_token
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(token) = token {
            player_services::yandex::prefetch_with_token(token, id.to_owned());
        }
    }
}

fn provider_error(error: Error) -> ClientError {
    match error {
        Error::AuthorizationRequired | Error::Cancelled => ClientError::YandexDisconnected,
        Error::RateLimited { .. } => ClientError::YandexRateLimited,
        Error::TrackUnavailable => ClientError::YandexTrackUnavailable,
        Error::PlaybackDevice => ClientError::PlaybackDevice,
        _ => ClientError::YandexUnavailable,
    }
}
