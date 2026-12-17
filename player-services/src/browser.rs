mod oauth;
use crate::{Accounts, Authorization, CredentialStore, Error};
use oauth::PendingAuth;
use player_library::{ConnectionInfo, Service};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    thread,
    time::{Duration, SystemTime},
};
use url::Url;

pub trait Api: Send + Sized {
    const SERVICE: Service;
    const BASE: &str;
    const TOKEN: &str;
    const AUTHORIZE: &str;
    const SCOPE: &str;
    fn profile(client: &BrowserClient<Self>, access: &str) -> Result<ConnectionInfo, Error>;
}
pub struct BrowserClient<P> {
    marker: std::marker::PhantomData<P>,
    secret: Option<String>,
    pub(crate) client_id: String,
    fixed_redirect: Option<(u16, &'static str)>,
    agent: ureq::Agent,
    vault: Box<dyn CredentialStore>,
    session: Option<Session>,
    pending: Option<PendingAuth>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Session {
    client_id: String,
    pub(crate) access: String,
    refresh: String,
    pub(crate) expires_at: u64,
    pub(crate) connection: ConnectionInfo,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
    token_type: String,
}

impl<P: Api> BrowserClient<P> {
    pub(crate) fn build(
        client_id: &str,
        secret: Option<String>,
        vault: Box<dyn CredentialStore>,
    ) -> Result<Self, Error> {
        Self::build_with_redirect(client_id, secret, None, vault)
    }

    pub(crate) fn build_with_redirect(
        client_id: &str,
        secret: Option<String>,
        fixed_redirect: Option<(u16, &'static str)>,
        vault: Box<dyn CredentialStore>,
    ) -> Result<Self, Error> {
        let agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(8)))
            .http_status_as_error(false)
            .build()
            .into();
        Ok(Self {
            marker: std::marker::PhantomData,
            secret,
            client_id: client_id.into(),
            fixed_redirect,
            agent,
            vault,
            session: None,
            pending: None,
        })
    }

    fn token_params<'a, const N: usize>(
        &'a self,
        fields: [(&'a str, &'a str); N],
    ) -> Vec<(&'a str, &'a str)> {
        let mut params = Vec::from(fields);
        if let Some(secret) = &self.secret {
            params.push(("client_secret", secret));
        }
        params
    }
    pub(crate) fn session(&self) -> Result<&Session, Error> {
        self.session.as_ref().ok_or(Error::AuthorizationRequired)
    }

    #[cfg(feature = "spotify-playback")]
    pub(crate) fn access_token(&mut self) -> Result<String, Error> {
        if self.session()?.expires_at <= now().saturating_add(30) {
            self.refresh()?;
        }
        Ok(self.session()?.access.clone())
    }

    fn install(&mut self, session: Session) -> Result<(), Error> {
        let mut bytes = serde_json::to_vec(&session).map_err(|_| Error::InvalidResponse)?;
        self.vault
            .store(&mut bytes)
            .map_err(|_| Error::Unavailable)?;
        self.session = Some(session);
        Ok(())
    }

    pub(crate) fn refresh(&mut self) -> Result<(), Error> {
        let old = self.session()?;
        let refresh = old.refresh.clone();
        let connection = old.connection.clone();
        let mut unauthorized = false;
        let tokens = send_with_backoff::<TokenResponse>(|| {
            let response = self.agent.post(P::TOKEN).send_form(self.token_params([
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh),
                ("client_id", &self.client_id),
            ]))?;
            if matches!(response.status().as_u16(), 400 | 401) {
                unauthorized = true;
            }
            Ok(response)
        });
        if unauthorized {
            self.disconnect()?;
            return Err(Error::AuthorizationRequired);
        }
        let tokens = tokens?;
        let renewed = self.materialize(tokens, Some(refresh), connection)?;
        self.install(renewed)
    }

    fn materialize(
        &self,
        tokens: TokenResponse,
        old_refresh: Option<String>,
        connection: ConnectionInfo,
    ) -> Result<Session, Error> {
        let refresh = tokens
            .refresh_token
            .or(old_refresh)
            .ok_or(Error::InvalidResponse)?;
        if !tokens.token_type.eq_ignore_ascii_case("bearer")
            || !valid_token(&tokens.access_token)
            || !valid_token(&refresh)
            || !(60..=86400).contains(&tokens.expires_in)
        {
            return Err(Error::InvalidResponse);
        }
        Ok(Session {
            client_id: self.client_id.clone(),
            access: tokens.access_token,
            refresh,
            expires_at: now().saturating_add(tokens.expires_in),
            connection,
        })
    }

    pub(crate) fn get<T: DeserializeOwned>(
        &mut self,
        path: &str,
        params: &[(&str, &str)],
    ) -> Result<T, Error> {
        if self.session()?.expires_at <= now().saturating_add(30) {
            self.refresh()?;
        }
        let response = self.get_with_access(path, params, &self.session()?.access);
        if matches!(response, Err(Error::AuthorizationRequired)) {
            self.refresh()?;
            return self.get_with_access(path, params, &self.session()?.access);
        }
        response
    }

    pub(crate) fn get_with_access<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, &str)],
        access: &str,
    ) -> Result<T, Error> {
        let url = format!("{}/{path}", P::BASE);
        send_with_backoff(|| {
            self.agent
                .get(&url)
                .header("Authorization", format!("Bearer {access}"))
                .query_pairs(params.iter().copied())
                .call()
        })
    }
}
impl<P: Api> Accounts for BrowserClient<P> {
    fn service(&self) -> Service {
        P::SERVICE
    }

    fn connection(&self) -> Result<Option<ConnectionInfo>, Error> {
        Ok(self
            .session
            .as_ref()
            .map(|session| session.connection.clone()))
    }

    fn begin_connect(&mut self) -> Result<Authorization, Error> {
        self.cancel_connect();
        let (pending, url) = PendingAuth::start_with_redirect(
            &self.client_id,
            Url::parse(P::AUTHORIZE).expect("fixed URL"),
            P::SCOPE,
            self.fixed_redirect,
        )?;
        self.pending = Some(pending);
        Ok(Authorization::Browser { url })
    }

    fn finish_connect(&mut self, timeout: Duration) -> Result<ConnectionInfo, Error> {
        let attempt = self.pending.as_ref().ok_or(Error::AuthorizationRequired)?;
        let code = match attempt.receive(timeout) {
            Ok(Some(code)) => code,
            Ok(None) => return Err(Error::PendingAuthorization),
            Err(error) => {
                self.cancel_connect();
                return Err(error);
            }
        };
        let attempt = self.pending.take().ok_or(Error::AuthorizationRequired)?;
        let tokens: TokenResponse = send_with_backoff(|| {
            self.agent.post(P::TOKEN).send_form(self.token_params([
                ("grant_type", "authorization_code"),
                ("client_id", &self.client_id),
                ("code", &code),
                ("redirect_uri", attempt.redirect.as_str()),
                ("code_verifier", &attempt.verifier),
            ]))
        })?;
        if !valid_token(&tokens.access_token) {
            return Err(Error::InvalidResponse);
        }
        let info = P::profile(self, &tokens.access_token)?;
        let session = self.materialize(tokens, None, info.clone())?;
        self.install(session)?;
        Ok(info)
    }

    fn cancel_connect(&mut self) {
        self.pending.take();
    }

    fn restore(&mut self) -> Result<Option<ConnectionInfo>, Error> {
        if self.session.is_none() {
            let Some(bytes) = self.vault.load().map_err(|_| Error::Unavailable)? else {
                return Ok(None);
            };
            let session: Session =
                serde_json::from_slice(&bytes).map_err(|_| Error::InvalidResponse)?;
            if session.client_id != self.client_id
                || !valid_token(&session.access)
                || !valid_token(&session.refresh)
                || !session.connection.is_valid()
                || session.connection.service != P::SERVICE
            {
                return Err(Error::AuthorizationRequired);
            }
            self.session = Some(session);
        }
        if self.session()?.expires_at <= now().saturating_add(30) {
            self.refresh()?;
        }
        Accounts::connection(self)
    }

    fn disconnect(&mut self) -> Result<(), Error> {
        self.cancel_connect();
        self.vault.clear().map_err(|_| Error::Unavailable)?;
        self.session.take();
        Ok(())
    }
}

fn valid_token(token: &str) -> bool {
    (1..=4096).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_graphic())
}
pub(crate) fn now() -> u64 {
    SystemTime::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs()
}

pub(crate) fn send_with_backoff<T: DeserializeOwned>(
    mut request: impl FnMut() -> Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<T, Error> {
    for attempt in 1_u64..=3 {
        let response = request().map_err(|_| Error::Unavailable)?;
        match decode(response) {
            Err(Error::RateLimited { retry_after }) if attempt < 3 => {
                let delay = retry_after.unwrap_or_else(|| Duration::from_secs(2 * attempt));
                if delay > Duration::from_secs(10) {
                    return Err(Error::RateLimited { retry_after });
                }
                thread::sleep(delay);
            }
            other => return other,
        }
    }
    unreachable!()
}

fn decode<T: DeserializeOwned>(mut response: ureq::http::Response<ureq::Body>) -> Result<T, Error> {
    match response.status().as_u16() {
        200..=299 => response
            .body_mut()
            .read_json()
            .map_err(|_| Error::InvalidResponse),
        401 => Err(Error::AuthorizationRequired),
        403 => Err(Error::Unsupported),
        404 => Err(Error::TrackUnavailable),
        429 => Err(Error::RateLimited {
            retry_after: response
                .headers()
                .get("Retry-After")
                .and_then(|h| h.to_str().ok())
                .and_then(|h| h.parse::<u64>().ok())
                .map(Duration::from_secs),
        }),
        500..=599 => Err(Error::Unavailable),
        _ => Err(Error::InvalidResponse),
    }
}
