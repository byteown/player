mod oauth;
#[cfg(feature = "spotify-playback")]
mod playback;
#[cfg(test)]
mod tests;

use std::{
    io,
    num::NonZeroUsize,
    time::{Duration, SystemTime},
};

use player_library::{ConnectionInfo, Metadata, Service, SourceId, Track};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use url::Url;

use crate::{Accounts, Authorization, Catalog, CatalogCapabilities, Error, LikePage};
use oauth::PendingAuth;

const ACCOUNTS: &str = "https://accounts.spotify.com/api/token";
const API: &str = "https://api.spotify.com/v1";
const PAGE_LIMIT: usize = 50;

pub trait Credentials: Send {
    fn load(&self) -> io::Result<Option<Vec<u8>>>;
    fn store(&self, payload: &mut [u8]) -> io::Result<()>;
    fn clear(&self) -> io::Result<()>;
}

pub struct Spotify {
    client_id: String,
    agent: ureq::Agent,
    vault: Box<dyn Credentials>,
    session: Option<Session>,
    pending: Option<PendingAuth>,
}

#[derive(Deserialize, Serialize)]
struct Session {
    client_id: String,
    access: String,
    refresh: String,
    expires_at: u64,
    connection: ConnectionInfo,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
    token_type: String,
}

#[derive(Deserialize)]
struct Profile {
    account_id: Option<String>,
    id: String,
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct SavedPage {
    items: Vec<SavedItem>,
    next: Option<String>,
    offset: usize,
    total: usize,
}

#[derive(Deserialize)]
struct SavedItem {
    track: SpotifyTrack,
}

#[derive(Deserialize)]
struct SpotifyTrack {
    id: Option<String>,
    is_local: bool,
    name: String,
    artists: Vec<Artist>,
    album: Album,
    external_ids: Option<ExternalIds>,
    duration_ms: u64,
}

#[derive(Deserialize)]
struct Artist {
    name: String,
}

#[derive(Deserialize)]
struct Album {
    name: String,
    images: Vec<Image>,
}

#[derive(Deserialize)]
struct Image {
    url: String,
    width: Option<u32>,
}

#[derive(Deserialize)]
struct ExternalIds {
    isrc: Option<String>,
}

#[derive(Deserialize)]
struct Search {
    tracks: Matches,
}
#[derive(Deserialize)]
struct Matches {
    items: Vec<SpotifyTrack>,
}

impl Spotify {
    pub fn new(client_id: &str, vault: Box<dyn Credentials>) -> Result<Self, Error> {
        if client_id.len() != 32 || !client_id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::InvalidResponse);
        }
        let agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(8)))
            .http_status_as_error(false)
            .build()
            .into();
        Ok(Self {
            client_id: client_id.into(),
            agent,
            vault,
            session: None,
            pending: None,
        })
    }

    fn session(&self) -> Result<&Session, Error> {
        self.session.as_ref().ok_or(Error::AuthorizationRequired)
    }

    fn install(&mut self, session: Session) -> Result<(), Error> {
        let mut bytes = serde_json::to_vec(&session).map_err(|_| Error::InvalidResponse)?;
        self.vault
            .store(&mut bytes)
            .map_err(|_| Error::Unavailable)?;
        self.session = Some(session);
        Ok(())
    }

    fn refresh(&mut self) -> Result<(), Error> {
        let old = self.session()?;
        let refresh = old.refresh.clone();
        let connection = old.connection.clone();
        let response = self
            .agent
            .post(ACCOUNTS)
            .send_form([
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh),
                ("client_id", &self.client_id),
            ])
            .map_err(|_| Error::Unavailable)?;
        if response.status().as_u16() == 400 || response.status().as_u16() == 401 {
            self.disconnect()?;
            return Err(Error::AuthorizationRequired);
        }
        let tokens: TokenResponse = decode(response)?;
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

    fn get<T: DeserializeOwned>(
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

    fn get_with_access<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, &str)],
        access: &str,
    ) -> Result<T, Error> {
        let response = self
            .agent
            .get(format!("{API}/{path}"))
            .header("Authorization", format!("Bearer {access}"))
            .query_pairs(params.iter().copied())
            .call()
            .map_err(|_| Error::Unavailable)?;
        decode(response)
    }

    fn profile(&self, access: &str) -> Result<ConnectionInfo, Error> {
        let profile: Profile = self.get_with_access("me", &[], access)?;
        let name = profile
            .display_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| profile.id.clone());
        let info = ConnectionInfo {
            service: Service::Spotify,
            account_id: profile
                .account_id
                .filter(|s| !s.is_empty())
                .unwrap_or(profile.id),
            display_name: name,
            last_sync_at: None,
        };
        info.is_valid()
            .then_some(info)
            .ok_or(Error::InvalidResponse)
    }
}

impl Accounts for Spotify {
    fn service(&self) -> Service {
        Service::Spotify
    }

    fn connection(&self) -> Result<Option<ConnectionInfo>, Error> {
        Ok(self
            .session
            .as_ref()
            .map(|session| session.connection.clone()))
    }

    fn begin_connect(&mut self) -> Result<Authorization, Error> {
        let (pending, url) = PendingAuth::start(&self.client_id)?;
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
        let response = self
            .agent
            .post(ACCOUNTS)
            .send_form([
                ("grant_type", "authorization_code"),
                ("client_id", &self.client_id),
                ("code", &code),
                ("redirect_uri", attempt.redirect.as_str()),
                ("code_verifier", &attempt.verifier),
            ])
            .map_err(|_| Error::Unavailable)?;
        let tokens: TokenResponse = decode(response)?;
        if !valid_token(&tokens.access_token) {
            return Err(Error::InvalidResponse);
        }
        let info = self.profile(&tokens.access_token)?;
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
                || session.connection.service != Service::Spotify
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

impl Catalog for Spotify {
    fn service(&self) -> Service {
        Service::Spotify
    }

    fn capabilities(&self) -> CatalogCapabilities {
        CatalogCapabilities {
            likes: true,
            metadata: true,
            search: true,
            recommendations: false,
        }
    }

    fn connection(&self) -> Result<ConnectionInfo, Error> {
        Ok(self.session()?.connection.clone())
    }

    fn likes_page(&mut self, cursor: Option<&str>) -> Result<LikePage, Error> {
        let (offset, previous_total) = match cursor {
            Some(cursor) => {
                let (offset, total) = cursor.split_once(':').ok_or(Error::InvalidResponse)?;
                (
                    offset
                        .parse::<usize>()
                        .map_err(|_| Error::InvalidResponse)?,
                    Some(total.parse::<usize>().map_err(|_| Error::InvalidResponse)?),
                )
            }
            None => (0, None),
        };
        let page: SavedPage = self.get(
            "me/tracks",
            &[
                ("offset", &offset.to_string()),
                ("limit", &PAGE_LIMIT.to_string()),
            ],
        )?;
        page.into_likes(offset, previous_total)
    }

    fn track(&mut self, source: &SourceId) -> Result<Track, Error> {
        let SourceId::Remote {
            service: Service::Spotify,
            track_id,
        } = source
        else {
            return Err(Error::TrackUnavailable);
        };
        if !valid_id(track_id) {
            return Err(Error::TrackUnavailable);
        }
        let track: SpotifyTrack = self.get(&format!("tracks/{track_id}"), &[])?;
        track.into_track()?.ok_or(Error::TrackUnavailable)
    }

    fn search(&mut self, query: &str, limit: NonZeroUsize) -> Result<Vec<Track>, Error> {
        if query.trim().is_empty() || query.len() > 512 {
            return Ok(vec![]);
        }
        let result: Search = self.get(
            "search",
            &[
                ("q", query),
                ("type", "track"),
                ("limit", &limit.get().min(10).to_string()),
            ],
        )?;
        let tracks: Vec<_> = result
            .tracks
            .items
            .into_iter()
            .map(SpotifyTrack::into_track)
            .collect::<Result<_, _>>()?;
        Ok(tracks.into_iter().flatten().collect())
    }
}

impl SavedPage {
    fn into_likes(self, requested: usize, total: Option<usize>) -> Result<LikePage, Error> {
        let Some(end) = self.offset.checked_add(self.items.len()) else {
            return Err(Error::InvalidResponse);
        };
        if self.offset != requested
            || end > self.total
            || total.is_some_and(|t| t != self.total)
            || self.items.len() > PAGE_LIMIT
            || self.next.is_some() != (end < self.total)
            || (self.next.is_some() && self.items.is_empty())
        {
            return Err(Error::InvalidResponse);
        }
        // Build next requests from the fixed API origin. The returned URL only
        // attests that there is a following page and gives the expected offset.
        if let Some(next) = &self.next {
            let url = Url::parse(next).map_err(|_| Error::InvalidResponse)?;
            if url.scheme() != "https"
                || url.host_str() != Some("api.spotify.com")
                || url.path() != "/v1/me/tracks"
                || url.port().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.fragment().is_some()
            {
                return Err(Error::InvalidResponse);
            }
            let mut offsets = url.query_pairs().filter(|(k, _)| k == "offset");
            if offsets.next().and_then(|(_, v)| v.parse::<usize>().ok()) != Some(end)
                || offsets.next().is_some()
            {
                return Err(Error::InvalidResponse);
            }
        }
        let tracks: Vec<_> = self
            .items
            .into_iter()
            .map(|item| item.track.into_track())
            .collect::<Result<_, _>>()?;
        Ok(LikePage {
            tracks: tracks.into_iter().flatten().collect(),
            next: self.next.map(|_| format!("{end}:{}", self.total)),
            total: None,
        })
    }
}

impl SpotifyTrack {
    fn into_track(self) -> Result<Option<Track>, Error> {
        if self.is_local {
            return Ok(None);
        }
        let id = self
            .id
            .filter(|id| valid_id(id))
            .ok_or(Error::InvalidResponse)?;
        let mut result = Track {
            source: SourceId::Remote {
                service: Service::Spotify,
                track_id: id,
            },
            metadata: Metadata {
                title: self.name,
                artists: self.artists.into_iter().map(|a| a.name).collect(),
                album: Some(self.album.name),
                duration_ms: Some(self.duration_ms),
                isrc: self.external_ids.and_then(|ids| ids.isrc),
                ..Metadata::default()
            },
        };
        if !result.is_valid() {
            return Err(Error::InvalidResponse);
        }
        if let Some(image) = self
            .album
            .images
            .into_iter()
            .filter(|image| image.width.is_none_or(|w| w >= 64))
            .min_by_key(|image| image.width.unwrap_or(u32::MAX))
        {
            result.metadata.cover_url = Some(image.url);
            if !result.is_valid() {
                result.metadata.cover_url = None;
            }
        }
        Ok(Some(result))
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}
fn valid_token(token: &str) -> bool {
    (1..=4096).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_graphic())
}
fn now() -> u64 {
    SystemTime::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs()
}

fn decode<T: DeserializeOwned>(mut response: ureq::http::Response<ureq::Body>) -> Result<T, Error> {
    match response.status().as_u16() {
        200..=299 => response
            .body_mut()
            .read_json()
            .map_err(|_| Error::InvalidResponse),
        401 | 403 => Err(Error::AuthorizationRequired),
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
