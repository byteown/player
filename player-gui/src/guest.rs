use std::{path::PathBuf, sync::Mutex, time::Duration};

use rusqlite::{Connection, TransactionBehavior, params};

use crate::client::{Change, Changed, ClientError, Library, Service, Track};

pub struct Guest {
    path: PathBuf,
    connection: Mutex<Option<Connection>>,
}

impl Guest {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            connection: Mutex::new(None),
        }
    }

    pub fn active(&self) -> Result<bool, ClientError> {
        self.with_db(|db| {
            Ok(db.query_row(
                "SELECT active FROM guest_settings WHERE id = 1",
                [],
                |row| row.get(0),
            )?)
        })
    }

    pub fn enter(&self, confirmed: bool) -> Result<Library, ClientError> {
        self.with_db(|db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let acknowledged: bool = tx.query_row(
                "SELECT acknowledged FROM guest_settings WHERE id = 1",
                [],
                |row| row.get(0),
            )?;
            if !acknowledged && !confirmed {
                return Err(ClientError::GuestNoticeRequired);
            }
            tx.execute(
                "UPDATE guest_settings SET active = 1, acknowledged = 1 WHERE id = 1 AND active = 0",
                [],
            )?;
            let library = read_library(&tx)?;
            tx.commit()?;
            Ok(library)
        })
    }

    pub fn leave(&self) -> Result<(), ClientError> {
        self.with_db(|db| {
            db.execute("UPDATE guest_settings SET active = 0 WHERE id = 1", [])?;
            Ok(())
        })
    }

    pub fn library(&self) -> Result<Library, ClientError> {
        self.with_db(|db| {
            let tx = db.transaction()?;
            read_library(&tx)
        })
    }

    pub fn change(&self, base_revision: i64, change: Change) -> Result<Changed, ClientError> {
        if base_revision < 0 || !change.is_valid() {
            return Err(ClientError::InvalidTrack);
        }
        self.with_db(|db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if revision(&tx)? != base_revision {
                return Ok(Changed { library: read_library(&tx)?, conflict: true });
            }
            let changed = match change {
                Change::Like { track } => tx.execute(
                    "INSERT INTO guest_tracks (service, track_id, title, artist)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(service, track_id) DO UPDATE SET title = excluded.title, artist = excluded.artist
                     WHERE guest_tracks.title != excluded.title OR guest_tracks.artist != excluded.artist",
                    params![track.service.as_str(), track.track_id, track.title, track.artist],
                )?,
                Change::Unlike { service, track_id } => tx.execute(
                    "DELETE FROM guest_tracks WHERE service = ?1 AND track_id = ?2",
                    params![service.as_str(), track_id],
                )?,
            };
            if changed != 0 {
                tx.execute("UPDATE guest_settings SET revision = revision + 1 WHERE id = 1", [])?;
            }
            let library = read_library(&tx)?;
            tx.commit()?;
            Ok(Changed { library, conflict: false })
        })
    }

    fn with_db<T>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T, ClientError>,
    ) -> Result<T, ClientError> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| ClientError::GuestUnavailable)?;
        if connection.is_none() {
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent).map_err(|error| {
                    eprintln!("Guest data directory: {error}");
                    ClientError::GuestUnavailable
                })?;
            }
            let db = Connection::open(&self.path)?;
            db.busy_timeout(Duration::from_secs(2))?;
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS guest_settings (
                     id INTEGER PRIMARY KEY CHECK(id = 1),
                     active INTEGER NOT NULL DEFAULT 0,
                     acknowledged INTEGER NOT NULL DEFAULT 0,
                     revision INTEGER NOT NULL DEFAULT 0
                 );
                 INSERT OR IGNORE INTO guest_settings (id) VALUES (1);
                 CREATE TABLE IF NOT EXISTS guest_tracks (
                     service TEXT NOT NULL,
                     track_id TEXT NOT NULL,
                     title TEXT NOT NULL,
                     artist TEXT NOT NULL,
                     PRIMARY KEY (service, track_id)
                 );",
            )?;
            *connection = Some(db);
        }
        operation(connection.as_mut().expect("guest database was initialized"))
    }
}

impl From<rusqlite::Error> for ClientError {
    fn from(error: rusqlite::Error) -> Self {
        eprintln!("Guest database: {error}");
        Self::GuestUnavailable
    }
}

fn revision(db: &Connection) -> Result<i64, rusqlite::Error> {
    db.query_row(
        "SELECT revision FROM guest_settings WHERE id = 1",
        [],
        |row| row.get(0),
    )
}

fn read_library(db: &Connection) -> Result<Library, ClientError> {
    let revision = revision(db)?;
    let mut statement =
        db.prepare("SELECT service, track_id, title, artist FROM guest_tracks ORDER BY rowid")?;
    let mut rows = statement.query([])?;
    let mut tracks = Vec::new();
    while let Some(row) = rows.next()? {
        let service: String = row.get(0)?;
        tracks.push(Track {
            service: Service::parse(&service).ok_or(ClientError::GuestUnavailable)?,
            track_id: row.get(1)?,
            title: row.get(2)?,
            artist: row.get(3)?,
        });
    }
    Ok(Library { revision, tracks })
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn remembers_guest_confirmation_and_keeps_guest_tracks_after_switching_modes() {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "player-guest-{}-{timestamp}.sqlite3",
            std::process::id()
        ));
        {
            let guest = Guest::new(path.clone());
            assert!(!guest.active().unwrap());
            assert!(matches!(
                guest.enter(false),
                Err(ClientError::GuestNoticeRequired)
            ));
            assert!(!guest.active().unwrap());
            assert_eq!(guest.enter(true).unwrap().revision, 0);

            let saved = guest
                .change(
                    0,
                    Change::Like {
                        track: Track {
                            service: Service::YouTube,
                            track_id: "oCRQj_zyPjk".into(),
                            title: "Guest track".into(),
                            artist: "Artist".into(),
                        },
                    },
                )
                .unwrap();
            assert!(!saved.conflict);
            assert_eq!(saved.library.revision, 1);
        }
        {
            let guest = Guest::new(path.clone());
            assert!(guest.active().unwrap());
            assert_eq!(guest.enter(false).unwrap().tracks.len(), 1);
            guest.leave().unwrap();
        }
        {
            let guest = Guest::new(path.clone());
            assert!(!guest.active().unwrap());
            assert_eq!(guest.enter(false).unwrap().tracks[0].title, "Guest track");
            let stale = guest
                .change(
                    0,
                    Change::Unlike {
                        service: Service::YouTube,
                        track_id: "oCRQj_zyPjk".into(),
                    },
                )
                .unwrap();
            assert!(stale.conflict);
            assert_eq!(stale.library.tracks.len(), 1);
            let removed = guest
                .change(
                    1,
                    Change::Unlike {
                        service: Service::YouTube,
                        track_id: "oCRQj_zyPjk".into(),
                    },
                )
                .unwrap();
            assert!(!removed.conflict);
            assert!(removed.library.tracks.is_empty());
        }
        std::fs::remove_file(path).unwrap();
    }
}
