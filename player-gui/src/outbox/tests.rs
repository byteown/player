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
        revision: 1,
        tracks: vec![],
    };
    for scope in [mine, other] {
        cache.save_snapshot(scope, &old).unwrap();
    }
    cache
        .queue(
            mine,
            &Change::Like {
                track: Track {
                    service: Service::YouTube,
                    track_id: "video".into(),
                    title: "Song".into(),
                    artist: "".into(),
                },
            },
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
    let latest = Snapshot {
        revision: 4,
        tracks: cache.project(mine).unwrap().unwrap().0.tracks,
    };
    cache.acknowledge(mine, &next.key, &latest).unwrap();
    cache.save_snapshot(mine, &old).unwrap();
    assert_eq!(cache.project(mine).unwrap().unwrap(), (latest, 0));
}
