use super::*;
use crate::{auth, tests::TestDatabase};
use player_library::{SourceId, v1::Update};

#[test]
fn legacy_sessions_and_likes_survive_migration_and_reopen() {
    let path = std::env::temp_dir().join(format!(
        "player-migrate-{}.sqlite3",
        auth::new_token().unwrap()
    ));
    let file = TestDatabase(path);
    let digest = [7; 32];
    {
        let db = Connection::open(&file.0).unwrap();
        db.execute_batch(include_str!("../schema/001_original.sql"))
            .unwrap();
        db.execute_batch(
            "INSERT INTO accounts VALUES (1, 'listener', 'test-hash', 8);
             INSERT INTO accounts VALUES (2, 'other', 'test-hash', 4);
             INSERT INTO likes VALUES (1, 'youtube', 'abc-1', 'Первый', '');
             INSERT INTO likes VALUES (1, 'yandex_music', '2:3', 'Второй', 'Исполнитель');
             INSERT INTO likes VALUES (2, 'spotify', 'private', 'Another account', '');",
        )
        .unwrap();
        insert_session(&db, 1, &digest).unwrap();
    }
    for _ in 0..2 {
        let mut store = Store::open(&file.0).unwrap();
        assert_eq!(
            store
                .0
                .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            3
        );
        let legacy = store.snapshot(&digest).unwrap().unwrap();
        assert_eq!(legacy.revision, 8);
        assert_eq!(
            legacy
                .tracks
                .iter()
                .map(|t| t.title.as_str())
                .collect::<Vec<_>>(),
            ["Первый", "Второй"]
        );
        let migrated = store.library(&digest).unwrap().unwrap();
        assert_eq!(migrated.revision, 8);
        assert!(migrated.is_valid());
        assert_eq!(migrated.entries.len(), 2);
        assert!(migrated.entries.iter().all(|e| e.own && !e.imported));
        assert_eq!(
            migrated.entries[1].track.source,
            SourceId::Remote {
                service: Service::YandexMusic,
                track_id: "2:3".into()
            }
        );
        assert_eq!(migrated.entries[1].track.metadata.artists, ["Исполнитель"]);
        assert!(store.library(&[8; 32]).unwrap().is_none());
    }
}

#[test]
fn removing_and_restoring_own_like_preserves_imported_metadata() {
    let file = TestDatabase(std::env::temp_dir().join(format!(
        "player-import-{}.sqlite3",
        auth::new_token().unwrap()
    )));
    let mut store = Store::open(&file.0).unwrap();
    let digest = [9; 32];
    store.create_account("listener", "test-hash").unwrap();
    store.create_session(1, &digest).unwrap();
    store.0.execute_batch(
        r#"INSERT INTO library_connections VALUES (1, 'spotify', 'someone', 'My Spotify', 1);
           INSERT INTO library_settings VALUES (1, '{"sort":"artist"}');
           INSERT INTO likes (account_id,service,track_id,title,artist,metadata,own,imported)
            VALUES (1, 'spotify', 'song', 'Track', 'Artist', '{"title":"Track","artists":["Artist"],"duration_ms":90000}', 1, 1);"#,
    ).unwrap();
    let remove = Change::Unlike {
        service: Service::Spotify,
        track_id: "song".into(),
    };
    assert!(matches!(
        store
            .update(
                &digest,
                Update {
                    base_revision: 0,
                    changes: vec![remove.clone()]
                },
                None,
            )
            .unwrap(),
        Updated::Applied(1)
    ));
    assert!(matches!(
        store
            .update(
                &digest,
                Update {
                    base_revision: 1,
                    changes: vec![remove]
                },
                None,
            )
            .unwrap(),
        Updated::Applied(1)
    ));
    assert!(store.snapshot(&digest).unwrap().unwrap().tracks.is_empty());
    let library = store.library(&digest).unwrap().unwrap();
    assert!(library.entries[0].imported);
    assert!(!library.entries[0].own);
    assert_eq!(library.settings.sort, player_library::Sort::Artist);
    let like = Change::Like {
        track: Track {
            service: Service::Spotify,
            track_id: "song".into(),
            title: "Changed".into(),
            artist: "".into(),
        },
    };
    assert!(matches!(
        store
            .update(
                &digest,
                Update {
                    base_revision: 1,
                    changes: vec![like]
                },
                None,
            )
            .unwrap(),
        Updated::Applied(2)
    ));
    let library = store.library(&digest).unwrap().unwrap();
    assert!(library.is_valid() && library.entries[0].own && library.entries[0].imported);
    assert_eq!(library.entries[0].track.metadata.duration_ms, Some(90_000));
    assert_eq!(
        store.snapshot(&digest).unwrap().unwrap().tracks[0].title,
        "Track"
    );
}
