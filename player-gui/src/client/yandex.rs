use std::time::Duration;

use player_library::{ConnectionInfo, Service, sync::ProviderImport};
use player_services::{
    Accounts, Authorization, Catalog, Error, SyncLimits, read_all_likes, yandex::Yandex,
};
use serde::Serialize;

use super::{Client, ClientError, SavedSession, validate_status};
use crate::session_vault::SessionVault;

pub(super) struct Provider {
    scope: String,
    adapter: Yandex,
}

#[derive(Serialize)]
pub struct YandexStatus {
    pub configured: bool,
    pub connected: bool,
    pub account: Option<ConnectionInfo>,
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

    pub fn yandex_status(&self) -> Result<YandexStatus, ClientError> {
        let result = self.with_yandex(|session, adapter| {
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
                .find(|info| info.service == Service::YandexMusic);
            let connected = local.is_some();
            let account = match (local, synced) {
                (Some(local), Some(synced)) if local.account_id == synced.account_id => {
                    Some(synced)
                }
                (local, synced) => local.or(synced),
            };
            Ok(YandexStatus {
                configured: true,
                connected,
                account,
            })
        });
        if matches!(result, Err(ClientError::YandexConfiguration)) {
            return Ok(YandexStatus {
                configured: false,
                connected: false,
                account: None,
            });
        }
        result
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

    pub fn yandex_import(&self) -> Result<(), ClientError> {
        self.with_yandex(|session, adapter| {
            adapter
                .restore()
                .map_err(provider_error)?
                .ok_or(ClientError::YandexDisconnected)?;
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
                return Err(ClientError::YandexConflict);
            }
            validate_status(status)
        })
    }

    pub fn yandex_disconnect(&self) -> Result<(), ClientError> {
        self.with_yandex(|session, adapter| {
            let response = self
                .agent
                .delete(self.endpoint("v2/imports/yandex_music"))
                .header("Authorization", format!("Bearer {}", session.token))
                .call()
                .map_err(|_| ClientError::Unavailable)?;
            validate_status(response.status().as_u16())?;
            adapter.disconnect().map_err(provider_error)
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
