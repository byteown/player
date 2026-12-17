#[cfg(feature = "spotify-playback")]
mod playback;
#[cfg(feature = "spotify-playback")]
mod spclient_catalog;
#[cfg(test)]
mod tests;

#[cfg(feature = "spotify-playback")]
use crate::browser::now;
use crate::{
    Catalog, CatalogCapabilities, CredentialStore, Error, LikePage,
    browser::{Api, BrowserClient},
};
use player_library::{ConnectionInfo, Metadata, Service, SourceId, Track};
use serde::Deserialize;
use std::num::NonZeroUsize;
use url::Url;
const PAGE_LIMIT: usize = 50;
#[cfg(not(feature = "spotify-playback"))]
const SCOPES: &str = "user-library-read user-read-private";
#[cfg(feature = "spotify-playback")]
const SCOPES: &str = "user-library-read user-read-private streaming";

pub struct SpotifyApi;
pub type Spotify = BrowserClient<SpotifyApi>;
impl Api for SpotifyApi {
    const BASE: &'static str = "https://api.spotify.com/v1";
    const TOKEN: &'static str = "https://accounts.spotify.com/api/token";
    const AUTHORIZE: &'static str = "https://accounts.spotify.com/authorize";
    const SERVICE: Service = Service::Spotify;
    const SCOPE: &'static str = SCOPES;
    fn profile(client: &Spotify, access: &str) -> Result<ConnectionInfo, Error> {
        match client.get_with_access::<Profile>("me", &[], access) {
            Ok(profile) => {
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
            Err(Error::RateLimited { .. }) if client.client_id == DEFAULT_CLIENT_ID => {
                fallback_profile(&client.client_id, access)
            }
            Err(error) => Err(error),
        }
    }
}

fn fallback_profile(client_id: &str, access: &str) -> Result<ConnectionInfo, Error> {
    #[cfg(feature = "spotify-playback")]
    match playback::resolve_username(client_id, access) {
        Ok(username) if !username.trim().is_empty() => {
            let info = ConnectionInfo {
                service: Service::Spotify,
                account_id: username.clone(),
                display_name: username,
                last_sync_at: None,
            };
            if info.is_valid() {
                return Ok(info);
            }
        }
        Err(Error::AuthorizationRequired) => return Err(Error::AuthorizationRequired),
        _ => {}
    }
    #[cfg(not(feature = "spotify-playback"))]
    let _ = client_id;

    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(access.as_bytes());
    let mut account_id = String::from("spotify-");
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(account_id, "{byte:02x}");
    }
    Ok(ConnectionInfo {
        service: Service::Spotify,
        account_id,
        display_name: "Spotify".to_owned(),
        last_sync_at: None,
    })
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
    track: Option<SpotifyTrack>,
}

#[derive(Deserialize)]
struct SpotifyTrack {
    id: Option<String>,
    #[serde(default)]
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

pub const DEFAULT_CLIENT_ID: &str = "65b708073fc0480ea92a077233ca87bd";
pub const DEFAULT_REDIRECT_PORT: u16 = 8898;
pub const DEFAULT_REDIRECT_PATH: &str = "/login";

#[cfg(feature = "spotify-playback")]
pub fn init_tls() {
    playback::ensure_crypto_provider();
}

impl Spotify {
    pub fn new(client_id: &str, vault: Box<dyn CredentialStore>) -> Result<Self, Error> {
        if client_id.len() != 32 || !client_id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::InvalidResponse);
        }
        Self::build(client_id, None, vault)
    }

    pub fn new_default(vault: Box<dyn CredentialStore>) -> Result<Self, Error> {
        Self::build_with_redirect(
            DEFAULT_CLIENT_ID,
            None,
            Some((DEFAULT_REDIRECT_PORT, DEFAULT_REDIRECT_PATH)),
            vault,
        )
    }

    #[cfg(feature = "spotify-playback")]
    fn likes_spclient(&mut self) -> Result<LikePage, Error> {
        let access = self.access_token()?;
        let result = match spclient_catalog::fetch_all_likes(&self.client_id, &access) {
            Err(Error::AuthorizationRequired) => {
                self.refresh()?;
                let access = self.access_token()?;
                spclient_catalog::fetch_all_likes(&self.client_id, &access)
            }
            other => other,
        };
        if let Err(err) = &result {
            eprintln!("spotify spclient likes import failed: {err:?}");
        }
        result
    }

    #[cfg(feature = "spotify-playback")]
    fn track_spclient(&mut self, track_id: &str) -> Result<Track, Error> {
        let access = self.access_token()?;
        match spclient_catalog::fetch_track(&self.client_id, &access, track_id) {
            Err(Error::AuthorizationRequired) => {
                self.refresh()?;
                let access = self.access_token()?;
                spclient_catalog::fetch_track(&self.client_id, &access, track_id)
            }
            other => other,
        }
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

    #[cfg(feature = "spotify-playback")]
    fn likes_fallback_cursor(&self, error: Error) -> Option<&'static str> {
        (self.client_id == DEFAULT_CLIENT_ID
            && matches!(
                error,
                Error::Unavailable
                    | Error::InvalidResponse
                    | Error::TrackUnavailable
                    | Error::AuthorizationRequired
                    | Error::RateLimited { .. }
            ))
        .then_some("web:start")
    }

    fn likes_page(&mut self, cursor: Option<&str>) -> Result<LikePage, Error> {
        #[cfg(feature = "spotify-playback")]
        {
            if cursor.is_none() && self.client_id == DEFAULT_CLIENT_ID {
                return self.likes_spclient();
            }
        }
        let mut current = cursor.map(str::to_owned);
        for step in 0..16 {
            let (offset, previous_total) = match current.as_deref() {
                #[cfg(feature = "spotify-playback")]
                Some("web:start") => (0, None),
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
            let page: Result<SavedPage, Error> = self.get(
                "me/tracks",
                &[
                    ("offset", &offset.to_string()),
                    ("limit", &PAGE_LIMIT.to_string()),
                ],
            );
            match page {
                Ok(page) => {
                    let likes = page.into_likes(offset, previous_total)?;
                    if !likes.tracks.is_empty() || likes.next.is_none() {
                        return Ok(likes);
                    }
                    if step == 15 {
                        return Err(Error::InvalidResponse);
                    }
                    current = likes.next;
                }
                #[cfg(feature = "spotify-playback")]
                Err(Error::RateLimited { .. }) if cursor.is_none() => {
                    return self.likes_spclient();
                }
                Err(error) => {
                    eprintln!("spotify Web API likes import failed: {error:?}");
                    return Err(error);
                }
            }
        }
        Err(Error::InvalidResponse)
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
        #[cfg(feature = "spotify-playback")]
        if self.client_id == DEFAULT_CLIENT_ID {
            return self.track_spclient(track_id);
        }
        let track: Result<SpotifyTrack, Error> = self.get(&format!("tracks/{track_id}"), &[]);
        match track {
            Ok(track) => track.into_track()?.ok_or(Error::TrackUnavailable),
            #[cfg(feature = "spotify-playback")]
            Err(Error::RateLimited { .. }) => self.track_spclient(track_id),
            Err(error) => Err(error),
        }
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
            .map(|item| item.track.map_or(Ok(None), SpotifyTrack::into_track))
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
        normalize_metadata(&mut result)?;
        let mut images = self.album.images;
        images.sort_by_key(|image| image.width.unwrap_or(u32::MAX).abs_diff(160));
        for image in images {
            result.metadata.cover_url = Some(image.url);
            if result.is_valid() {
                break;
            }
            result.metadata.cover_url = None;
        }
        Ok(Some(result))
    }
}

fn normalize_metadata(track: &mut Track) -> Result<(), Error> {
    let meta = &mut track.metadata;
    meta.artists.retain(|name| !name.trim().is_empty());
    meta.album = meta.album.take().filter(|name| !name.trim().is_empty());
    meta.duration_ms = meta.duration_ms.filter(|&ms| ms > 0);
    if !track.is_valid() {
        // A missing or malformed optional ISRC must not invalidate an entire library.
        track.metadata.isrc = None;
    }
    track.is_valid().then_some(()).ok_or(Error::InvalidResponse)
}

fn valid_id(id: &str) -> bool {
    id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}
