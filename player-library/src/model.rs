use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::{Service, v1};

/// A local identifier is the SHA-256 digest of the audio file. Only the device
/// that picked the file may resolve that digest to a path.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceId {
    Remote { service: Service, track_id: String },
    Local { fingerprint: String },
}

impl SourceId {
    pub fn service(&self) -> Option<Service> {
        match self {
            Self::Remote { service, .. } => Some(*service),
            Self::Local { .. } => None,
        }
    }

    pub fn is_valid(&self) -> bool {
        match self {
            Self::Remote { track_id, .. } => v1::valid_track_id(track_id),
            Self::Local { fingerprint } => {
                fingerprint.len() == 64
                    && fingerprint
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            }
        }
    }

    pub fn storage_key(&self) -> (&'static str, &str) {
        match self {
            Self::Remote { service, track_id } => (service.as_str(), track_id),
            Self::Local { fingerprint } => ("local", fingerprint),
        }
    }

    pub fn from_storage(service: &str, id: String) -> Option<Self> {
        let key = match service {
            "local" => Self::Local { fingerprint: id },
            name => Self::Remote {
                service: Service::parse(name)?,
                track_id: id,
            },
        };
        key.is_valid().then_some(key)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Metadata {
    pub title: String,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub version: Option<String>,
    pub duration_ms: Option<u64>,
    pub isrc: Option<String>,
    pub cover_url: Option<String>,
    pub genres: Vec<String>,
}

impl Metadata {
    pub fn is_valid(&self) -> bool {
        let text = |s: &str| !s.trim().is_empty() && s.len() <= 1024;
        text(&self.title)
            && self.artists.len() <= 64
            && self.artists.iter().all(|s| text(s))
            && self.artists.join(", ").len() <= 1024
            && self.album.as_deref().is_none_or(text)
            && self.version.as_deref().is_none_or(text)
            && self
                .duration_ms
                .is_none_or(|ms| (1..=604_800_000).contains(&ms))
            && self.isrc.as_deref().is_none_or(valid_isrc)
            && self.cover_url.as_deref().is_none_or(valid_cover)
            && self.genres.len() <= 32
            && self.genres.iter().all(|g| text(g) && g.len() <= 128)
    }
}

fn valid_isrc(s: &str) -> bool {
    s.len() == 12
        && s.bytes().enumerate().all(|(i, b)| match i {
            0..=1 => b.is_ascii_alphabetic(),
            2..=4 => b.is_ascii_alphanumeric(),
            _ => b.is_ascii_digit(),
        })
}

fn valid_dns_label_host(host: &str) -> bool {
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains("..")
}

pub fn valid_yandex_cover_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    if !valid_dns_label_host(&lower) {
        return false;
    }
    matches!(
        lower.as_str(),
        "avatars.yandex.net"
            | "avatars.mds.yandex.net"
            | "avatars.yandex.ru"
            | "avatars.mds.yandex.ru"
            | "avatars-fast.yandex.net"
            | "avatars.dzeninfra.ru"
    ) || lower.ends_with(".mds.yandex.net")
        || lower.ends_with(".mds.yandex.ru")
        || lower.ends_with(".avatars.yandex.net")
        || lower.ends_with(".avatars.yandex.ru")
        || (lower.starts_with("avatars")
            && (lower.ends_with(".yandex.net")
                || lower.ends_with(".yandex.ru")
                || lower.ends_with(".dzeninfra.ru")))
}

pub fn valid_cover_host(host: &str) -> bool {
    matches!(
        host.to_ascii_lowercase().as_str(),
        "i.scdn.co"
            | "image-cdn-ak.spotifycdn.com"
            | "image-cdn-fa.spotifycdn.com"
            | "i.ytimg.com"
            | "i1.ytimg.com"
            | "lh3.googleusercontent.com"
            | "lh3.ggpht.com"
    ) || valid_yandex_cover_host(host)
}

/// Cover links may eventually be fetched by a client on a different network.
/// Keep private URLs, credentials and provider access tokens out of snapshots.
pub fn valid_cover(value: &str) -> bool {
    if value.len() > 2048 {
        return false;
    }
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.host_str().is_some_and(valid_cover_host)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub source: SourceId,
    pub metadata: Metadata,
}

impl Track {
    pub fn is_valid(&self) -> bool {
        self.source.is_valid() && self.metadata.is_valid()
    }
}

impl From<v1::Track> for Track {
    fn from(row: v1::Track) -> Self {
        let artists = if row.artist.trim().is_empty() {
            Vec::new()
        } else {
            vec![row.artist]
        };
        Self {
            source: SourceId::Remote {
                service: row.service,
                track_id: row.track_id,
            },
            metadata: Metadata {
                title: row.title,
                artists,
                ..Metadata::default()
            },
        }
    }
}

/// A source may be liked by both Player and its connected provider. The
/// provider identity is fixed by the source and the library's connection.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub track: Track,
    pub own: bool,
    pub imported: bool,
}

impl Entry {
    pub fn is_valid(&self) -> bool {
        (self.own || self.imported)
            && (!self.imported || self.track.source.service().is_some())
            && self.track.is_valid()
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionInfo {
    pub service: Service,
    pub account_id: String,
    pub display_name: String,
    pub last_sync_at: Option<i64>,
}

impl ConnectionInfo {
    pub fn is_valid(&self) -> bool {
        !self.account_id.trim().is_empty()
            && self.account_id.len() <= 256
            && !self.account_id.contains(char::is_control)
            && !self.display_name.trim().is_empty()
            && self.display_name.len() <= 256
            && !self.display_name.contains(char::is_control)
            && self.last_sync_at.is_none_or(|t| t > 0)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Discovery {
    #[default]
    Familiar,
    Explore,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    #[default]
    Newest,
    Oldest,
    Title,
    Artist,
    Album,
    Duration,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub preferred_service: Option<Service>,
    pub discovery: Discovery,
    pub sort: Sort,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Library {
    pub revision: i64,
    pub entries: Vec<Entry>,
    pub connections: Vec<ConnectionInfo>,
    pub settings: Settings,
}

impl Library {
    pub fn is_valid(&self) -> bool {
        let mut services = HashSet::new();
        let mut sources = HashSet::new();
        self.revision >= 0
            && self
                .connections
                .iter()
                .all(|c| c.is_valid() && services.insert(c.service))
            && self.entries.iter().all(|entry| {
                entry.is_valid()
                    && sources.insert(&entry.track.source)
                    && (!entry.imported
                        || entry
                            .track
                            .source
                            .service()
                            .is_some_and(|s| services.contains(&s)))
            })
    }
}
