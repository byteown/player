//! Device-only queue data. The WebView receives opaque file IDs and titles.
//! Only the native file chooser may register a new path.
use crate::client::ClientError;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
trait Storage<T> {
    fn stored(self) -> Result<T, ClientError>;
}
impl<T> Storage<T> for rusqlite::Result<T> {
    fn stored(self) -> Result<T, ClientError> {
        self.map_err(|_| ClientError::AccountStorage)
    }
}

pub struct QueueStore(pub PathBuf);

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub service: String,
    pub track_id: String,
    pub title: String,
}
impl Source {
    fn valid(&self) -> bool {
        if self.title.trim().is_empty() || self.title.len() > 1024 {
            return false;
        }
        if self.service == "local" {
            return self.track_id.len() == 32
                && self.track_id.bytes().all(|b| b.is_ascii_hexdigit());
        }
        player_library::Service::parse(&self.service).is_some_and(|service| {
            player_library::SourceId::Remote {
                service,
                track_id: self.track_id.clone(),
            }
            .is_valid()
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedQueue {
    items: Vec<Vec<Source>>,
    order: Vec<usize>,
    current: Option<usize>,
    shuffle: bool,
    repeat: String,
    position: f64,
    volume: f32,
}
impl SavedQueue {
    // Older queues may have a retired source alongside one that still plays.
    // Reindex occurrences without changing shuffle order or the active track.
    fn supported(mut self) -> Self {
        let mut next = 0;
        let mut indices = Vec::with_capacity(self.items.len());
        self.items.retain_mut(|sources| {
            sources.retain(|source| source.service != "youtube");
            let keep = !sources.is_empty();
            indices.push(keep.then_some(next));
            next += usize::from(keep);
            keep
        });
        self.order = self.order.into_iter().filter_map(|i| indices[i]).collect();
        self.current = self.current.and_then(|i| indices[i]);
        if self.current.is_none() {
            self.position = 0.0;
        }
        self
    }

    fn valid(&self) -> bool {
        let n = self.items.len();
        n <= 50_000
            && self.order.len() == n
            && self.order.iter().all(|i| *i < n)
            && self
                .order
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                == n
            && self.current.is_none_or(|i| i < n)
            && matches!(self.repeat.as_str(), "off" | "all" | "one")
            && (0.0..=604800.0).contains(&self.position)
            && (0.0..=1.0).contains(&self.volume)
            && self
                .items
                .iter()
                .all(|item| !item.is_empty() && item.iter().all(Source::valid))
    }
}

impl QueueStore {
    fn open(&self) -> rusqlite::Result<Connection> {
        let db = Connection::open(&self.0)?;
        db.busy_timeout(Duration::from_secs(2))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS queue_files(
                scope TEXT NOT NULL, id TEXT NOT NULL, path TEXT NOT NULL,
                PRIMARY KEY(scope,id), UNIQUE(scope,path)
            );
            CREATE TABLE IF NOT EXISTS queues(
                scope TEXT PRIMARY KEY, data TEXT NOT NULL CHECK(json_valid(data))
            );",
        )?;
        Ok(db)
    }
    pub fn register(&self, scope: &str, paths: &[PathBuf]) -> Result<Vec<Source>, ClientError> {
        let mut db = self.open().stored()?;
        let tx = db.transaction().stored()?;
        let mut result = Vec::new();
        for path in paths {
            let title = path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or(ClientError::InvalidTrack)?;
            let name = path.to_str().ok_or(ClientError::InvalidTrack)?;
            if !path.is_absolute() || !path.is_file() || !audio_extension(path) {
                return Err(ClientError::InvalidTrack);
            }
            let track_id=tx.query_row(
                "INSERT INTO queue_files(scope,id,path) VALUES(?1,lower(hex(randomblob(16))),?2)
                 ON CONFLICT(scope,path) DO UPDATE SET path=excluded.path RETURNING id",
                 params![scope,name], |row|row.get(0)
            ).stored()?;
            result.push(Source {
                service: "local".into(),
                track_id,
                title: title.into(),
            });
        }
        tx.commit().stored()?;
        Ok(result)
    }
    pub fn resolve(&self, scope: &str, id: &str) -> Result<PathBuf, ClientError> {
        let path: Option<String> = self
            .open()
            .stored()?
            .query_row(
                "SELECT path FROM queue_files WHERE scope=?1 AND id=?2",
                params![scope, id],
                |row| row.get(0),
            )
            .optional()
            .stored()?;
        let path = PathBuf::from(path.ok_or(ClientError::InvalidTrack)?);
        if !path.is_absolute() || !audio_extension(&path) || !path.is_file() {
            return Err(ClientError::InvalidTrack);
        }
        Ok(path)
    }
    pub fn load(&self, scope: &str) -> Result<Option<SavedQueue>, ClientError> {
        let data: Option<String> = self
            .open()
            .stored()?
            .query_row("SELECT data FROM queues WHERE scope=?1", [scope], |row| {
                row.get(0)
            })
            .optional()
            .stored()?;
        data.map(|s| {
            serde_json::from_str::<SavedQueue>(&s)
                .ok()
                .filter(SavedQueue::valid)
                .map(SavedQueue::supported)
                .ok_or(ClientError::AccountStorage)
        })
        .transpose()
    }
    pub fn save(&self, scope: &str, queue: SavedQueue) -> Result<(), ClientError> {
        if !queue.valid() {
            return Err(ClientError::InvalidTrack);
        }
        let data =
            serde_json::to_string(&queue.supported()).map_err(|_| ClientError::InvalidTrack)?;
        if data.len() > 32 * 1024 * 1024 {
            return Err(ClientError::InvalidTrack);
        }
        self.open()
            .stored()?
            .execute(
                "INSERT INTO queues(scope,data) VALUES(?1,?2)
             ON CONFLICT(scope) DO UPDATE SET data=excluded.data",
                params![scope, data],
            )
            .stored()?;
        Ok(())
    }
}
fn audio_extension(path: &Path) -> bool {
    path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "flac" | "mp3" | "wav" | "ogg" | "m4a" | "aac" | "aiff"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retired_queue_items_preserve_supported_sources_and_shuffled_cursor() {
        let old = Source {
            service: "youtube".into(),
            track_id: "old".into(),
            title: "Old".into(),
        };
        let song = Source {
            service: "spotify".into(),
            track_id: "song".into(),
            title: "Song".into(),
        };
        for current in [0, 1] {
            let saved = SavedQueue {
                items: vec![
                    vec![old.clone()],
                    vec![old.clone(), song.clone()],
                    vec![song.clone()],
                ],
                order: vec![2, 0, 1],
                current: Some(current),
                shuffle: true,
                repeat: "all".into(),
                position: 23.0,
                volume: 0.6,
            }
            .supported();
            assert!(saved.valid());
            assert_eq!(saved.items[0].len(), 1);
            assert_eq!(saved.items[0][0].service, "spotify");
            assert_eq!(saved.order, [1, 0]);
            assert_eq!(saved.current, (current == 1).then_some(0));
            assert_eq!(saved.position, if current == 1 { 23.0 } else { 0.0 });
        }
    }

    #[test]
    fn files_and_order_survive_only_in_the_authorized_scope() {
        let dir = std::env::temp_dir().join(format!(
            "player-queue-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("Песня.wav");
        std::fs::write(&file, b"fixture").unwrap();
        let path = dir.join("test.sqlite3");
        let store = QueueStore(path.clone());
        let source = store
            .register("guest", std::slice::from_ref(&file))
            .unwrap()
            .remove(0);
        let id = source.track_id.clone();
        assert_eq!(source.title, "Песня.wav");
        assert_eq!(
            store
                .register("guest", std::slice::from_ref(&file))
                .unwrap()[0]
                .track_id,
            id
        );
        assert!(store.resolve("listener", &id).is_err());
        assert!(store.resolve("guest", file.to_str().unwrap()).is_err());
        let mut queue = SavedQueue {
            items: vec![vec![source.clone()], vec![source]],
            order: vec![1, 0],
            current: Some(1),
            shuffle: true,
            repeat: "all".into(),
            position: 23.0,
            volume: 0.6,
        };
        assert!(queue.valid());
        queue.order[0] = 0;
        assert!(!queue.valid());
        queue.order[0] = 1;
        store.save("guest", queue).unwrap();
        drop(store);
        let store = QueueStore(path.clone());
        assert!(store.load("listener").unwrap().is_none());
        let saved = store.load("guest").unwrap().unwrap();
        assert_eq!(saved.position, 23.0);
        assert_eq!(saved.order, [1, 0]);
        assert_eq!(store.resolve("guest", &id).unwrap(), file);
        std::fs::remove_file(file).unwrap();
        assert!(store.resolve("guest", &id).is_err());
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
