use std::time::Duration;

use super::{Client, ClientError, ConnectionStatus, SavedSession};
use crate::{
    provider_config::{self, AppCredentials},
    session_vault::SessionVault,
};
use player_library::Service;
use player_services::{
    Accounts, Authorization, Catalog, Error, youtube::YouTube, youtube_music::YouTubeMusic,
};

pub(super) enum Adapter {
    Music(YouTubeMusic),
    DataApi(YouTube),
}

pub(super) struct Provider {
    scope: String,
    creds: Option<AppCredentials>,
    adapter: Adapter,
}

pub enum YoutubeBegin {
    BrowserCookies(url::Url),
    BrowserOAuth(url::Url),
}

impl Client {
    fn with_youtube<T>(
        &self,
        operation: impl FnOnce(
            &SavedSession,
            Option<&AppCredentials>,
            &mut Adapter,
        ) -> Result<T, ClientError>,
    ) -> Result<T, ClientError> {
        let session = self.active_session()?;
        let creds = provider_config::load_credentials(
            Service::YouTube,
            self.base_url.as_str(),
            &session.login,
        )?;
        let scope = match creds.as_ref() {
            Some(custom) => format!(
                "youtube/{}/{}/{}",
                self.base_url, session.login, custom.client_id
            ),
            None => format!("ytmusic/{}/{}", self.base_url, session.login),
        };
        let mut service = self.youtube.lock().unwrap_or_else(|poisoned| {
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
                Some(custom) => {
                    let secret = custom
                        .client_secret
                        .clone()
                        .ok_or(ClientError::YoutubeConfiguration)?;
                    Adapter::DataApi(
                        YouTube::new(&custom.client_id, secret, Box::new(vault))
                            .map_err(|_| ClientError::YoutubeConfiguration)?,
                    )
                }
                None => Adapter::Music(
                    YouTubeMusic::new(Box::new(vault))
                        .map_err(|_| ClientError::YoutubeUnavailable)?,
                ),
            };
            *service = Some(Provider {
                scope,
                creds: creds.clone(),
                adapter,
            });
        }
        let provider = service.as_mut().expect("YouTube is initialized");
        operation(&session, provider.creds.as_ref(), &mut provider.adapter)
    }

    pub fn youtube_status(&self) -> Result<ConnectionStatus, ClientError> {
        self.with_youtube(|session, creds, adapter| match adapter {
            Adapter::Music(ytm) => {
                self.provider_status(session, ytm, creds, "browser_cookies", provider_error)
            }
            Adapter::DataApi(yt) => {
                self.provider_status(session, yt, creds, "oauth_google", provider_error)
            }
        })
    }

    pub fn youtube_begin(&self) -> Result<YoutubeBegin, ClientError> {
        self.with_youtube(|_, _, adapter| match adapter {
            Adapter::Music(_) => Ok(YoutubeBegin::BrowserCookies(
                url::Url::parse("https://music.youtube.com").expect("fixed YouTube Music URL"),
            )),
            Adapter::DataApi(yt) => match yt.begin_connect().map_err(provider_error)? {
                Authorization::Browser { url } => Ok(YoutubeBegin::BrowserOAuth(url)),
                _ => Err(ClientError::YoutubeUnavailable),
            },
        })
    }

    pub fn youtube_complete_cookies(&self, cookie_header: String) -> Result<(), ClientError> {
        self.with_youtube(|_, _, adapter| match adapter {
            Adapter::Music(ytm) => ytm
                .connect_with_cookies(&cookie_header)
                .map(|_| self.clear_provider_cooldown(Service::YouTube))
                .map_err(provider_error),
            Adapter::DataApi(_) => Err(ClientError::YoutubeConfiguration),
        })
    }

    pub fn youtube_cancel(&self) -> Result<(), ClientError> {
        self.with_youtube(|_, _, adapter| {
            if let Adapter::DataApi(yt) = adapter {
                yt.cancel_connect();
            }
            Ok(())
        })
    }

    pub fn youtube_finish(&self) -> Result<bool, ClientError> {
        self.with_youtube(|_, _, adapter| match adapter {
            Adapter::Music(_) => Ok(false),
            Adapter::DataApi(yt) => match yt.finish_connect(Duration::from_millis(100)) {
                Ok(_) => {
                    self.clear_provider_cooldown(Service::YouTube);
                    Ok(true)
                }
                Err(Error::PendingAuthorization) => Ok(false),
                Err(error) => Err(provider_error(error)),
            },
        })
    }

    pub fn youtube_candidates(
        &self,
        query: &str,
    ) -> Result<Vec<player_library::Track>, ClientError> {
        self.with_youtube(|_, _, adapter| match adapter {
            Adapter::Music(ytm) => {
                ytm.restore()
                    .map_err(provider_error)?
                    .ok_or(ClientError::YoutubeDisconnected)?;
                ytm.search(query, std::num::NonZeroUsize::new(12).unwrap())
                    .map_err(provider_error)
            }
            Adapter::DataApi(yt) => {
                yt.restore()
                    .map_err(provider_error)?
                    .ok_or(ClientError::YoutubeDisconnected)?;
                yt.search(query, std::num::NonZeroUsize::new(12).unwrap())
                    .map_err(provider_error)
            }
        })
    }

    pub fn youtube_import(&self) -> Result<(), ClientError> {
        self.clear_provider_cooldown(Service::YouTube);
        self.with_youtube(|session, _, adapter| match adapter {
            Adapter::Music(ytm) => self
                .import_provider(session, ytm, provider_error, ClientError::YoutubeConflict)
                .map(|_| ()),
            Adapter::DataApi(yt) => self
                .import_provider(session, yt, provider_error, ClientError::YoutubeConflict)
                .map(|_| ()),
        })
    }

    pub(super) fn try_sync_youtube(&self) -> Result<Option<bool>, ClientError> {
        self.with_youtube(|session, _, adapter| match adapter {
            Adapter::Music(ytm) => {
                match ytm.restore() {
                    Ok(Some(_)) => {}
                    Ok(None) | Err(Error::AuthorizationRequired) => return Ok(None),
                    Err(error) => return Err(provider_error(error)),
                }
                self.import_provider(session, ytm, provider_error, ClientError::YoutubeConflict)
                    .map(Some)
            }
            Adapter::DataApi(yt) => {
                match yt.restore() {
                    Ok(Some(_)) => {}
                    Ok(None) | Err(Error::AuthorizationRequired) => return Ok(None),
                    Err(error) => return Err(provider_error(error)),
                }
                self.import_provider(session, yt, provider_error, ClientError::YoutubeConflict)
                    .map(Some)
            }
        })
    }

    pub fn youtube_disconnect(&self) -> Result<(), ClientError> {
        self.with_youtube(|session, _, adapter| match adapter {
            Adapter::Music(ytm) => self.disconnect_provider(session, ytm, provider_error),
            Adapter::DataApi(yt) => self.disconnect_provider(session, yt, provider_error),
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
