use std::collections::HashSet;

use crate::{Entry, Recording, SourceId, Track, group_recordings, sync::Snapshot, v1};

fn identity(track: &v1::Track) -> SourceId {
    SourceId::Remote {
        service: track.service,
        track_id: track.track_id.clone(),
    }
}

impl Snapshot {
    /// Keep rich metadata and insertion order while applying the current
    /// projected flags. Queued local changes can add or remove a Player like
    /// before the next server snapshot arrives.
    pub fn recordings(&self) -> Vec<Recording> {
        let own: HashSet<_> = self.library.tracks.iter().map(identity).collect();
        let imported: HashSet<_> = self.imported.iter().map(identity).collect();
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        for track in &self.details {
            let mine = own.contains(&track.source);
            let external = imported.contains(&track.source);
            if (mine || external) && track.is_valid() && seen.insert(track.source.clone()) {
                entries.push(Entry {
                    track: track.clone(),
                    own: mine,
                    imported: external,
                });
            }
        }
        // Old snapshots and pending new rows have no expanded metadata.
        for row in self.library.tracks.iter().chain(&self.imported) {
            let key = identity(row);
            if seen.contains(&key) {
                continue;
            }
            let track = Track::from(row.clone());
            if !track.is_valid() {
                continue;
            }
            entries.push(Entry {
                track,
                own: own.contains(&key),
                imported: imported.contains(&key),
            });
            seen.insert(key);
        }
        group_recordings(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Service;

    #[test]
    fn projection_keeps_import_after_local_unlike_and_drops_orphan_details() {
        let a = v1::Track {
            service: Service::Spotify,
            track_id: "one".into(),
            title: "Song".into(),
            artist: "Artist".into(),
        };
        let b = v1::Track {
            service: Service::YouTube,
            track_id: "two".into(),
            ..a.clone()
        };
        let mut snapshot = Snapshot {
            library: v1::Snapshot {
                revision: 3,
                tracks: vec![a.clone()],
            },
            settings: Default::default(),
            imported: vec![a.clone(), b.clone()],
            details: vec![a.into(), b.into()],
        };
        for track in &mut snapshot.details {
            track.metadata.duration_ms = Some(100_000);
        }
        let rows = snapshot.recordings();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].own());
        assert_eq!(rows[0].sources.len(), 2);
        snapshot.library.tracks.clear();
        let rows = snapshot.recordings();
        assert!(!rows[0].own());
        assert!(rows[0].sources.iter().all(|s| s.imported));
        snapshot.imported.pop();
        assert_eq!(snapshot.recordings()[0].sources.len(), 1);
        snapshot.imported.clear();
        assert!(snapshot.recordings().is_empty());
    }
    #[test]
    fn reads_old_snapshots_and_merges_same_source_exactly_once() {
        let row = serde_json::json!({"service":"youtube","track_id":"video","title":"Title","artist":"Artist"});
        let snapshot: Snapshot = serde_json::from_value(
            serde_json::json!({"revision":1,"tracks":[row],"imported":[row]}),
        )
        .unwrap();
        let rows = snapshot.recordings();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].sources.len(), 1);
        assert!(rows[0].sources[0].own && rows[0].sources[0].imported);
    }
}
