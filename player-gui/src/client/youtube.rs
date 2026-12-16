use std::time::Duration;

use super::{Client, ClientError, ConnectionStatus, SavedSession};
use crate::{
    provider_config::{self, AppCredentials},
    session_vault::SessionVault,
};
use player_library::Service;
use player_services::{Accounts, Authorization, Error, youtube::YouTube};

pub(super) struct Provider {
    scope: String,
    creds: AppCredentials,
    adapter: YouTube,
}

impl Client {
    fn with_youtube<T>(
        &self,
        operation: impl FnOnce(&SavedSession, &AppCredentials, &mut YouTube) -> Result<T, ClientError>,
    ) -> Result<T, ClientError> {
        let session = self.active_session()?;
        let creds = provider_config::load_credentials(
            Service::YouTube,
            self.base_url.as_str(),
            &session.login,
        )?
        .ok_or(ClientError::YoutubeConfiguration)?;
        let secret = creds
            .client_secret
            .clone()
            .ok_or(ClientError::YoutubeConfiguration)?;
        let scope = format!(
            "youtube/{}/{}/{}",
            self.base_url, session.login, creds.client_id
        );
        let mut service = self.youtube.lock().map_err(|_| ClientError::Unexpected)?;
        if service
            .as_ref()
            .is_none_or(|provider| provider.scope != scope || provider.creds != creds)
        {
            let vault = SessionVault::new(&scope);
            let adapter = YouTube::new(&creds.client_id, secret, Box::new(vault))
                .map_err(|_| ClientError::YoutubeConfiguration)?;
            *service = Some(Provider {
                scope,
                creds: creds.clone(),
                adapter,
            });
        }
        let provider = service.as_mut().expect("YouTube is initialized");
        operation(&session, &provider.creds, &mut provider.adapter)
    }

    pub fn youtube_status(&self) -> Result<ConnectionStatus, ClientError> {
        match self.with_youtube(|session, creds, adapter| {
            self.provider_status(session, adapter, creds, provider_error)
        }) {
            Err(ClientError::YoutubeConfiguration) => Ok(ConnectionStatus::unconfigured(
                provider_config::is_env_locked_for(Service::YouTube),
            )),
            other => other,
        }
    }

    pub fn youtube_begin(&self) -> Result<url::Url, ClientError> {
        self.with_youtube(|_, _, adapter| {
            match adapter.begin_connect().map_err(provider_error)? {
                Authorization::Browser { url } => Ok(url),
                _ => Err(ClientError::YoutubeUnavailable),
            }
        })
    }

    pub fn youtube_cancel(&self) -> Result<(), ClientError> {
        self.with_youtube(|_, _, adapter| {
            adapter.cancel_connect();
            Ok(())
        })
    }

    pub fn youtube_finish(&self) -> Result<bool, ClientError> {
        self.with_youtube(|_, _, adapter| {
            match adapter.finish_connect(Duration::from_millis(100)) {
                Ok(_) => Ok(true),
                Err(Error::PendingAuthorization) => Ok(false),
                Err(error) => Err(provider_error(error)),
            }
        })
    }

    pub fn youtube_candidates(
        &self,
        query: &str,
    ) -> Result<Vec<player_library::Track>, ClientError> {
        use player_services::Catalog;
        self.with_youtube(|_, _, adapter| {
            adapter
                .restore()
                .map_err(provider_error)?
                .ok_or(ClientError::YoutubeDisconnected)?;
            adapter
                .search(query, std::num::NonZeroUsize::new(12).unwrap())
                .map_err(provider_error)
        })
    }

    pub fn youtube_import(&self) -> Result<(), ClientError> {
        self.with_youtube(|session, _, adapter| {
            self.import_provider(
                session,
                adapter,
                provider_error,
                ClientError::YoutubeConflict,
            )
        })
    }
    pub fn youtube_disconnect(&self) -> Result<(), ClientError> {
        self.with_youtube(|session, _, adapter| {
            self.disconnect_provider(session, adapter, provider_error)
        })
    }
}

fn provider_error(error: Error) -> ClientError {
    match error {
        Error::AuthorizationRequired | Error::Cancelled => ClientError::YoutubeDisconnected,
        Error::RateLimited { .. } => ClientError::YoutubeRateLimited,
        Error::LimitReached
        | Error::TrackUnavailable
        | Error::InvalidResponse
        | Error::AccountChanged => ClientError::YoutubeIncomplete,
        _ => ClientError::YoutubeUnavailable,
    }
}
