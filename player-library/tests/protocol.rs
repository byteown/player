use player_library::v1::{Change, MAX_CHANGES, Service, Snapshot, Track, Update};
use serde_json::{from_value, json, to_value};

fn track() -> Track {
    Track {
        service: Service::YandexMusic,
        track_id: "71263:419460".into(),
        title: "Трек".into(),
        artist: String::new(),
    }
}

#[test]
fn v1_matches_existing_json_and_sqlite_service_names() {
    for (name, service) in [
        ("spotify", Service::Spotify),
        ("yandex_music", Service::YandexMusic),
        ("youtube", Service::YouTube),
    ] {
        assert_eq!(Service::parse(name), Some(service));
        assert_eq!(service.as_str(), name);
        let row = json!({"service": name, "track_id":"track_1", "title":"Трек", "artist":""});
        let snapshot = json!({"revision": 12, "tracks":[row]});
        let parsed: Snapshot = from_value(snapshot.clone()).unwrap();
        assert_eq!(parsed.tracks[0].service, service);
        assert_eq!(to_value(parsed).unwrap(), snapshot);
        let request = json!({"base_revision":12,"changes":[
            {"op":"like","track":row},
            {"op":"unlike","service":name,"track_id":"abc-2"},
        ]});
        let update: Update = from_value(request.clone()).unwrap();
        assert!(update.is_valid());
        assert_eq!(to_value(update).unwrap(), request);
    }
    assert!(Service::parse("unknown").is_none());
}

#[test]
fn rejects_invalid_mutations_and_preserves_opaque_ids() {
    let mut batch = Update {
        base_revision: 0,
        changes: vec![Change::Like { track: track() }; MAX_CHANGES],
    };
    assert!(batch.is_valid());
    batch.changes.push(Change::Unlike {
        service: Service::Spotify,
        track_id: "old".into(),
    });
    assert!(!batch.is_valid());
    batch.changes.clear();
    assert!(!batch.is_valid());
    batch.changes.push(Change::Like { track: track() });
    batch.base_revision = -1;
    assert!(!batch.is_valid());
    for id in ["", "a/b", "invalid id", &"x".repeat(129)] {
        assert!(
            !Change::Unlike {
                service: Service::YouTube,
                track_id: id.into()
            }
            .is_valid()
        );
        assert!(
            !Track {
                track_id: id.into(),
                ..track()
            }
            .is_valid()
        );
    }
    assert!(
        !Track {
            title: "   ".into(),
            ..track()
        }
        .is_valid()
    );
    assert!(
        !Track {
            artist: "ы".repeat(513),
            ..track()
        }
        .is_valid()
    );
    assert!(
        Track {
            title: "ы".repeat(512),
            ..track()
        }
        .is_valid()
    );
    let unexpected = json!({"base_revision":0, "changes":[{"op":"unlike","service":"youtube","track_id":"a","account_id":7}]});
    assert!(from_value::<Update>(unexpected).is_err());
}
