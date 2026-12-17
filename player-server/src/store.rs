#[cfg(unix)]
use std::io::ErrorKind;
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;

use crate::auth;
use player_library::{
    ConnectionInfo, Library, Settings,
    sqlite::{read_entry, read_json},
    sync,
    v1::{Change, Service, Snapshot, Track},
};

const SESSION_LIFETIME_SECONDS: i64 = 30 * 24 * 60 * 60;
pub const CURRENT_SCHEMA_VERSION: u32 = 3;

const MIGRATIONS: [&str; 3] = [
    include_str!("schema/001_original.sql"),
    include_str!("schema/002_library.sql"),
    include_str!("schema/003_receipts.sql"),
];

pub struct Store(Connection);

#[derive(Debug, Serialize)]
pub struct HealthReport {
    pub schema_version: u32,
    pub expected_version: u32,
    pub integrity: String,
    pub accounts: i64,
    pub active_sessions: i64,
    pub expired_sessions: i64,
    pub likes: i64,
    pub connections: i64,
    pub receipts: i64,
}

#[derive(Debug, Serialize)]
pub struct MigrationReport {
    pub from_version: u32,
    pub to_version: u32,
    pub applied: u32,
}

#[derive(Debug, Serialize)]
pub struct BackupReport {
    pub destination: String,
    pub bytes: u64,
    pub schema_version: u32,
    pub accounts: i64,
    pub likes: i64,
    pub connections: i64,
}

#[derive(Debug, Serialize)]
pub struct RestoreReport {
    pub source: String,
    pub target: String,
    pub bytes: u64,
    pub schema_version: u32,
    pub accounts: i64,
    pub likes: i64,
    pub connections: i64,
}

#[derive(Debug, Serialize)]
pub struct PruneReport {
    pub expired_sessions_removed: usize,
}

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
        connection.execute_batch(
            "PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;",
        )?;
        player_library::sqlite::migrate(&mut connection, &MIGRATIONS)?;

        Ok(Self(connection))
    }

    pub fn health_check(&self) -> Result<()> {
        let ok: i64 = self.0.query_row("SELECT 1", [], |row| row.get(0))?;
        ensure!(ok == 1, "Database health query returned unexpected value");
        let version = self
            .0
            .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?;
        ensure!(
            version == CURRENT_SCHEMA_VERSION,
            "Unexpected schema version {version}, expected {CURRENT_SCHEMA_VERSION}"
        );
        Ok(())
    }

    pub fn checkpoint_truncate(&self) -> Result<()> {
        self.0.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    pub fn migrate_only(path: &Path) -> Result<MigrationReport> {
        let from_version = if path.exists() {
            let connection = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .with_context(|| format!("Could not open database at {}", path.display()))?;
            connection.busy_timeout(Duration::from_secs(5))?;
            connection.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?
        } else {
            0
        };
        let store = Self::open(path)?;
        let to_version = store
            .0
            .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?;
        store.checkpoint_truncate()?;
        Ok(MigrationReport {
            from_version,
            to_version,
            applied: to_version.saturating_sub(from_version),
        })
    }

    pub fn check_readonly(path: &Path) -> Result<HealthReport> {
        ensure!(
            path.is_file(),
            "Database file does not exist at {}",
            path.display()
        );
        let connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("Could not open database read-only at {}", path.display()))?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch("PRAGMA foreign_keys = ON;")?;
        let schema_version = verify_sqlite_integrity(&connection, false)?;
        ensure!(
            schema_version == CURRENT_SCHEMA_VERSION,
            "Unexpected schema version {schema_version}, expected {CURRENT_SCHEMA_VERSION}"
        );
        read_health_report(&connection, schema_version)
    }

    pub fn backup(source_path: &Path, destination_path: &Path) -> Result<BackupReport> {
        ensure!(
            source_path.is_file(),
            "Source database does not exist at {}",
            source_path.display()
        );
        ensure!(
            !destination_path.exists(),
            "Backup destination already exists at {}",
            destination_path.display()
        );
        ensure_parent_dir(destination_path)?;

        let temp_path = temp_sibling(destination_path, "tmp")?;
        let temp_str = temp_path
            .to_str()
            .context("Backup path must be valid UTF-8")?
            .to_owned();

        let backup_result = (|| -> Result<HealthReport> {
            {
                let source = Connection::open_with_flags(
                    source_path,
                    OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )
                .with_context(|| {
                    format!(
                        "Could not open source database at {}",
                        source_path.display()
                    )
                })?;
                source.busy_timeout(Duration::from_secs(5))?;
                source
                    .execute("VACUUM INTO ?1", [&temp_str])
                    .with_context(|| {
                        format!(
                            "Could not create SQLite backup from {}",
                            source_path.display()
                        )
                    })?;
            }
            restrict_file_permissions(&temp_path)?;
            Self::check_readonly(&temp_path)
        })();

        let report = match backup_result {
            Ok(report) => report,
            Err(error) => {
                let _ = fs::remove_file(&temp_path);
                return Err(error);
            }
        };

        if let Err(error) = publish_new_file(&temp_path, destination_path) {
            let _ = fs::remove_file(&temp_path);
            return Err(error);
        }

        let bytes = fs::metadata(destination_path)
            .with_context(|| format!("Could not stat backup at {}", destination_path.display()))?
            .len();

        Ok(BackupReport {
            destination: destination_path.display().to_string(),
            bytes,
            schema_version: report.schema_version,
            accounts: report.accounts,
            likes: report.likes,
            connections: report.connections,
        })
    }

    pub fn restore(backup_path: &Path, target_path: &Path, force: bool) -> Result<RestoreReport> {
        ensure!(
            backup_path.is_file(),
            "Backup file does not exist at {}",
            backup_path.display()
        );
        if target_path.exists() {
            let src_canon = fs::canonicalize(backup_path).with_context(|| {
                format!("Could not resolve backup path {}", backup_path.display())
            })?;
            let dst_canon = fs::canonicalize(target_path).with_context(|| {
                format!("Could not resolve target path {}", target_path.display())
            })?;
            ensure!(
                src_canon != dst_canon,
                "Backup source and target database cannot be the same file"
            );
        }
        ensure_parent_dir(target_path)?;

        {
            let source = Connection::open_with_flags(
                backup_path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .with_context(|| {
                format!(
                    "Could not open backup file read-only at {}",
                    backup_path.display()
                )
            })?;
            source.busy_timeout(Duration::from_secs(5))?;
            source.execute_batch("PRAGMA foreign_keys = ON;")?;
            let version = verify_sqlite_integrity(&source, true)?;
            ensure!(
                version <= CURRENT_SCHEMA_VERSION,
                "Backup schema version {version} is newer than supported version {CURRENT_SCHEMA_VERSION}"
            );
        }

        let staged_path = temp_sibling(target_path, "restore.tmp")?;
        let cleanup_staged = |path: &Path| {
            let _ = fs::remove_file(path);
            remove_wal_sidecars(path);
        };

        if let Err(error) = fs::copy(backup_path, &staged_path) {
            cleanup_staged(&staged_path);
            return Err(error).with_context(|| {
                format!(
                    "Could not stage backup {} to {}",
                    backup_path.display(),
                    staged_path.display()
                )
            });
        }
        if let Err(error) = restrict_file_permissions(&staged_path) {
            cleanup_staged(&staged_path);
            return Err(error);
        }

        if let Err(error) = (|| -> Result<HealthReport> {
            {
                let staged = Self::open(&staged_path)?;
                staged.checkpoint_truncate()?;
            }
            remove_wal_sidecars(&staged_path);
            Self::check_readonly(&staged_path)
        })() {
            cleanup_staged(&staged_path);
            return Err(error);
        }

        if target_path.exists() {
            if !force {
                cleanup_staged(&staged_path);
                bail!(
                    "Target database already exists at {}; stop player-server and pass --force to overwrite it",
                    target_path.display()
                );
            }
            let existing = Connection::open_with_flags(
                target_path,
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .with_context(|| {
                cleanup_staged(&staged_path);
                format!(
                    "Could not open target database at {}",
                    target_path.display()
                )
            })?;
            existing.busy_timeout(Duration::from_millis(500))?;
            if let Err(error) = existing.execute_batch("BEGIN EXCLUSIVE; ROLLBACK;") {
                cleanup_staged(&staged_path);
                return Err(error)
                    .context("Target database is busy; stop player-server before restoring");
            }
        }

        if let Err(error) = fs::rename(&staged_path, target_path) {
            cleanup_staged(&staged_path);
            return Err(error).with_context(|| {
                format!(
                    "Could not move restored database into {}",
                    target_path.display()
                )
            });
        }
        remove_wal_sidecars(target_path);

        let report = Self::check_readonly(target_path)?;
        let bytes = fs::metadata(target_path)
            .with_context(|| format!("Could not stat database at {}", target_path.display()))?
            .len();

        Ok(RestoreReport {
            source: backup_path.display().to_string(),
            target: target_path.display().to_string(),
            bytes,
            schema_version: report.schema_version,
            accounts: report.accounts,
            likes: report.likes,
            connections: report.connections,
        })
    }

    pub fn prune(&mut self) -> Result<PruneReport> {
        let expired_sessions_removed = self
            .0
            .execute("DELETE FROM sessions WHERE expires_at <= unixepoch()", [])?;
        self.0
            .execute_batch("PRAGMA wal_checkpoint(PASSIVE); PRAGMA optimize;")?;
        Ok(PruneReport {
            expired_sessions_removed,
        })
    }

    pub fn revoke_sessions(&self, login: &str) -> Result<Option<usize>> {
        let account_id: Option<i64> = self
            .0
            .query_row("SELECT id FROM accounts WHERE login = ?1", [login], |row| {
                row.get(0)
            })
            .optional()?;
        let Some(account_id) = account_id else {
            return Ok(None);
        };
        let removed = self
            .0
            .execute("DELETE FROM sessions WHERE account_id = ?1", [account_id])?;
        Ok(Some(removed))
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

    pub fn sync_snapshot(
        &mut self,
        digest: &[u8],
        known_revision: Option<i64>,
    ) -> Result<Option<SyncResult>> {
        let tx = self.0.transaction()?;
        let Some((account_id, revision)) = session_account(&tx, digest)? else {
            return Ok(None);
        };
        if known_revision == Some(revision) {
            return Ok(Some(SyncResult::Unchanged));
        }
        Ok(Some(SyncResult::Changed(sync::Snapshot {
            library: own_snapshot(&tx, account_id, revision)?,
            settings: read_settings(&tx, account_id)?,
            imported: liked_tracks(&tx, account_id, true)?,
            details: read_entries(&tx, account_id)?
                .into_iter()
                .map(|entry| entry.track)
                .collect(),
        })))
    }

    pub fn library(&mut self, digest: &[u8]) -> Result<Option<Library>> {
        let tx = self.0.transaction()?;
        let Some((account_id, revision)) = session_account(&tx, digest)? else {
            return Ok(None);
        };
        let entries = read_entries(&tx, account_id)?;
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

    pub fn replace_import(
        &mut self,
        digest: &[u8],
        import: sync::ProviderImport,
    ) -> Result<Updated> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some((account_id, revision)) = session_account(&tx, digest)? else {
            return Ok(Updated::Unauthorized);
        };
        if import.base_revision != revision {
            return Ok(Updated::Conflict(revision));
        }
        let source = import.connection.service.as_str();
        let incoming: std::collections::HashSet<&str> = import
            .tracks
            .iter()
            .map(|track| track.source.storage_key().1)
            .collect();
        let mut changed = tx.execute(
            "INSERT INTO library_connections (account_id,service,provider_account_id,display_name,last_sync_at)
             VALUES (?1,?2,?3,?4,unixepoch())
             ON CONFLICT(account_id,service) DO UPDATE SET provider_account_id = excluded.provider_account_id,
                display_name = excluded.display_name WHERE library_connections.provider_account_id <> excluded.provider_account_id
                OR library_connections.display_name <> excluded.display_name",
            params![account_id, source, import.connection.account_id, import.connection.display_name],
        )?;
        tx.execute("UPDATE library_connections SET last_sync_at = unixepoch() WHERE account_id = ?1 AND service = ?2",
            params![account_id,source])?;
        {
            let mut list = tx.prepare("SELECT track_id, own FROM likes WHERE account_id = ?1 AND service = ?2 AND imported = 1")?;
            let existing = list
                .query_map(params![account_id, source], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut unimport = tx.prepare_cached("UPDATE likes SET imported = 0 WHERE account_id = ?1 AND service = ?2 AND track_id = ?3")?;
            let mut remove = tx.prepare_cached(
                "DELETE FROM likes WHERE account_id = ?1 AND service = ?2 AND track_id = ?3",
            )?;
            for (id, own) in existing {
                if !incoming.contains(id.as_str()) {
                    let statement = if own { &mut unimport } else { &mut remove };
                    changed += statement.execute(params![account_id, source, id])?;
                }
            }
        }
        {
            let mut upsert = tx.prepare_cached(
                "INSERT INTO likes (account_id,service,track_id,title,artist,metadata,own,imported)
                 VALUES (?1,?2,?3,?4,?5,?6,0,1)
                 ON CONFLICT (account_id,service,track_id) DO UPDATE SET title = excluded.title,
                   artist = excluded.artist, metadata = excluded.metadata, imported = 1
                 WHERE likes.imported = 0 OR likes.metadata IS NOT excluded.metadata",
            )?;
            for track in &import.tracks {
                let info = &track.metadata;
                let id = track.source.storage_key().1;
                changed += upsert.execute(params![
                    account_id,
                    source,
                    id,
                    info.title,
                    info.artists.join(", "),
                    serde_json::to_string(info)?
                ])?;
            }
        }
        let applied = if changed == 0 {
            revision
        } else {
            bump_revision(&tx, account_id)?
        };
        tx.commit()?;
        Ok(Updated::Applied(applied))
    }

    pub fn disconnect_service(&mut self, digest: &[u8], service: Service) -> Result<Updated> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some((account_id, revision)) = session_account(&tx, digest)? else {
            return Ok(Updated::Unauthorized);
        };
        let scope = params![account_id, service.as_str()];
        let changed = tx.execute(
            "DELETE FROM library_connections WHERE account_id = ?1 AND service = ?2", scope,
        )? + tx.execute(
            "DELETE FROM likes WHERE account_id = ?1 AND service = ?2 AND imported = 1 AND own = 0", scope,
        )? + tx.execute(
            "UPDATE likes SET imported = 0 WHERE account_id = ?1 AND service = ?2 AND imported = 1 AND own = 1", scope,
        )?;
        let applied = if changed == 0 {
            revision
        } else {
            bump_revision(&tx, account_id)?
        };
        tx.commit()?;
        Ok(Updated::Applied(applied))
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
            applied_revision = bump_revision(&transaction, account_id)?;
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

fn bump_revision(db: &Connection, account_id: i64) -> rusqlite::Result<i64> {
    db.query_row(
        "UPDATE accounts SET revision = revision + 1 WHERE id = ?1 RETURNING revision",
        [account_id],
        |row| row.get(0),
    )
}

fn read_entries(tx: &Connection, account_id: i64) -> rusqlite::Result<Vec<player_library::Entry>> {
    tx.prepare(
        "SELECT service, track_id, title, artist, metadata, own, imported
             FROM likes WHERE account_id = ?1 ORDER BY rowid",
    )?
    .query_map([account_id], read_entry)?
    .collect()
}

fn own_snapshot(transaction: &Connection, account_id: i64, revision: i64) -> Result<Snapshot> {
    Ok(Snapshot {
        revision,
        tracks: liked_tracks(transaction, account_id, false)?,
    })
}

fn liked_tracks(transaction: &Connection, account_id: i64, imported: bool) -> Result<Vec<Track>> {
    let mut statement = transaction.prepare(if imported {
        "SELECT service, track_id, title, artist FROM likes
         WHERE account_id = ?1 AND imported = 1 ORDER BY rowid"
    } else {
        "SELECT service, track_id, title, artist FROM likes
         WHERE account_id = ?1 AND own = 1 AND service <> 'local' ORDER BY rowid"
    })?;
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

    Ok(tracks)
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

pub enum SyncResult {
    Unchanged,
    Changed(sync::Snapshot),
}

fn verify_sqlite_integrity(connection: &Connection, require_accounts_table: bool) -> Result<u32> {
    let integrity: Vec<String> = connection
        .prepare("PRAGMA integrity_check")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<_>>()?;
    ensure!(
        integrity.as_slice() == ["ok"],
        "SQLite integrity check failed: {}",
        integrity.join("; ")
    );
    let fk_errors = connection
        .prepare("PRAGMA foreign_key_check")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(
        fk_errors.is_empty(),
        "SQLite foreign key check failed on {} table(s)",
        fk_errors.len()
    );
    if require_accounts_table {
        let has_accounts: i64 = connection.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'accounts'",
            [],
            |row| row.get(0),
        )?;
        ensure!(
            has_accounts == 1,
            "Database file does not contain Player accounts schema"
        );
    }
    Ok(connection.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?)
}

fn read_health_report(connection: &Connection, schema_version: u32) -> Result<HealthReport> {
    Ok(HealthReport {
        schema_version,
        expected_version: CURRENT_SCHEMA_VERSION,
        integrity: "ok".to_owned(),
        accounts: connection.query_row("SELECT count(*) FROM accounts", [], |row| row.get(0))?,
        active_sessions: connection.query_row(
            "SELECT count(*) FROM sessions WHERE expires_at > unixepoch()",
            [],
            |row| row.get(0),
        )?,
        expired_sessions: connection.query_row(
            "SELECT count(*) FROM sessions WHERE expires_at <= unixepoch()",
            [],
            |row| row.get(0),
        )?,
        likes: connection.query_row("SELECT count(*) FROM likes", [], |row| row.get(0))?,
        connections: connection.query_row(
            "SELECT count(*) FROM library_connections",
            [],
            |row| row.get(0),
        )?,
        receipts: connection.query_row("SELECT count(*) FROM library_receipts", [], |row| {
            row.get(0)
        })?,
    })
}

fn ensure_parent_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        ensure!(
            parent.is_dir(),
            "Parent directory does not exist at {}",
            parent.display()
        );
    }
    Ok(())
}

fn temp_sibling(path: &Path, label: &str) -> Result<PathBuf> {
    let suffix = &auth::new_token()?[..16];
    let mut name = path
        .file_name()
        .context("Database path must include a file name")?
        .to_os_string();
    name.push(format!(".{label}.{suffix}"));
    Ok(match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(name),
        _ => PathBuf::from(name),
    })
}

fn publish_new_file(source: &Path, destination: &Path) -> Result<()> {
    #[cfg(unix)]
    match fs::hard_link(source, destination) {
        Ok(()) => {
            fs::remove_file(source).with_context(|| {
                format!("Could not remove temporary backup {}", source.display())
            })?;
            return Ok(());
        }
        Err(error) if error.kind() == ErrorKind::Unsupported => {}
        Err(error) => {
            return Err(error)
                .with_context(|| format!("Could not publish backup to {}", destination.display()));
        }
    }
    ensure!(
        !destination.exists(),
        "Backup destination already exists at {}",
        destination.display()
    );
    fs::rename(source, destination)
        .with_context(|| format!("Could not move backup to {}", destination.display()))
}

fn restrict_file_permissions(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .with_context(|| format!("Could not restrict permissions on {}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn remove_wal_sidecars(path: &Path) {
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(sidecar_path(path, suffix));
    }
}

fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut raw: OsString = path.as_os_str().to_os_string();
    raw.push(suffix);
    PathBuf::from(raw)
}
