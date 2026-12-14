use std::collections::HashMap;

use serde::Serialize;

use crate::{Entry, Metadata, Track};

/// A projection of the library, rebuilt from source identities. Persisting a
/// heuristic group ID would make correcting a false match destructive.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Recording {
    pub sources: Vec<Entry>,
}

impl Recording {
    pub fn own(&self) -> bool {
        self.sources.iter().any(|entry| entry.own)
    }
}

fn normalized(input: &str) -> String {
    input
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Keep title suffixes, punctuation, artist order and version labels. Removing
/// “live” or “remix” to increase recall is a particularly costly false match.
#[derive(Hash, Eq, PartialEq)]
struct Identity {
    title: String,
    artists: Vec<String>,
    version: Option<String>,
}

impl Identity {
    fn new(metadata: &Metadata) -> Option<Self> {
        if metadata.artists.is_empty()
            || metadata.title.trim().is_empty()
            || metadata.artists.iter().any(|name| name.trim().is_empty())
        {
            return None;
        }
        Some(Self {
            title: normalized(&metadata.title),
            artists: metadata
                .artists
                .iter()
                .map(|name| normalized(name))
                .collect(),
            version: metadata.version.as_deref().map(normalized),
        })
    }
}

/// Called after matching the descriptive fields. Without a common ISRC,
/// require independent services and two closely matching durations.
fn compatible(a: &Track, b: &Track) -> bool {
    let delta = a
        .metadata
        .duration_ms
        .zip(b.metadata.duration_ms)
        .map(|(x, y)| x.abs_diff(y));
    if let (Some(x), Some(y)) = (&a.metadata.isrc, &b.metadata.isrc) {
        return x.eq_ignore_ascii_case(y) && delta.is_none_or(|ms| ms <= 2_000);
    }
    a.source.service() != b.source.service()
        && delta.is_some_and(|ms| ms <= 1_000)
        && match (&a.metadata.album, &b.metadata.album) {
            (Some(x), Some(y)) => normalized(x) == normalized(y),
            _ => true,
        }
}

pub fn same_recording(a: &Track, b: &Track) -> bool {
    if a.source == b.source {
        return true;
    }
    Identity::new(&a.metadata)
        .zip(Identity::new(&b.metadata))
        .is_some_and(|(x, y)| x == y && compatible(a, b))
}

/// Input follows the stable order of a validated library. Hash buckets avoid
/// a full pairwise scan. A weak group can include at most the four providers.
/// Ambiguous buckets only collapse sets with matching, consistent ISRCs.
pub fn group_recordings(entries: Vec<Entry>) -> Vec<Recording> {
    let mut buckets: HashMap<Identity, Vec<usize>> = HashMap::new();
    let mut parent: Vec<usize> = (0..entries.len()).collect();
    for (index, entry) in entries.iter().enumerate() {
        if let Some(key) = Identity::new(&entry.track.metadata) {
            buckets.entry(key).or_default().push(index);
        }
    }
    for indices in buckets.values().filter(|v| v.len() > 1) {
        // A source without an ISRC must fit the entire cluster's tighter
        // duration window. It must not bridge two different cuts.
        let durations_fit = |group: &[usize], window| {
            let durations = group
                .iter()
                .filter_map(|&i| entries[i].track.metadata.duration_ms);
            durations
                .clone()
                .min()
                .zip(durations.max())
                .is_none_or(|(lo, hi)| hi - lo <= window)
        };
        let unanimous = indices.len() <= 4
            && durations_fit(indices, 1_000)
            && indices.iter().enumerate().all(|(i, &a)| {
                indices[..i]
                    .iter()
                    .all(|&b| compatible(&entries[a].track, &entries[b].track))
            });
        if unanimous {
            for &i in indices {
                parent[i] = indices[0];
            }
            continue;
        }
        let mut codes: HashMap<String, Vec<usize>> = HashMap::new();
        for &i in indices {
            if let Some(code) = &entries[i].track.metadata.isrc {
                codes.entry(code.to_ascii_uppercase()).or_default().push(i);
            }
        }
        for group in codes.values().filter(|v| v.len() > 1) {
            if durations_fit(group, 2_000) {
                for &i in group {
                    parent[i] = group[0];
                }
            }
        }
    }
    let mut groups = Vec::<Recording>::new();
    let mut positions = vec![0; entries.len()];
    for (i, entry) in entries.into_iter().enumerate() {
        if parent[i] == i {
            positions[i] = groups.len();
            groups.push(Recording {
                sources: vec![entry],
            });
        } else {
            groups[positions[parent[i]]].sources.push(entry);
        }
    }
    groups
}
