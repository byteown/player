use std::{path::PathBuf, sync::Mutex, time::Duration};

use player_library::{
    Settings, Sort,
    sqlite::{read_entry, read_json},
};
use rusqlite::{Connection, TransactionBehavior, params};

use crate::client::{Change, Changed, ClientError, Library, LibraryView, Service, Track};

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

    pub fn enter(&self, confirmed: bool) -> Result<LibraryView, ClientError> {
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
            let library = read_view(&tx)?;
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

    pub fn library(&self) -> Result<LibraryView, ClientError> {
        self.with_db(|db| {
            let tx = db.transaction()?;
            read_view(&tx)
        })
    }

    pub fn music_library(&self) -> Result<player_library::Library, ClientError> {
        self.with_db(|db| {
            let tx = db.transaction()?;
            let revision = revision(&tx)?;
            let entries = tx
                .prepare(
                    "SELECT service, track_id, title, artist, metadata, own, imported
                 FROM guest_tracks ORDER BY rowid",
                )?
                .query_map([], read_entry)?
                .collect::<rusqlite::Result<_>>()?;
            let settings = read_preferences(&tx)?;
            Ok(player_library::Library {
                revision,
                entries,
                settings,
                connections: vec![],
            })
        })
    }

    pub fn change(&self, base_revision: i64, change: Change) -> Result<Changed, ClientError> {
        if base_revision < 0 || !change.is_valid() {
            return Err(ClientError::InvalidTrack);
        }
        self.with_db(|db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if revision(&tx)? != base_revision {
                return Ok(Changed { library: read_view(&tx)?, conflict: true });
            }
            let changed = match change {
                Change::Like { track } => tx.execute(
                    "INSERT INTO guest_tracks (service, track_id, title, artist)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(service, track_id) DO UPDATE SET title = excluded.title, artist = excluded.artist
                     WHERE guest_tracks.metadata IS NULL AND
                        (guest_tracks.title != excluded.title OR guest_tracks.artist != excluded.artist)",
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
            let library = read_view(&tx)?;
            tx.commit()?;
            Ok(Changed { library, conflict: false })
        })
    }

    pub fn sort(&self, sort: Sort) -> Result<LibraryView, ClientError> {
        self.with_db(|db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut settings = read_preferences(&tx)?;
            if settings.sort != sort {
                settings.sort = sort;
                let value = serde_json::to_string(&settings).map_err(|_| ClientError::Unexpected)?;
                tx.execute(
                    "UPDATE guest_settings SET revision = revision + 1, preferences = ?1 WHERE id = 1",
                    [value],
                )?;
            }
            let view = read_view(&tx)?;
            tx.commit()?;
            Ok(view)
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
            let mut db = Connection::open(&self.path)?;
            db.busy_timeout(Duration::from_secs(2))?;
            player_library::sqlite::migrate(
                &mut db,
                &[
                    include_str!("schema/001_original.sql"),
                    include_str!("schema/002_library.sql"),
                ],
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

fn read_preferences(db: &Connection) -> rusqlite::Result<Settings> {
    db.query_row(
        "SELECT preferences FROM guest_settings WHERE id = 1",
        [],
        |row| read_json(0, &row.get::<_, String>(0)?),
    )
}

fn read_view(db: &Connection) -> Result<LibraryView, ClientError> {
    let mut view = LibraryView::from(read_library(db)?);
    view.settings = read_preferences(db)?;
    Ok(view)
}

fn read_library(db: &Connection) -> Result<Library, ClientError> {
    let revision = revision(db)?;
    let mut statement =
        db.prepare("SELECT service, track_id, title, artist FROM guest_tracks WHERE service <> 'local' ORDER BY rowid")?;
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
    fn opens_legacy_guest_database_without_losing_revision_or_order() {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "player-guest-migrate-{}-{timestamp}.sqlite3",
            std::process::id()
        ));
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch(include_str!("schema/001_original.sql"))
                .unwrap();
            db.execute_batch(
                "UPDATE guest_settings SET active = 1, acknowledged = 1, revision = 5;
                 INSERT INTO guest_tracks VALUES ('youtube', 'abc', 'First', '');
                 INSERT INTO guest_tracks VALUES ('spotify', 'def', 'Second', 'Artist');",
            )
            .unwrap();
        }
        for _ in 0..2 {
            let guest = Guest::new(path.clone());
            assert!(guest.active().unwrap());
            let old = guest.enter(false).unwrap();
            let library = guest.music_library().unwrap();
            assert!(library.is_valid());
            assert_eq!(library.revision, 5);
            assert_eq!(old.snapshot.tracks.len(), 2);
            assert_eq!(
                library
                    .entries
                    .iter()
                    .map(|e| e.track.metadata.title.as_str())
                    .collect::<Vec<_>>(),
                ["First", "Second"]
            );
            assert!(library.entries.iter().all(|e| e.own && !e.imported));
        }
        let changed = Guest::new(path.clone()).sort(Sort::Title).unwrap();
        assert_eq!(changed.snapshot.revision, 6);
        assert_eq!(
            Guest::new(path.clone()).library().unwrap().settings.sort,
            Sort::Title
        );
        std::fs::remove_file(path).unwrap();
    }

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
            assert_eq!(guest.enter(true).unwrap().snapshot.revision, 0);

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
            assert_eq!(saved.library.snapshot.revision, 1);
        }
        {
            let guest = Guest::new(path.clone());
            assert!(guest.active().unwrap());
            assert_eq!(guest.enter(false).unwrap().snapshot.tracks.len(), 1);
            guest.leave().unwrap();
        }
        {
            let guest = Guest::new(path.clone());
            assert!(!guest.active().unwrap());
            assert_eq!(
                guest.enter(false).unwrap().snapshot.tracks[0].title,
                "Guest track"
            );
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
            assert_eq!(stale.library.snapshot.tracks.len(), 1);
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
            assert!(removed.library.snapshot.tracks.is_empty());
        }
        std::fs::remove_file(path).unwrap();
    }
}
