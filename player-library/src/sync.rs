use serde::{Deserialize, Serialize};

use crate::{ConnectionInfo, Settings, Track, v1};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderImport {
    pub base_revision: i64,
    pub connection: ConnectionInfo,
    pub tracks: Vec<Track>,
}

impl ProviderImport {
    pub fn is_valid(&self) -> bool {
        let mut sources = std::collections::HashSet::new();
        self.base_revision >= 0
            && self.connection.is_valid()
            && self.tracks.len() <= 100_000
            && self.tracks.iter().all(|track| {
                track.source.service() == Some(self.connection.service)
                    && track.is_valid()
                    && sources.insert(&track.source)
            })
    }
}

/// Editable library view. The expanded recording view shares its revision,
/// while this projection also serves clients that still render v1 rows.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Snapshot {
    #[serde(flatten)]
    pub library: v1::Snapshot,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub imported: Vec<v1::Track>,
    /// Recorded in the same transaction, ordered by first insertion.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<Track>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Change {
    Likes(v1::Change),
    Sort(SortChange),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SortChange {
    pub sort: crate::Sort,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    pub base_revision: i64,
    pub changes: Vec<Change>,
}

impl Update {
    pub fn is_valid(&self) -> bool {
        self.base_revision >= 0
            && (1..=v1::MAX_CHANGES).contains(&self.changes.len())
            && self.changes.iter().all(|change| match change {
                Change::Likes(change) => change.is_valid(),
                Change::Sort(_) => true,
            })
    }
}

impl From<v1::Update> for Update {
    fn from(update: v1::Update) -> Self {
        Self {
            base_revision: update.base_revision,
            changes: update.changes.into_iter().map(Change::Likes).collect(),
        }
    }
}
