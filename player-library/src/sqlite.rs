use rusqlite::{Connection, Error, Row, TransactionBehavior, types::Type};
use serde::de::DeserializeOwned;

use crate::{Entry, Metadata, SourceId, Track};

/// Version zero is the shipped database layout. Both baseline creation and
/// upgrades run in a single transaction, serialized across app instances.
pub fn migrate(db: &mut Connection, migrations: &[&str]) -> rusqlite::Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = tx.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))? as usize;
    let Some(pending) = migrations.get(version..) else {
        return Err(Error::InvalidQuery);
    };
    for (offset, migration) in pending.iter().enumerate() {
        tx.execute_batch(migration)?;
        let next = i32::try_from(version + offset + 1).map_err(|_| Error::InvalidQuery)?;
        tx.pragma_update(None, "user_version", next)?;
    }
    tx.commit()
}

/// Column order is (service, track_id, title, artist, metadata, own, imported).
/// Legacy rows have NULL metadata, so their original strings remain readable.
pub fn read_entry(row: &Row<'_>) -> rusqlite::Result<Entry> {
    let service: String = row.get(0)?;
    let raw_id: String = row.get(1)?;
    let source = SourceId::from_storage(&service, raw_id).ok_or(Error::InvalidColumnType(
        1,
        "track_id".into(),
        Type::Text,
    ))?;
    let metadata = match row.get::<_, Option<String>>(4)? {
        Some(json) => read_json(4, &json)?,
        None => {
            let artist: String = row.get(3)?;
            Metadata {
                title: row.get(2)?,
                artists: if artist.trim().is_empty() {
                    vec![]
                } else {
                    vec![artist]
                },
                ..Metadata::default()
            }
        }
    };
    Ok(Entry {
        track: Track { source, metadata },
        own: row.get(5)?,
        imported: row.get(6)?,
    })
}

pub fn read_json<T: DeserializeOwned>(column: usize, value: &str) -> rusqlite::Result<T> {
    serde_json::from_str(value)
        .map_err(|error| Error::FromSqlConversionFailure(column, Type::Text, Box::new(error)))
}
