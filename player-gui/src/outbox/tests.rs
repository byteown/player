use super::*;
use player_library::v1::{Service, Track};

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn isolated_intents_survive_reopen_and_rebase_only_after_conflict() {
    let path = Fixture(std::env::temp_dir().join(format!(
        "player-outbox-{}-{}.sqlite3",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    )));
    let cache = Outbox::new(path.0.clone());
    let mine = "https://example.test/\nlistener";
    let other = "https://example.test/\nother";
    let old = Snapshot {
        library: v1::Snapshot {
            revision: 1,
            tracks: vec![],
        },
        settings: Default::default(),
        imported: Vec::new(),
        details: Vec::new(),
    };
    for scope in [mine, other] {
        cache.save_snapshot(scope, &old).unwrap();
    }
    cache
        .queue(
            mine,
            &Change::Likes(v1::Change::Like {
                track: Track {
                    service: Service::YouTube,
                    track_id: "video".into(),
                    title: "Song".into(),
                    artist: "".into(),
                },
            }),
        )
        .unwrap();
    let first = cache.freeze_head(mine, 1).unwrap().unwrap();
    drop(cache);
    let cache = Outbox::new(path.0.clone());
    assert_eq!(cache.project(mine).unwrap().unwrap().1, 1);
    assert_eq!(cache.project(other).unwrap().unwrap(), (old.clone(), 0));
    let retry = cache.freeze_head(mine, 3).unwrap().unwrap();
    assert_eq!(first.key, retry.key);
    assert_eq!(first.update, retry.update);
    cache.rebase(mine, &retry.key).unwrap();
    let next = cache.freeze_head(mine, 3).unwrap().unwrap();
    assert_ne!(retry.key, next.key);
    assert_eq!(next.update.base_revision, 3);
    let mut latest = cache.project(mine).unwrap().unwrap().0;
    latest.library.revision = 4;
    cache.acknowledge(mine, &next.key, &latest).unwrap();
    cache.save_snapshot(mine, &old).unwrap();
    assert_eq!(cache.project(mine).unwrap().unwrap(), (latest, 0));
    cache
        .queue(
            mine,
            &Change::Sort(player_library::sync::SortChange {
                sort: player_library::Sort::Artist,
            }),
        )
        .unwrap();
    drop(cache);
    let cache = Outbox::new(path.0.clone());
    let (projected, pending) = cache.project(mine).unwrap().unwrap();
    assert_eq!(projected.settings.sort, player_library::Sort::Artist);
    assert_eq!(pending, 1);
    assert_ne!(
        cache.project(other).unwrap().unwrap().0.settings.sort,
        projected.settings.sort
    );
}

#[test]
fn hiding_is_local_scoped_atomic_and_reversible() {
    let path = Fixture(std::env::temp_dir().join(format!(
        "player-hidden-{}-{}.sqlite3",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    )));
    let cache = Outbox::new(path.0.clone());
    let a = SourceId::Remote {
        service: Service::Spotify,
        track_id: "one".into(),
    };
    let b = SourceId::Remote {
        service: Service::YouTube,
        track_id: "two".into(),
    };
    let group = [a, b];
    cache.set_hidden("one", &group, true).unwrap();
    drop(cache);
    let cache = Outbox::new(path.0.clone());
    assert_eq!(cache.hidden("one").unwrap(), group);
    assert!(cache.hidden("two").unwrap().is_empty());
    assert!(
        cache
            .set_hidden(
                "one",
                &[
                    group[0].clone(),
                    SourceId::Local {
                        fingerprint: "".into()
                    }
                ],
                false
            )
            .is_err()
    );
    assert_eq!(cache.hidden("one").unwrap(), group);
    cache.set_hidden("one", &group, false).unwrap();
    assert!(cache.hidden("one").unwrap().is_empty());
    assert!(cache.freeze_head("one", 0).unwrap().is_none());
}
