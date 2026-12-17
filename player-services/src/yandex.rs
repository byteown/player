//! Read-only Yandex Music adapter using a user's authorized OAuth account.

use std::{
    collections::HashMap,
    num::NonZeroUsize,
    time::{Duration, Instant, SystemTime},
};

use player_library::{ConnectionInfo, Metadata, Service, SourceId, Track};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use url::Url;

use crate::{Accounts, Authorization, Catalog, CatalogCapabilities, Error, LikePage};

#[cfg(feature = "yandex-playback")]
mod playback;
#[cfg(feature = "yandex-playback")]
pub use playback::{prefetch_with_token, start_with_token, start_with_token_and_auth_reset};
#[cfg(test)]
mod tests;

const OAUTH: &str = "https://oauth.yandex.ru";
const API: &str = "https://api.music.yandex.net";
const CLIENT_HEADER: &str = "YandexMusicAndroid/24023621";
const PAGE: usize = 75;

use crate::CredentialStore;

pub struct Yandex {
    client_id: String,
    client_secret: Option<String>,
    vault: Box<dyn CredentialStore>,
    agent: ureq::Agent,
    session: Option<Session>,
    pending: Option<Pending>,
    likes: Option<FullList>,
}

struct Pending {
    code: String,
    deadline: Instant,
    next_poll: Instant,
    interval: Duration,
}
struct FullList {
    ids: Vec<String>,
    request_ids: Vec<String>,
    revision: u64,
}

#[derive(Serialize, Deserialize)]
struct Session {
    client_id: String,
    access: String,
    refresh: Option<String>,
    expires_at: u64,
    connection: ConnectionInfo,
}

#[derive(Deserialize)]
struct DeviceCode {
    device_code: String,
    user_code: String,
    verification_url: String,
    expires_in: u64,
    interval: Option<u64>,
}

#[derive(Deserialize)]
struct OAuthError {
    error: String,
}
#[derive(Deserialize)]
struct Token {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
}

#[derive(Deserialize)]
struct ResultBody<T> {
    result: T,
}

#[derive(Deserialize)]
struct AccountResult {
    account: Account,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Account {
    uid: u64,
    login: Option<String>,
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct Likes {
    library: TrackList,
}
#[derive(Deserialize)]
struct TrackList {
    revision: u64,
    tracks: Vec<ShortTrack>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShortTrack {
    id: Id,
    album_id: Option<Id>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Id {
    Number(u64),
    String(String),
}
impl Id {
    fn into_id(self) -> Result<String, Error> {
        let id = match self {
            Self::Number(n) => n.to_string(),
            Self::String(s) => s,
        };
        if (1..=16).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit()) && id != "0" {
            Ok(id)
        } else {
            Err(Error::InvalidResponse)
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum YandexCover {
    Uri(String),
    Object {
        uri: Option<String>,
        #[serde(default, rename = "itemsUri")]
        items_uri: Vec<String>,
        #[serde(default)]
        dir: Option<String>,
    },
}

impl YandexCover {
    fn into_uris(self) -> Vec<String> {
        match self {
            Self::Uri(uri) => vec![uri],
            Self::Object {
                uri,
                mut items_uri,
                dir,
            } => {
                let mut out = Vec::with_capacity(1 + items_uri.len());
                if let Some(u) = uri {
                    out.push(u);
                }
                out.append(&mut items_uri);
                if out.is_empty()
                    && let Some(d) = dir
                {
                    out.push(d);
                }
                out
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct YandexTrack {
    id: Id,
    available: Option<bool>,
    title: String,
    version: Option<String>,
    cover_uri: Option<String>,
    og_image: Option<String>,
    cover: Option<YandexCover>,
    #[serde(default)]
    artists: Vec<Artist>,
    #[serde(default)]
    albums: Vec<Album>,
    duration_ms: Option<u64>,
}
#[derive(Deserialize)]
struct Artist {
    name: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Album {
    title: Option<String>,
    cover_uri: Option<String>,
    og_image: Option<String>,
    cover: Option<YandexCover>,
}
#[derive(Deserialize)]
struct Search {
    tracks: Option<SearchTracks>,
}
#[derive(Deserialize)]
struct SearchTracks {
    results: Vec<YandexTrack>,
}

pub const DEFAULT_CLIENT_ID: &str = "23cabbbdc6cd418abb4b39c32c41195d";

impl Yandex {
    pub fn new(
        client_id: &str,
        client_secret: Option<String>,
        vault: Box<dyn CredentialStore>,
    ) -> Result<Self, Error> {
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
            client_secret,
            vault,
            agent,
            session: None,
            pending: None,
            likes: None,
        })
    }

    pub fn new_default(vault: Box<dyn CredentialStore>) -> Result<Self, Error> {
        Self::new(DEFAULT_CLIENT_ID, None, vault)
    }

    #[cfg(feature = "yandex-playback")]
    pub fn access_token(&mut self) -> Result<String, Error> {
        if self.session()?.expires_at <= now().saturating_add(30) {
            self.refresh()?;
        }
        Ok(self.session()?.access.clone())
    }

    pub fn authorize_url(&self) -> Url {
        let mut url = Url::parse(&format!("{OAUTH}/authorize")).expect("fixed Yandex OAuth URL");
        url.query_pairs_mut()
            .append_pair("response_type", "token")
            .append_pair("client_id", &self.client_id);
        url
    }

    pub fn complete_token_login(
        &mut self,
        access_token: &str,
        expires_in: Option<u64>,
    ) -> Result<ConnectionInfo, Error> {
        if !valid_token(access_token) {
            return Err(Error::InvalidResponse);
        }
        let info = self.profile(access_token)?;
        let token = Token {
            access_token: access_token.to_owned(),
            refresh_token: None,
            expires_in: expires_in.filter(|&secs| secs > 0).unwrap_or(31_536_000),
        };
        self.pending = None;
        self.likes = None;
        self.save_token(token, None, info.clone())?;
        Ok(info)
    }

    fn session(&self) -> Result<&Session, Error> {
        self.session.as_ref().ok_or(Error::AuthorizationRequired)
    }

    fn install(&mut self, session: Session) -> Result<(), Error> {
        let mut bytes = serde_json::to_vec(&session).map_err(|_| Error::InvalidResponse)?;
        let stored = self.vault.store(&mut bytes);
        bytes.fill(0);
        stored.map_err(|_| Error::Unavailable)?;
        self.session = Some(session);
        Ok(())
    }

    fn profile(&self, access: &str) -> Result<ConnectionInfo, Error> {
        let out: AccountResult = self.api("account/status", access, &[])?;
        let account = out.account;
        if account.uid == 0 {
            return Err(Error::InvalidResponse);
        }
        let result = ConnectionInfo {
            service: Service::YandexMusic,
            account_id: account.uid.to_string(),
            display_name: account
                .display_name
                .filter(|s| !s.trim().is_empty())
                .or(account.login)
                .unwrap_or_else(|| account.uid.to_string()),
            last_sync_at: None,
        };
        result
            .is_valid()
            .then_some(result)
            .ok_or(Error::InvalidResponse)
    }

    fn save_token(
        &mut self,
        token: Token,
        previous: Option<String>,
        connection: ConnectionInfo,
    ) -> Result<(), Error> {
        let refresh = token.refresh_token.or(previous);
        if !valid_token(&token.access_token)
            || refresh.as_deref().is_some_and(|t| !valid_token(t))
            || token.expires_in == 0
        {
            return Err(Error::InvalidResponse);
        }
        self.install(Session {
            client_id: self.client_id.clone(),
            access: token.access_token,
            refresh,
            expires_at: now().saturating_add(token.expires_in),
            connection,
        })
    }

    fn token_request<'a>(
        &'a self,
        mut form: Vec<(&'a str, &'a str)>,
    ) -> Result<ureq::http::Response<ureq::Body>, Error> {
        form.push(("client_id", &self.client_id));
        if let Some(secret) = &self.client_secret {
            form.push(("client_secret", secret));
        }
        self.agent
            .post(format!("{OAUTH}/token"))
            .send_form(form)
            .map_err(|_| Error::Unavailable)
    }

    fn refresh(&mut self) -> Result<(), Error> {
        let pending = self.session()?;
        let Some(refresh) = pending.refresh.clone() else {
            let _ = self.disconnect();
            return Err(Error::AuthorizationRequired);
        };
        let connection = pending.connection.clone();
        let response = self.token_request(vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh),
        ])?;
        if response.status().as_u16() == 400 || response.status().as_u16() == 401 {
            self.disconnect()?;
            return Err(Error::AuthorizationRequired);
        }
        let renewed: Token = decode(response)?;
        self.save_token(renewed, Some(refresh), connection)
    }

    fn api<T: DeserializeOwned>(
        &self,
        path: &str,
        access: &str,
        params: &[(&str, &str)],
    ) -> Result<T, Error> {
        let response = self
            .agent
            .get(format!("{API}/{path}"))
            .header("Authorization", format!("OAuth {access}"))
            .header("X-Yandex-Music-Client", CLIENT_HEADER)
            .query_pairs(params.iter().copied())
            .call()
            .map_err(|_| Error::Unavailable)?;
        let data: ResultBody<T> = decode(response)?;
        Ok(data.result)
    }

    fn get<T: DeserializeOwned>(
        &mut self,
        path: &str,
        params: &[(&str, &str)],
    ) -> Result<T, Error> {
        if self.session()?.expires_at <= now().saturating_add(30) {
            self.refresh()?;
        }
        let result = self.api(path, &self.session()?.access, params);
        if matches!(result, Err(Error::AuthorizationRequired)) {
            self.refresh()?;
            return self.api(path, &self.session()?.access, params);
        }
        result
    }

    fn load_likes(&mut self) -> Result<FullList, Error> {
        let account = self.session()?.connection.account_id.clone();
        let payload: Likes = self.get(
            &format!("users/{account}/likes/tracks"),
            &[("if-modified-since-revision", "0")],
        )?;
        if payload.library.tracks.len() > 100_000 {
            return Err(Error::LimitReached);
        }
        let mut ids = Vec::with_capacity(payload.library.tracks.len());
        let mut request_ids = Vec::with_capacity(payload.library.tracks.len());
        for t in payload.library.tracks {
            let id = t.id.into_id()?;
            let req = match t.album_id.and_then(|aid| aid.into_id().ok()) {
                Some(album_id) => format!("{id}:{album_id}"),
                None => id.clone(),
            };
            ids.push(id);
            request_ids.push(req);
        }
        Ok(FullList {
            ids,
            request_ids,
            revision: payload.library.revision,
        })
    }

    fn tracks(&mut self, ids: &[String]) -> Result<Vec<Track>, Error> {
        self.tracks_for(ids, ids)
    }

    fn tracks_for(
        &mut self,
        canonical_ids: &[String],
        request_ids: &[String],
    ) -> Result<Vec<Track>, Error> {
        if canonical_ids.is_empty() {
            return Ok(vec![]);
        }
        if self.session()?.expires_at <= now().saturating_add(30) {
            self.refresh()?;
        }
        let id_list = request_ids.join(",");
        let agent = self.agent.clone();
        let request = |access: &str| {
            agent
                .post(format!("{API}/tracks"))
                .header("Authorization", format!("OAuth {access}"))
                .header("X-Yandex-Music-Client", CLIENT_HEADER)
                .send_form([("track-ids", id_list.as_str()), ("with-positions", "false")])
                .map_err(|_| Error::Unavailable)
                .and_then(decode::<ResultBody<Vec<YandexTrack>>>)
        };
        let response = match request(&self.session()?.access) {
            Err(Error::AuthorizationRequired) => {
                self.refresh()?;
                request(&self.session()?.access)?
            }
            result => result?,
        };
        let mut mapped = HashMap::with_capacity(canonical_ids.len());
        for track in response.result {
            let (id, track) = track.into_track()?;
            if mapped.insert(id, track).is_some() {
                return Err(Error::InvalidResponse);
            }
        }
        if mapped.len() != canonical_ids.len() {
            return Err(Error::InvalidResponse);
        }
        let tracks: Vec<Track> = canonical_ids
            .iter()
            .map(|id| mapped.remove(id).ok_or(Error::InvalidResponse))
            .collect::<Result<Vec<_>, _>>()?;
        let missing = tracks
            .iter()
            .filter(|t| t.metadata.cover_url.is_none())
            .count();
        if missing > 0 {
            eprintln!("yandex tracks without cover: {missing}/{}", tracks.len());
        }
        Ok(tracks)
    }
}

impl Accounts for Yandex {
    fn service(&self) -> Service {
        Service::YandexMusic
    }
    fn connection(&self) -> Result<Option<ConnectionInfo>, Error> {
        Ok(self.session.as_ref().map(|s| s.connection.clone()))
    }
    fn begin_connect(&mut self) -> Result<Authorization, Error> {
        let mut device = [0; 16];
        getrandom::fill(&mut device).map_err(|_| Error::Unavailable)?;
        let id = device
            .iter()
            .fold(String::with_capacity(32), |mut s, octet| {
                use std::fmt::Write as _;
                let _ = write!(s, "{octet:02x}");
                s
            });
        let response = self
            .agent
            .post(format!("{OAUTH}/device/code"))
            .send_form([
                ("client_id", self.client_id.as_str()),
                ("device_id", &id),
                ("device_name", "Player"),
            ])
            .map_err(|_| Error::Unavailable)?;
        let code: DeviceCode = decode(response)?;
        let url = Url::parse(&code.verification_url).map_err(|_| Error::InvalidResponse)?;
        if url.scheme() != "https"
            || url.host_str() != Some("oauth.yandex.ru")
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || !valid_token(&code.device_code)
            || code.user_code.is_empty()
            || code.user_code.len() > 64
            || code.user_code.contains(char::is_control)
            || !(5..=1800).contains(&code.expires_in)
        {
            return Err(Error::InvalidResponse);
        }
        let interval = Duration::from_secs(code.interval.unwrap_or(5).clamp(2, 120));
        let expires_in = Duration::from_secs(code.expires_in);
        let at = Instant::now();
        self.pending = Some(Pending {
            code: code.device_code,
            deadline: at + expires_in,
            next_poll: at + interval,
            interval,
        });
        Ok(Authorization::Device {
            url,
            user_code: code.user_code,
            expires_in,
        })
    }
    fn finish_connect(&mut self, _timeout: Duration) -> Result<ConnectionInfo, Error> {
        let request = self.pending.as_mut().ok_or(Error::AuthorizationRequired)?;
        let at = Instant::now();
        if at >= request.deadline {
            self.cancel_connect();
            return Err(Error::Cancelled);
        }
        if at < request.next_poll {
            return Err(Error::PendingAuthorization);
        }
        request.next_poll = at + request.interval;
        let code = request.code.clone();
        let mut response =
            self.token_request(vec![("grant_type", "device_code"), ("code", &code)])?;
        if response.status().as_u16() == 400 {
            let body: OAuthError = response
                .body_mut()
                .read_json()
                .map_err(|_| Error::InvalidResponse)?;
            match body.error.as_str() {
                "authorization_pending" => return Err(Error::PendingAuthorization),
                "slow_down" => {
                    if let Some(pending) = self.pending.as_mut() {
                        pending.interval += Duration::from_secs(5);
                        pending.next_poll = at + pending.interval;
                    }
                    return Err(Error::PendingAuthorization);
                }
                "access_denied" | "expired_token" => {
                    self.cancel_connect();
                    return Err(Error::Cancelled);
                }
                _ => {
                    self.cancel_connect();
                    return Err(Error::AuthorizationRequired);
                }
            }
        }
        let token: Token = decode(response)?;
        self.cancel_connect();
        if !valid_token(&token.access_token) {
            return Err(Error::InvalidResponse);
        }
        let info = self.profile(&token.access_token)?;
        self.save_token(token, None, info.clone())?;
        Ok(info)
    }
    fn cancel_connect(&mut self) {
        self.pending = None;
    }
    fn restore(&mut self) -> Result<Option<ConnectionInfo>, Error> {
        if self.session.is_none() {
            let Some(bytes) = self.vault.load().map_err(|_| Error::Unavailable)? else {
                return Ok(None);
            };
            let session: Session =
                serde_json::from_slice(&bytes).map_err(|_| Error::InvalidResponse)?;
            if session.client_id != self.client_id
                || session.connection.service != Service::YandexMusic
                || !session.connection.is_valid()
                || !session
                    .connection
                    .account_id
                    .bytes()
                    .all(|b| b.is_ascii_digit())
                || !valid_token(&session.access)
                || session.refresh.as_deref().is_some_and(|t| !valid_token(t))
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
        self.session = None;
        self.likes = None;
        Ok(())
    }
}

impl Catalog for Yandex {
    fn service(&self) -> Service {
        Service::YandexMusic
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
        let offset = if let Some(cursor) = cursor {
            cursor
                .parse::<usize>()
                .map_err(|_| Error::InvalidResponse)?
        } else {
            self.likes = Some(self.load_likes()?);
            0
        };
        let list = self.likes.as_ref().ok_or(Error::InvalidResponse)?;
        let count = list.ids.len();
        let end = offset.saturating_add(PAGE).min(count);
        let ids = list
            .ids
            .get(offset..end)
            .ok_or(Error::InvalidResponse)?
            .to_vec();
        let request_ids = list
            .request_ids
            .get(offset..end)
            .ok_or(Error::InvalidResponse)?
            .to_vec();
        let revision = list.revision;
        let tracks = self.tracks_for(&ids, &request_ids)?;
        if end == count {
            let last = self.likes.take().ok_or(Error::InvalidResponse)?;
            let fresh = self.load_likes()?;
            if fresh.revision != revision || fresh.ids != last.ids {
                return Err(Error::InvalidResponse);
            }
        }
        Ok(LikePage {
            tracks,
            next: (end < count).then(|| end.to_string()),
            total: Some(count),
        })
    }
    fn track(&mut self, source: &SourceId) -> Result<Track, Error> {
        let SourceId::Remote {
            service: Service::YandexMusic,
            track_id,
        } = source
        else {
            return Err(Error::TrackUnavailable);
        };
        let id = Id::String(track_id.clone()).into_id()?;
        self.tracks(&[id])?.pop().ok_or(Error::TrackUnavailable)
    }
    fn search(&mut self, query: &str, limit: NonZeroUsize) -> Result<Vec<Track>, Error> {
        if query.trim().is_empty() || query.len() > 512 {
            return Ok(vec![]);
        }
        let found: Search = self.get(
            "search",
            &[("text", query), ("type", "track"), ("page", "0")],
        )?;
        found.tracks.map_or_else(
            || Ok(vec![]),
            |group| {
                group
                    .results
                    .into_iter()
                    .filter(|track| track.available == Some(true))
                    .take(limit.get())
                    .map(|track| track.into_track().map(|(_, track)| track))
                    .collect()
            },
        )
    }
}

impl YandexTrack {
    fn into_track(self) -> Result<(String, Track), Error> {
        let id = self.id.into_id()?;
        let mut track = Track {
            source: SourceId::Remote {
                service: Service::YandexMusic,
                track_id: id.clone(),
            },
            metadata: Metadata {
                title: self.title,
                artists: self.artists.into_iter().map(|a| a.name).collect(),
                version: self.version.filter(|s| !s.trim().is_empty()),
                album: self
                    .albums
                    .first()
                    .and_then(|a| a.title.clone())
                    .filter(|s| !s.trim().is_empty()),
                duration_ms: self.duration_ms.filter(|ms| *ms > 0),
                ..Default::default()
            },
        };
        if !track.is_valid() {
            return Err(Error::InvalidResponse);
        }
        let track_cover = self.cover.into_iter().flat_map(YandexCover::into_uris);
        let album_covers = self.albums.into_iter().flat_map(|a| {
            [a.cover_uri, a.og_image]
                .into_iter()
                .flatten()
                .chain(a.cover.into_iter().flat_map(YandexCover::into_uris))
        });
        let covers = [self.cover_uri, self.og_image]
            .into_iter()
            .flatten()
            .chain(track_cover)
            .chain(album_covers);
        for cover in covers {
            if let Some(url) = normalize_cover_url(&cover) {
                track.metadata.cover_url = Some(url);
                break;
            }
        }
        Ok((id, track))
    }
}

fn is_bare_yandex_cover_path(rest: &str) -> bool {
    if rest.contains(['?', '#']) {
        return false;
    }
    let mut parts = rest.split('/');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some("get-music-content"), Some(group), Some(key), None)
            if !group.is_empty() && !key.is_empty() =>
        {
            !key.contains('.') && key != "orig" && !key.contains('x') && !key.starts_with('m')
        }
        _ => false,
    }
}

fn normalize_cover_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let without_scheme = if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        &trimmed[8..]
    } else if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        &trimmed[7..]
    } else if let Some(rest) = trimmed.strip_prefix("//") {
        rest
    } else {
        trimmed
    };
    let (host, rest) = without_scheme.split_once('/')?;
    if rest.is_empty() {
        return None;
    }
    let host = host.to_ascii_lowercase();
    if !player_library::valid_yandex_cover_host(&host) {
        return None;
    }
    let formatted_rest = if rest.contains("%%") {
        rest.replace("%%", "200x200")
    } else if rest.ends_with('/') {
        format!("{rest}200x200")
    } else if is_bare_yandex_cover_path(rest) {
        format!("{rest}/200x200")
    } else {
        rest.to_owned()
    };
    let candidate = format!("https://{host}/{formatted_rest}");
    player_library::valid_cover(&candidate).then_some(candidate)
}
pub fn parse_oauth_fragment(fragment: &str) -> Result<Option<(String, Option<u64>)>, Error> {
    let mut access_token = None;
    let mut expires_in = None;
    let mut error = None;
    for (key, value) in url::form_urlencoded::parse(fragment.as_bytes()) {
        match key.as_ref() {
            "access_token" => access_token = Some(value.into_owned()),
            "expires_in" => expires_in = value.parse::<u64>().ok(),
            "error" => error = Some(value.into_owned()),
            _ => {}
        }
    }
    if let Some(err) = error {
        return Err(if err == "access_denied" {
            Error::Cancelled
        } else {
            Error::AuthorizationRequired
        });
    }
    let Some(token) = access_token else {
        return Ok(None);
    };
    if !valid_token(&token) {
        return Err(Error::InvalidResponse);
    }
    Ok(Some((token, expires_in)))
}

pub fn parse_oauth_input(raw: &str) -> Result<(String, Option<u64>), Error> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 8192 {
        return Err(Error::AuthorizationRequired);
    }
    if let Ok(url) = Url::parse(trimmed) {
        let Some(fragment) = url.fragment() else {
            return Err(Error::AuthorizationRequired);
        };
        return parse_oauth_fragment(fragment)?.ok_or(Error::AuthorizationRequired);
    }
    if trimmed.starts_with('#') || trimmed.contains("access_token=") || trimmed.contains("error=") {
        let fragment = trimmed.strip_prefix('#').unwrap_or(trimmed);
        return parse_oauth_fragment(fragment)?.ok_or(Error::AuthorizationRequired);
    }
    if valid_token(trimmed) && !trimmed.contains(['=', '&', '#', ':']) {
        return Ok((trimmed.to_owned(), None));
    }
    Err(Error::AuthorizationRequired)
}

fn valid_token(value: &str) -> bool {
    (1..=4096).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic())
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
