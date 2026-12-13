use serde::{Deserialize, Serialize};

pub const MAX_CHANGES: usize = 200;

#[derive(Clone, Copy, Deserialize, Serialize)]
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

    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "spotify" => Some(Self::Spotify),
            "yandex_music" => Some(Self::YandexMusic),
            "youtube" => Some(Self::YouTube),
            _ => None,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub service: Service,
    pub track_id: String,
    pub title: String,
    pub artist: String,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Like { track: Track },
    Unlike { service: Service, track_id: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    pub base_revision: i64,
    pub changes: Vec<Change>,
}

#[derive(Serialize)]
pub struct Snapshot {
    pub revision: i64,
    pub tracks: Vec<Track>,
}

impl Update {
    pub fn is_valid(&self) -> bool {
        self.base_revision >= 0
            && (1..=MAX_CHANGES).contains(&self.changes.len())
            && self.changes.iter().all(|change| match change {
                Change::Like { track } => {
                    valid_track_id(&track.track_id)
                        && !track.title.trim().is_empty()
                        && track.title.len() <= 1024
                        && track.artist.len() <= 1024
                }
                Change::Unlike { track_id, .. } => valid_track_id(track_id),
            })
    }
}

fn valid_track_id(track_id: &str) -> bool {
    (1..=128).contains(&track_id.len())
        && track_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b':'))
}
