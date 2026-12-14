use serde::{Deserialize, Serialize};

pub const MAX_CHANGES: usize = 200;

#[derive(Clone, Copy, Debug, Hash, Ord, PartialOrd, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Service {
    Spotify,
    YandexMusic,
    #[serde(rename = "youtube")]
    YouTube,
}

impl Service {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Spotify => "spotify",
            Self::YandexMusic => "yandex_music",
            Self::YouTube => "youtube",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "spotify" => Some(Self::Spotify),
            "yandex_music" => Some(Self::YandexMusic),
            "youtube" => Some(Self::YouTube),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub service: Service,
    pub track_id: String,
    pub title: String,
    pub artist: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Like { track: Track },
    Unlike { service: Service, track_id: String },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    pub base_revision: i64,
    pub changes: Vec<Change>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Snapshot {
    pub revision: i64,
    pub tracks: Vec<Track>,
}

impl Update {
    pub fn is_valid(&self) -> bool {
        self.base_revision >= 0
            && (1..=MAX_CHANGES).contains(&self.changes.len())
            && self.changes.iter().all(Change::is_valid)
    }
}

impl Change {
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Like { track } => track.is_valid(),
            Self::Unlike { track_id, .. } => valid_track_id(track_id),
        }
    }
}

impl Track {
    pub fn is_valid(&self) -> bool {
        valid_track_id(&self.track_id)
            && !self.title.trim().is_empty()
            && self.title.len() <= 1024
            && self.artist.len() <= 1024
    }
}

// API v1 historically accepted opaque IDs. A playback adapter must also
// verify the provider's more specific syntax before constructing a URL.
pub(crate) fn valid_track_id(track_id: &str) -> bool {
    (1..=128).contains(&track_id.len())
        && track_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b':'))
}
