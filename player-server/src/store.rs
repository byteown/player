use std::{path::Path, time::Duration};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use player_library::{
    ConnectionInfo, Library, Settings,
    sqlite::{read_entry, read_json},
    sync,
    v1::{Change, Service, Snapshot, Track},
};

const SESSION_LIFETIME_SECONDS: i64 = 30 * 24 * 60 * 60;

pub struct Store(Connection);

pub enum Updated {
    Applied(i64),
    Conflict(i64),
    Unauthorized,
    KeyReused,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let mut connection = Connection::open(path)
            .with_context(|| format!("Could not open database at {}", path.display()))?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
        player_library::sqlite::migrate(
            &mut connection,
            &[
                include_str!("schema/001_original.sql"),
                include_str!("schema/002_library.sql"),
                include_str!("schema/003_receipts.sql"),
            ],
        )?;

        Ok(Self(connection))
    }

    pub fn create_account(&self, login: &str, password_hash: &str) -> Result<bool> {
        Ok(insert_account(&self.0, login, password_hash)?.is_some())
    }

    pub fn register(
        &mut self,
        login: &str,
        password_hash: &str,
        digest: &[u8],
    ) -> Result<Option<i64>> {
        let transaction = self.0.transaction()?;
        let Some(account_id) = insert_account(&transaction, login, password_hash)? else {
            return Ok(None);
        };
        let expires_at = insert_session(&transaction, account_id, digest)?;
        transaction.commit()?;
        Ok(Some(expires_at))
    }

    pub fn credentials(&self, login: &str) -> Result<Option<(i64, String)>> {
        Ok(self
            .0
            .query_row(
                "SELECT id, password_hash FROM accounts WHERE login = ?1",
                [login],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    pub fn create_session(&mut self, account_id: i64, digest: &[u8]) -> Result<i64> {
        let transaction = self.0.transaction()?;
        let expires_at = insert_session(&transaction, account_id, digest)?;
        transaction.commit()?;

        Ok(expires_at)
    }

    pub fn delete_session(&self, digest: &[u8]) -> Result<()> {
        self.0
            .execute("DELETE FROM sessions WHERE digest = ?1", [digest])?;
        Ok(())
    }

    pub fn snapshot(&mut self, digest: &[u8]) -> Result<Option<Snapshot>> {
        let transaction = self.0.transaction()?;
        let Some((account_id, revision)) = session_account(&transaction, digest)? else {
            return Ok(None);
        };
        Ok(Some(own_snapshot(&transaction, account_id, revision)?))
    }

    pub fn sync_snapshot(&mut self, digest: &[u8]) -> Result<Option<sync::Snapshot>> {
        let tx = self.0.transaction()?;
        let Some((account_id, revision)) = session_account(&tx, digest)? else {
            return Ok(None);
        };
        Ok(Some(sync::Snapshot {
            library: own_snapshot(&tx, account_id, revision)?,
            settings: read_settings(&tx, account_id)?,
        }))
    }

    pub fn library(&mut self, digest: &[u8]) -> Result<Option<Library>> {
        let tx = self.0.transaction()?;
        let Some((account_id, revision)) = session_account(&tx, digest)? else {
            return Ok(None);
        };
        let entries = tx
            .prepare(
                "SELECT service, track_id, title, artist, metadata, own, imported
             FROM likes WHERE account_id = ?1 ORDER BY rowid",
            )?
            .query_map([account_id], read_entry)?
            .collect::<rusqlite::Result<_>>()?;
        let connections = tx
            .prepare(
                "SELECT service, provider_account_id, display_name, last_sync_at
             FROM library_connections WHERE account_id = ?1 ORDER BY service",
            )?
            .query_map([account_id], |row| {
                let name: String = row.get(0)?;
                Ok(ConnectionInfo {
                    service: Service::parse(&name).ok_or(rusqlite::Error::InvalidQuery)?,
                    account_id: row.get(1)?,
                    display_name: row.get(2)?,
                    last_sync_at: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let settings = read_settings(&tx, account_id)?;
        Ok(Some(Library {
            revision,
            entries,
            connections,
            settings,
        }))
    }

    #[cfg(test)]
    pub fn update(
        &mut self,
        digest: &[u8],
        update: player_library::v1::Update,
        receipt: Option<(&str, &[u8])>,
    ) -> Result<Updated> {
        self.sync_update(digest, update.into(), receipt)
    }

    pub fn sync_update(
        &mut self,
        digest: &[u8],
        update: sync::Update,
        receipt: Option<(&str, &[u8])>,
    ) -> Result<Updated> {
        let transaction = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some((account_id, revision)) = session_account(&transaction, digest)? else {
            return Ok(Updated::Unauthorized);
        };
        if let Some((key, hash)) = receipt {
            let stored: Option<(Vec<u8>, i64)> = transaction.query_row(
                "SELECT payload_hash, revision FROM library_receipts WHERE account_id = ?1 AND key = ?2",
                params![account_id, key], |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional()?;
            if let Some((stored_hash, applied_revision)) = stored {
                return Ok(if stored_hash == hash {
                    Updated::Applied(applied_revision)
                } else {
                    Updated::KeyReused
                });
            }
        }
        if revision != update.base_revision {
            return Ok(Updated::Conflict(revision));
        }

        let mut changed = 0;
        for change in update.changes {
            changed += match change {
                sync::Change::Likes(Change::Like { track }) => transaction.execute(
                    "INSERT INTO likes (account_id, service, track_id, title, artist)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(account_id, service, track_id)
                     DO UPDATE SET
                        title = CASE WHEN likes.metadata IS NULL THEN excluded.title ELSE likes.title END,
                        artist = CASE WHEN likes.metadata IS NULL THEN excluded.artist ELSE likes.artist END,
                        own = 1
                     WHERE likes.own = 0 OR (likes.metadata IS NULL AND
                        (likes.title != excluded.title OR likes.artist != excluded.artist))",
                    params![
                        account_id,
                        track.service.as_str(),
                        track.track_id,
                        track.title,
                        track.artist
                    ],
                )?,
                sync::Change::Likes(Change::Unlike { service, track_id }) => {
                    let key = params![account_id, service.as_str(), track_id];
                    transaction.execute(
                        "DELETE FROM likes WHERE account_id = ?1 AND service = ?2 AND track_id = ?3
                         AND own = 1 AND imported = 0", key,
                    )? + transaction.execute(
                        "UPDATE likes SET own = 0 WHERE account_id = ?1 AND service = ?2 AND track_id = ?3
                         AND own = 1 AND imported = 1", key,
                    )?
                }
                sync::Change::Sort(change) => {
                    let mut settings = read_settings(&transaction, account_id)?;
                    if settings.sort != change.sort {
                        settings.sort = change.sort;
                        transaction.execute(
                            "INSERT INTO library_settings (account_id,value) VALUES (?1,?2)
                             ON CONFLICT(account_id) DO UPDATE SET value = excluded.value",
                            params![account_id, serde_json::to_string(&settings)?],
                        )?
                    } else {
                        0
                    }
                }
            };
        }

        let mut applied_revision = revision;
        if changed != 0 {
            applied_revision = transaction.query_row(
                "UPDATE accounts SET revision = revision + 1 WHERE id = ?1 RETURNING revision",
                [account_id],
                |row| row.get(0),
            )?;
        }
        if let Some((key, hash)) = receipt {
            transaction.execute(
                "INSERT INTO library_receipts (account_id, key, payload_hash, revision) VALUES (?1, ?2, ?3, ?4)",
                params![account_id, key, hash, applied_revision],
            )?;
        }
        transaction.commit()?;
        Ok(Updated::Applied(applied_revision))
    }
}

fn own_snapshot(transaction: &Connection, account_id: i64, revision: i64) -> Result<Snapshot> {
    let mut statement = transaction.prepare(
        "SELECT service, track_id, title, artist FROM likes
             WHERE account_id = ?1 AND own = 1 AND service <> 'local' ORDER BY rowid",
    )?;
    let mut rows = statement.query([account_id])?;
    let mut tracks = Vec::new();

    while let Some(row) = rows.next()? {
        let service: String = row.get(0)?;
        tracks.push(Track {
            service: Service::parse(&service).context("Invalid stored music service")?,
            track_id: row.get(1)?,
            title: row.get(2)?,
            artist: row.get(3)?,
        });
    }

    Ok(Snapshot { revision, tracks })
}

fn read_settings(db: &Connection, account_id: i64) -> rusqlite::Result<Settings> {
    Ok(db
        .query_row(
            "SELECT value FROM library_settings WHERE account_id = ?1",
            [account_id],
            |row| read_json(0, &row.get::<_, String>(0)?),
        )
        .optional()?
        .unwrap_or_default())
}

#[cfg(test)]
mod migration_tests;

fn insert_account(
    connection: &Connection,
    login: &str,
    password_hash: &str,
) -> Result<Option<i64>> {
    Ok(connection
        .query_row(
            "INSERT INTO accounts (login, password_hash) VALUES (?1, ?2)
             ON CONFLICT(login) DO NOTHING RETURNING id",
            params![login, password_hash],
            |row| row.get(0),
        )
        .optional()?)
}

fn insert_session(connection: &Connection, account_id: i64, digest: &[u8]) -> Result<i64> {
    connection.execute("DELETE FROM sessions WHERE expires_at <= unixepoch()", [])?;
    Ok(connection.query_row(
        "INSERT INTO sessions (digest, account_id, expires_at)
         VALUES (?1, ?2, unixepoch() + ?3) RETURNING expires_at",
        params![digest, account_id, SESSION_LIFETIME_SECONDS],
        |row| row.get(0),
    )?)
}

fn session_account(connection: &Connection, digest: &[u8]) -> Result<Option<(i64, i64)>> {
    Ok(connection
        .query_row(
            "SELECT accounts.id, accounts.revision
             FROM sessions JOIN accounts ON accounts.id = sessions.account_id
             WHERE sessions.digest = ?1 AND sessions.expires_at > unixepoch()",
            [digest],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}
