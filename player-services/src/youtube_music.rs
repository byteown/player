//! YouTube Music catalog adapter backed by `ytmapi-rs` (InnerTube + BrowserToken).

use std::{collections::HashSet, num::NonZeroUsize, time::Duration};

use futures_util::StreamExt;
use player_library::{ConnectionInfo, Metadata, Service, SourceId, Track};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::runtime::Runtime;
use ytmapi_rs::{
    YtMusic,
    auth::BrowserToken,
    builder::YtMusicBuilder,
    common::{PlaylistID, YoutubeID},
    error::ErrorKind,
    parse::{PlaylistItem, SearchResultSong},
    query::playlist::{GetPlaylistDetailsQuery, GetPlaylistTracksQuery},
};

use crate::{
    Accounts, Authorization, Catalog, CatalogCapabilities, CredentialStore, Error, LikePage,
};

const LIKED_MUSIC_BROWSE_ID: &str = "VLLM";
const SNAPSHOT_LIMIT: usize = 5000;

pub struct YouTubeMusic {
    vault: Box<dyn CredentialStore>,
    runtime: Runtime,
    session: Option<StoredSession>,
    client: Option<YtMusic<BrowserToken>>,
}

#[derive(Deserialize, Serialize)]
struct StoredSession {
    cookies: String,
    connection: ConnectionInfo,
}

impl YouTubeMusic {
    pub fn new(vault: Box<dyn CredentialStore>) -> Result<Self, Error> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| Error::Unavailable)?;
        Ok(Self {
            vault,
            runtime,
            session: None,
            client: None,
        })
    }

    pub fn connect_with_cookies(&mut self, raw_cookies: &str) -> Result<ConnectionInfo, Error> {
        let cookies = extract_cookie_header(raw_cookies)?;
        let (yt, display_name) = self.runtime.block_on(async {
            let yt = YtMusicBuilder::new_rustls_tls()
                .with_browser_token_cookie(cookies.clone())
                .build()
                .await
                .map_err(map_ytm_error)?;
            let details = yt
                .query(GetPlaylistDetailsQuery::new(PlaylistID::from_raw(
                    LIKED_MUSIC_BROWSE_ID,
                )))
                .await;
            let name = match details {
                Ok(playlist) => {
                    let author = playlist.author.trim().to_owned();
                    if author.is_empty() {
                        "YouTube Music".to_owned()
                    } else {
                        author
                    }
                }
                Err(error) => {
                    // Fallback check on personal playlists to distinguish unauthenticated
                    // cookies from localized/empty VLLM header layout differences.
                    let mapped = map_ytm_error(error);
                    if mapped == Error::AuthorizationRequired {
                        return Err(Error::AuthorizationRequired);
                    }
                    yt.get_library_playlists().await.map_err(map_ytm_error)?;
                    "YouTube Music".to_owned()
                }
            };
            Ok::<_, Error>((yt, name))
        })?;
        let connection = ConnectionInfo {
            service: Service::YouTube,
            account_id: account_fingerprint(&cookies),
            display_name,
            last_sync_at: None,
        };
        if !connection.is_valid() {
            return Err(Error::InvalidResponse);
        }
        self.save_session(StoredSession {
            cookies,
            connection: connection.clone(),
        })?;
        self.client = Some(yt);
        Ok(connection)
    }

    fn save_session(&mut self, session: StoredSession) -> Result<(), Error> {
        let mut bytes = serde_json::to_vec(&session).map_err(|_| Error::InvalidResponse)?;
        let stored = self.vault.store(&mut bytes);
        bytes.fill(0);
        stored.map_err(|_| Error::Unavailable)?;
        self.session = Some(session);
        Ok(())
    }

    fn ensure_client(&mut self) -> Result<&YtMusic<BrowserToken>, Error> {
        if self.client.is_none() {
            let cookies = self
                .session
                .as_ref()
                .map(|session| session.cookies.clone())
                .ok_or(Error::AuthorizationRequired)?;
            let built = self.runtime.block_on(async {
                YtMusicBuilder::new_rustls_tls()
                    .with_browser_token_cookie(cookies)
                    .build()
                    .await
                    .map_err(map_ytm_error)
            });
            match built {
                Ok(client) => self.client = Some(client),
                Err(Error::AuthorizationRequired) => {
                    let _ = self.disconnect();
                    return Err(Error::AuthorizationRequired);
                }
                Err(other) => return Err(other),
            }
        }
        self.client.as_ref().ok_or(Error::AuthorizationRequired)
    }
}

impl Accounts for YouTubeMusic {
    fn service(&self) -> Service {
        Service::YouTube
    }

    fn connection(&self) -> Result<Option<ConnectionInfo>, Error> {
        Ok(self.session.as_ref().map(|s| s.connection.clone()))
    }

    fn begin_connect(&mut self) -> Result<Authorization, Error> {
        Err(Error::Unsupported)
    }

    fn finish_connect(&mut self, _timeout: Duration) -> Result<ConnectionInfo, Error> {
        Err(Error::Unsupported)
    }

    fn cancel_connect(&mut self) {}

    fn restore(&mut self) -> Result<Option<ConnectionInfo>, Error> {
        if self.session.is_none() {
            let Some(mut bytes) = self.vault.load().map_err(|_| Error::Unavailable)? else {
                return Ok(None);
            };
            let parsed = serde_json::from_slice::<StoredSession>(&bytes);
            bytes.fill(0);
            let session = parsed.map_err(|_| Error::InvalidResponse)?;
            if !session.connection.is_valid()
                || session.connection.service != Service::YouTube
                || validate_cookie_header(&session.cookies).is_err()
            {
                return Err(Error::AuthorizationRequired);
            }
            self.session = Some(session);
        }
        Accounts::connection(self)
    }

    fn disconnect(&mut self) -> Result<(), Error> {
        self.vault.clear().map_err(|_| Error::Unavailable)?;
        self.session = None;
        self.client = None;
        Ok(())
    }
}

impl Catalog for YouTubeMusic {
    fn service(&self) -> Service {
        Service::YouTube
    }

    fn capabilities(&self) -> CatalogCapabilities {
        CatalogCapabilities {
            likes: true,
            metadata: false,
            search: true,
            recommendations: false,
        }
    }

    fn connection(&self) -> Result<ConnectionInfo, Error> {
        self.session
            .as_ref()
            .map(|session| session.connection.clone())
            .ok_or(Error::AuthorizationRequired)
    }

    fn likes_page(&mut self, cursor: Option<&str>) -> Result<LikePage, Error> {
        if cursor.is_some() {
            return Err(Error::InvalidResponse);
        }
        let _ = self.ensure_client()?;
        let client = self.client.as_ref().ok_or(Error::AuthorizationRequired)?;
        let fetched = self.runtime.block_on(async {
            let query = GetPlaylistTracksQuery::new(PlaylistID::from_raw(LIKED_MUSIC_BROWSE_ID));
            let mut stream = std::pin::pin!(client.stream(&query));
            let mut tracks = Vec::new();
            let mut seen = HashSet::new();
            while let Some(page) = stream.next().await {
                let items = page.map_err(map_ytm_error)?;
                for item in items {
                    if let Some(track) = playlist_item_to_track(item) {
                        let SourceId::Remote { ref track_id, .. } = track.source else {
                            continue;
                        };
                        if !seen.insert(track_id.clone()) {
                            continue;
                        }
                        if tracks.len() >= SNAPSHOT_LIMIT {
                            return Err(Error::LimitReached);
                        }
                        tracks.push(track);
                    }
                }
            }
            Ok::<_, Error>(tracks)
        });
        match fetched {
            Ok(tracks) => Ok(LikePage {
                tracks,
                next: None,
                total: None,
            }),
            Err(Error::AuthorizationRequired) => {
                let _ = self.disconnect();
                Err(Error::AuthorizationRequired)
            }
            Err(error) => Err(error),
        }
    }

    fn search(&mut self, query: &str, limit: NonZeroUsize) -> Result<Vec<Track>, Error> {
        if query.trim().is_empty() || query.len() > 512 {
            return Ok(vec![]);
        }
        let _ = self.ensure_client()?;
        let client = self.client.as_ref().ok_or(Error::AuthorizationRequired)?;
        let raw_query = query.to_owned();
        let results = self
            .runtime
            .block_on(async { client.search_songs(raw_query).await.map_err(map_ytm_error) });
        match results {
            Ok(songs) => Ok(songs
                .into_iter()
                .filter_map(search_song_to_track)
                .take(limit.get())
                .collect()),
            Err(Error::AuthorizationRequired) => {
                let _ = self.disconnect();
                Err(Error::AuthorizationRequired)
            }
            Err(error) => Err(error),
        }
    }
}

pub fn extract_cookie_header(raw: &str) -> Result<String, Error> {
    let trimmed = raw.trim();
    if !(16..=65_536).contains(&trimmed.len()) {
        return Err(Error::AuthorizationRequired);
    }
    if let Some(extracted) = extract_from_curl_or_fetch_or_headers(trimmed) {
        return validate_cookie_header(&extracted);
    }
    let candidate = strip_cookie_prefix(trimmed);
    validate_cookie_header(candidate)
}

fn strip_cookie_prefix(input: &str) -> &str {
    let trimmed = input.trim();
    if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("cookie:") {
        trimmed[7..].trim()
    } else {
        trimmed
    }
}

fn extract_from_curl_or_fetch_or_headers(input: &str) -> Option<String> {
    // 1. Copy as cURL (bash or cmd)
    if (input.starts_with("curl ")
        || input.contains(" -H ")
        || input.contains(" --header ")
        || input.contains(" -b "))
        && let Some(cookie) = extract_curl_cookie(input)
    {
        return Some(cookie);
    }
    // 2. Copy as fetch ("cookie": "...")
    if let Some(cookie) = extract_fetch_cookie(input) {
        return Some(cookie);
    }
    // 3. Multi-line raw HTTP request headers
    if input.contains('\n') {
        for line in input.lines() {
            let line = line.trim();
            if line.len() >= 7 && line[..7].eq_ignore_ascii_case("cookie:") {
                let value = line[7..].trim();
                if !value.is_empty() {
                    return Some(value.to_owned());
                }
            }
        }
    }
    None
}

fn extract_curl_cookie(input: &str) -> Option<String> {
    let normalized = if input.contains("^\"") {
        input.replace("^\"", "\"").replace("^^", "^")
    } else {
        input.to_owned()
    };
    let lower = normalized.to_ascii_lowercase();
    for marker in [
        "-H 'cookie:",
        "-H \"cookie:",
        "--header 'cookie:",
        "--header \"cookie:",
        "-H $'cookie:",
    ] {
        let lower_marker = marker.to_ascii_lowercase();
        if let Some(pos) = lower.find(&lower_marker) {
            let quote = if marker.contains('\'') { '\'' } else { '"' };
            let start = pos + lower_marker.len();
            if let Some(value) = read_quoted(&normalized[start..], quote) {
                return Some(value.trim().to_owned());
            }
        }
    }
    for flag in ["-b ", "--cookie "] {
        let mut offset = 0;
        while let Some(rel) = normalized[offset..].find(flag) {
            let after = offset + rel + flag.len();
            let rest = normalized[after..].trim_start();
            let quote = rest.chars().next();
            if matches!(quote, Some('\'' | '"')) {
                let q = quote.unwrap();
                if let Some(value) = read_quoted(&rest[1..], q) {
                    return Some(value.trim().to_owned());
                }
            }
            offset = after;
        }
    }
    None
}

fn extract_fetch_cookie(input: &str) -> Option<String> {
    let lower = input.to_ascii_lowercase();
    for key in ["\"cookie\"", "'cookie'"] {
        let mut offset = 0;
        while let Some(rel) = lower[offset..].find(key) {
            let after_key = offset + rel + key.len();
            let rest = input[after_key..].trim_start();
            if let Some(after_colon) = rest.strip_prefix(':') {
                let value_part = after_colon.trim_start();
                if let Some(quote) = value_part
                    .chars()
                    .next()
                    .filter(|c| matches!(c, '"' | '\''))
                    && let Some(value) = read_quoted(&value_part[1..], quote)
                {
                    return Some(value.trim().to_owned());
                }
            }
            offset = after_key;
        }
    }
    None
}

fn read_quoted(rest: &str, quote: char) -> Option<String> {
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(escaped) = chars.next() {
                out.push(escaped);
            }
            continue;
        }
        if ch == quote {
            return Some(out);
        }
        out.push(ch);
    }
    None
}

pub fn validate_cookie_header(raw: &str) -> Result<String, Error> {
    let trimmed = raw.trim();
    if !(16..=32_768).contains(&trimmed.len()) || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(Error::AuthorizationRequired);
    }
    let mut sapisid = None;
    let mut secure_3p_sapisid = None;
    let mut secure_1p_sapisid = None;
    let mut has_session_cookie = false;
    let mut pairs = Vec::new();
    for part in trimmed.split(';') {
        let pair = part.trim();
        if pair.is_empty() {
            continue;
        }
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() || value.is_empty() {
            continue;
        }
        match name {
            "SAPISID" => sapisid = Some(value.to_owned()),
            "__Secure-3PAPISID" => secure_3p_sapisid = Some(value.to_owned()),
            "__Secure-1PAPISID" => secure_1p_sapisid = Some(value.to_owned()),
            "SID" | "__Secure-3PSID" | "__Secure-1PSID" | "HSID" | "SSID" => {
                has_session_cookie = true
            }
            _ => {}
        }
        pairs.push(format!("{name}={value}"));
    }
    let Some(effective_sapisid) = sapisid.clone().or(secure_3p_sapisid).or(secure_1p_sapisid)
    else {
        return Err(Error::AuthorizationRequired);
    };
    if !has_session_cookie {
        return Err(Error::AuthorizationRequired);
    }
    // `ytmapi-rs` `BrowserToken::from_str` requires `SAPISID=...;` terminated by `;`.
    if sapisid.is_none() {
        pairs.insert(0, format!("SAPISID={effective_sapisid}"));
    }
    let mut normalized = pairs.join("; ");
    normalized.push(';');
    Ok(normalized)
}

fn account_fingerprint(cookie_header: &str) -> String {
    let seed = cookie_header
        .split(';')
        .find_map(|part| part.trim().strip_prefix("SAPISID="))
        .unwrap_or(cookie_header);
    let digest = Sha256::digest(seed.as_bytes());
    let mut id = String::from("ytm-");
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(id, "{byte:02x}");
    }
    id
}

fn valid_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn parse_duration_ms(display: &str) -> Option<u64> {
    let mut parts = display.trim().split(':').rev();
    let secs: u64 = parts.next()?.parse().ok()?;
    let mins: u64 = parts.next()?.parse().ok()?;
    let hours: u64 = match parts.next() {
        Some(h) => h.parse().ok()?,
        None => 0,
    };
    if parts.next().is_some() || secs >= 60 || (hours > 0 && mins >= 60) {
        return None;
    }
    hours
        .checked_mul(3600)?
        .checked_add(mins.checked_mul(60)?)?
        .checked_add(secs)?
        .checked_mul(1000)
}

fn best_thumbnail(thumbnails: Vec<ytmapi_rs::common::Thumbnail>) -> Option<String> {
    thumbnails
        .into_iter()
        .max_by_key(|thumb| thumb.width.saturating_mul(thumb.height))
        .map(|thumb| thumb.url)
        .filter(|url| url.starts_with("https://"))
}

fn build_track(
    video_id: String,
    title: String,
    artists: Vec<String>,
    album: Option<String>,
    duration: &str,
    thumbnails: Vec<ytmapi_rs::common::Thumbnail>,
) -> Option<Track> {
    if !valid_video_id(&video_id) {
        return None;
    }
    let artists = artists
        .into_iter()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .collect();
    let mut track = Track {
        source: SourceId::Remote {
            service: Service::YouTube,
            track_id: video_id,
        },
        metadata: Metadata {
            title,
            artists,
            album: album.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
            duration_ms: parse_duration_ms(duration).filter(|ms| *ms > 0),
            cover_url: best_thumbnail(thumbnails),
            ..Default::default()
        },
    };
    if !track.is_valid() {
        track.metadata.cover_url = None;
    }
    track.is_valid().then_some(track)
}

fn playlist_item_to_track(item: PlaylistItem) -> Option<Track> {
    match item {
        PlaylistItem::Song(song) => {
            if !song.is_available {
                return None;
            }
            let artists = song.artists.into_iter().map(|a| a.name).collect();
            build_track(
                song.video_id.get_raw().to_owned(),
                song.title,
                artists,
                Some(song.album.name),
                &song.duration,
                song.thumbnails,
            )
        }
        PlaylistItem::Video(video) => {
            if !video.is_available {
                return None;
            }
            build_track(
                video.video_id.get_raw().to_owned(),
                video.title,
                vec![video.channel_name],
                None,
                &video.duration,
                video.thumbnails,
            )
        }
        PlaylistItem::UploadSong(song) => {
            let artists = song.artists.into_iter().map(|a| a.name).collect();
            build_track(
                song.video_id.get_raw().to_owned(),
                song.title,
                artists,
                song.album.map(|a| a.name),
                &song.duration,
                song.thumbnails,
            )
        }
        PlaylistItem::Episode(_) => None,
    }
}

fn search_song_to_track(song: SearchResultSong) -> Option<Track> {
    let artists = if song.artist.trim().is_empty() {
        vec![]
    } else {
        vec![song.artist]
    };
    build_track(
        song.video_id.get_raw().to_owned(),
        song.title,
        artists,
        song.album.map(|a| a.name),
        &song.duration,
        song.thumbnails,
    )
}

fn map_ytm_error(error: ytmapi_rs::Error) -> Error {
    match error.into_kind() {
        ErrorKind::Header | ErrorKind::OAuthTokenExpired { .. } => Error::AuthorizationRequired,
        ErrorKind::OtherErrorCodeInResponse {
            code: 401 | 403, ..
        } => Error::AuthorizationRequired,
        ErrorKind::OtherErrorCodeInResponse { code: 429, .. } => {
            Error::RateLimited { retry_after: None }
        }
        ErrorKind::OtherErrorCodeInResponse { code: 404, .. } => Error::TrackUnavailable,
        ErrorKind::OtherErrorCodeInResponse {
            code: 500..=599, ..
        } => Error::Unavailable,
        ErrorKind::Web { .. } | ErrorKind::Io(_) => Error::Unavailable,
        _ => Error::InvalidResponse,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_normalizes_youtube_music_cookies() {
        let valid = "HSID=abc; SID=def; SAPISID=sapi123";
        let normalized = validate_cookie_header(valid).unwrap();
        assert_eq!(normalized, "HSID=abc; SID=def; SAPISID=sapi123;");

        let three_p = "__Secure-3PSID=sidval; __Secure-3PAPISID=3papi";
        let normalized_3p = validate_cookie_header(three_p).unwrap();
        assert!(normalized_3p.contains("SAPISID=3papi;"));
        assert!(normalized_3p.ends_with(';'));

        let one_p = "__Secure-1PSID=sid1p; __Secure-1PAPISID=1papi";
        let normalized_1p = validate_cookie_header(one_p).unwrap();
        assert!(normalized_1p.contains("SAPISID=1papi;"));

        let curl_bash = "curl 'https://music.youtube.com/youtubei/v1/browse' \\\n  -H 'accept: */*' \\\n  -H 'cookie: SID=curl_sid; __Secure-3PAPISID=curl_sapi' \\\n  --data-raw '{}'";
        let from_curl = extract_cookie_header(curl_bash).unwrap();
        assert!(from_curl.contains("SAPISID=curl_sapi;"));
        assert!(from_curl.contains("SID=curl_sid;"));

        let curl_b = "curl 'https://music.youtube.com' -b \"HSID=h1; __Secure-1PAPISID=p1\"";
        assert!(
            extract_cookie_header(curl_b)
                .unwrap()
                .contains("SAPISID=p1;")
        );

        let fetch_js = r#"fetch("https://music.youtube.com/youtubei/v1/browse", { "headers": { "cookie": "SSID=fetch_ssid; SAPISID=fetch_sapi" } });"#;
        let from_fetch = extract_cookie_header(fetch_js).unwrap();
        assert!(from_fetch.contains("SSID=fetch_ssid;"));
        assert!(from_fetch.contains("SAPISID=fetch_sapi;"));

        let headers = "Host: music.youtube.com\r\nUser-Agent: Mozilla/5.0\r\nCookie: __Secure-1PSID=hdr_sid; __Secure-3PAPISID=hdr_sapi\r\nAccept: */*";
        let from_headers = extract_cookie_header(headers).unwrap();
        assert!(from_headers.contains("SAPISID=hdr_sapi;"));

        let prefixed = "Cookie: SID=pref_sid; SAPISID=pref_sapi";
        assert!(
            extract_cookie_header(prefixed)
                .unwrap()
                .contains("SID=pref_sid;")
        );

        assert_eq!(
            validate_cookie_header("HSID=abc; SID=def"),
            Err(Error::AuthorizationRequired)
        );
        assert_eq!(
            validate_cookie_header("SAPISID=abc; OTHER=123"),
            Err(Error::AuthorizationRequired)
        );
        assert_eq!(
            validate_cookie_header("SID=abc; SAPISID=xyz\n"),
            validate_cookie_header("SID=abc; SAPISID=xyz")
        );
        assert_eq!(
            validate_cookie_header("SID=abc;\r\nSAPISID=xyz"),
            Err(Error::AuthorizationRequired)
        );
    }

    #[test]
    fn parses_durations_and_builds_valid_tracks() {
        assert_eq!(parse_duration_ms("3:45"), Some(225_000));
        assert_eq!(parse_duration_ms("1:02:03"), Some(3_723_000));
        assert_eq!(parse_duration_ms("0:00"), Some(0));
        assert_eq!(parse_duration_ms("bad"), None);

        let track = build_track(
            "dQw4w9WgXcQ".into(),
            "Song".into(),
            vec!["Artist".into()],
            Some("Album".into()),
            "3:33",
            vec![ytmapi_rs::common::Thumbnail {
                width: 120,
                height: 120,
                url: "https://lh3.googleusercontent.com/cover".into(),
            }],
        )
        .unwrap();
        assert_eq!(
            track.source,
            SourceId::Remote {
                service: Service::YouTube,
                track_id: "dQw4w9WgXcQ".into()
            }
        );
        assert_eq!(track.metadata.duration_ms, Some(213_000));
        assert_eq!(
            track.metadata.cover_url.as_deref(),
            Some("https://lh3.googleusercontent.com/cover")
        );
        assert!(
            build_track("bad-id".into(), "Song".into(), vec![], None, "1:00", vec![]).is_none()
        );
    }
}
