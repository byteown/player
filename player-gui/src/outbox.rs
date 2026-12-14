use std::{path::PathBuf, time::Duration};

use player_library::{
    SourceId,
    sync::{Change, Snapshot, Update},
    v1,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

#[cfg(test)]
mod tests;

pub struct Outbox(PathBuf);

#[derive(Clone, Debug)]
pub struct Pending {
    pub key: String,
    pub update: Update,
}

impl Outbox {
    pub fn new(path: PathBuf) -> Self {
        Self(path)
    }

    fn open(&self) -> rusqlite::Result<Connection> {
        if let Some(parent) = self.0.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        }
        let db = Connection::open(&self.0)?;
        db.busy_timeout(Duration::from_secs(2))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS snapshots (
                 scope TEXT PRIMARY KEY, revision INTEGER NOT NULL,
                 data TEXT NOT NULL CHECK(json_valid(data))
             );
             CREATE TABLE IF NOT EXISTS hidden_sources (
                 scope TEXT NOT NULL, service TEXT NOT NULL, track_id TEXT NOT NULL,
                 PRIMARY KEY(scope,service,track_id)
             );
             CREATE TABLE IF NOT EXISTS pending (
                 sequence INTEGER PRIMARY KEY,
                 scope TEXT NOT NULL,
                 key TEXT NOT NULL UNIQUE,
                 base INTEGER,
                 data TEXT NOT NULL CHECK(json_valid(data))
             );
             CREATE INDEX IF NOT EXISTS pending_scope_sequence ON pending(scope, sequence);",
        )?;
        Ok(db)
    }

    pub fn hidden(&self, scope: &str) -> rusqlite::Result<Vec<SourceId>> {
        let db = self.open()?;
        db.prepare(
            "SELECT service,track_id FROM hidden_sources WHERE scope=?1 ORDER BY service,track_id",
        )?
        .query_map([scope], |row| {
            SourceId::from_storage(&row.get::<_, String>(0)?, row.get(1)?)
                .ok_or(rusqlite::Error::InvalidQuery)
        })?
        .collect()
    }

    pub fn set_hidden(
        &self,
        scope: &str,
        sources: &[SourceId],
        hidden: bool,
    ) -> rusqlite::Result<()> {
        let mut db = self.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for id in sources {
            if !id.is_valid() || id.service().is_none() {
                return Err(rusqlite::Error::InvalidQuery);
            }
            let (service, key) = id.storage_key();
            tx.execute(
                if hidden {
                    "INSERT OR IGNORE INTO hidden_sources(scope,service,track_id) VALUES (?1,?2,?3)"
                } else {
                    "DELETE FROM hidden_sources WHERE scope=?1 AND service=?2 AND track_id=?3"
                },
                params![scope, service, key],
            )?;
        }
        tx.commit()
    }

    pub fn queue(&self, scope: &str, change: &Change) -> rusqlite::Result<()> {
        let data = json(change)?;
        self.open()?.execute(
            "INSERT INTO pending (scope, key, data) VALUES (?1, lower(hex(randomblob(16))), ?2)",
            params![scope, data],
        )?;
        Ok(())
    }

    pub fn can_skip_snapshot(&self, scope: &str, revision: i64) -> rusqlite::Result<bool> {
        self.open()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM snapshots WHERE scope=?1 AND revision=?2)
             AND NOT EXISTS(SELECT 1 FROM pending WHERE scope=?1)",
            params![scope, revision],
            |row| row.get(0),
        )
    }

    pub fn save_snapshot(&self, scope: &str, snapshot: &Snapshot) -> rusqlite::Result<()> {
        let data = json(snapshot)?;
        self.open()?.execute(
            "INSERT INTO snapshots(scope, revision, data) VALUES (?1, ?2, ?3)
             ON CONFLICT(scope) DO UPDATE SET revision = excluded.revision, data = excluded.data
             WHERE snapshots.revision <= excluded.revision",
            params![scope, snapshot.library.revision, data],
        )?;
        Ok(())
    }

    pub fn freeze_head(&self, scope: &str, revision: i64) -> rusqlite::Result<Option<Pending>> {
        let mut db = self.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let head = tx
            .query_row(
                "SELECT key, base, data FROM pending WHERE scope = ?1 ORDER BY sequence LIMIT 1",
                [scope],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                        player_library::sqlite::read_json(2, &row.get::<_, String>(2)?)?,
                    ))
                },
            )
            .optional()?;
        let Some((key, base, change)) = head else {
            return Ok(None);
        };
        let base_revision = base.unwrap_or(revision);
        tx.execute(
            "UPDATE pending SET base = ?1 WHERE scope = ?2 AND key = ?3 AND base IS NULL",
            params![base_revision, scope, key],
        )?;
        tx.commit()?;
        Ok(Some(Pending {
            key,
            update: Update {
                base_revision,
                changes: vec![change],
            },
        }))
    }

    /// The server rejected the frozen revision before applying any changes.
    /// Create a new request identity for the next attempt against a newer base.
    pub fn rebase(&self, scope: &str, key: &str) -> rusqlite::Result<()> {
        self.open()?.execute(
            "UPDATE pending SET key = lower(hex(randomblob(16))), base = NULL
             WHERE scope = ?1 AND key = ?2",
            params![scope, key],
        )?;
        Ok(())
    }

    /// Only remove a committed intent once its result has been reflected in
    /// the cache. A crash before this transaction leaves a replayable request.
    pub fn acknowledge(&self, scope: &str, key: &str, snapshot: &Snapshot) -> rusqlite::Result<()> {
        let data = json(snapshot)?;
        let mut db = self.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO snapshots(scope, revision, data) VALUES (?1, ?2, ?3)
             ON CONFLICT(scope) DO UPDATE SET revision = excluded.revision, data = excluded.data
             WHERE snapshots.revision <= excluded.revision",
            params![scope, snapshot.library.revision, data],
        )?;
        tx.execute(
            "DELETE FROM pending WHERE scope = ?1 AND key = ?2",
            params![scope, key],
        )?;
        tx.commit()
    }

    pub fn project(&self, scope: &str) -> rusqlite::Result<Option<(Snapshot, usize)>> {
        let mut db = self.open()?;
        let tx = db.transaction()?;
        let Some(mut snapshot): Option<Snapshot> = tx
            .query_row(
                "SELECT data FROM snapshots WHERE scope = ?1",
                [scope],
                |row| player_library::sqlite::read_json(0, &row.get::<_, String>(0)?),
            )
            .optional()?
        else {
            return Ok(None);
        };
        let mut statement =
            tx.prepare("SELECT data FROM pending WHERE scope = ?1 ORDER BY sequence")?;
        let changes = statement.query_map([scope], |row| {
            player_library::sqlite::read_json(0, &row.get::<_, String>(0)?)
        })?;
        let mut pending = 0;
        for change in changes {
            apply(&mut snapshot, change?);
            pending += 1;
        }
        Ok(Some((snapshot, pending)))
    }
}

fn json<T: serde::Serialize>(value: &T) -> rusqlite::Result<String> {
    serde_json::to_string(value)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

fn apply(snapshot: &mut Snapshot, change: Change) {
    match change {
        Change::Likes(v1::Change::Like { track }) => {
            if let Some(existing) = snapshot
                .library
                .tracks
                .iter_mut()
                .find(|t| t.service == track.service && t.track_id == track.track_id)
            {
                *existing = track;
            } else {
                snapshot.library.tracks.push(track);
            }
        }
        Change::Sort(change) => snapshot.settings.sort = change.sort,
        Change::Likes(v1::Change::Unlike { service, track_id }) => {
            snapshot
                .library
                .tracks
                .retain(|t| t.service != service || t.track_id != track_id);
        }
    }
}
