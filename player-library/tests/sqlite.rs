#![cfg(feature = "sqlite")]

use player_library::sqlite::migrate;
use rusqlite::Connection;

#[test]
fn a_failed_upgrade_rolls_back_ddl_and_version() {
    let mut db = Connection::open_in_memory().unwrap();
    migrate(
        &mut db,
        &["CREATE TABLE old (id INTEGER); INSERT INTO old VALUES (7);"],
    )
    .unwrap();
    let migrations = [
        "",
        "ALTER TABLE old ADD COLUMN new TEXT; SELECT broken from nowhere",
    ];
    assert!(migrate(&mut db, &migrations).is_err());
    let version = db
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .unwrap();
    assert_eq!(version, 1);
    let row = db
        .query_row("SELECT id FROM old", [], |r| r.get::<_, i64>(0))
        .unwrap();
    assert_eq!(row, 7);
    assert!(db.prepare("SELECT new FROM old").is_err());
    assert!(migrate(&mut db, &[]).is_err());
}
