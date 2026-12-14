use player_library::{
    ConnectionInfo, Entry, Library, Metadata,
    Service::{self, *},
    SourceId, Track, group_recordings, same_recording, v1,
};
use serde_json::{from_str, json, to_string};

fn entry(service: Service, id: &str) -> Entry {
    Entry {
        track: Track {
            source: SourceId::Remote {
                service,
                track_id: id.into(),
            },
            metadata: Metadata {
                title: "Тишина".into(),
                artists: vec!["Мой артист".into()],
                duration_ms: Some(200_000),
                ..Metadata::default()
            },
        },
        own: false,
        imported: true,
    }
}

fn connection(service: Service) -> ConnectionInfo {
    ConnectionInfo {
        service,
        account_id: "account1".into(),
        display_name: "Моя музыка".into(),
        last_sync_at: Some(1_750_000_000),
    }
}

#[test]
fn three_services_and_a_file_keep_all_origins_in_stable_order() {
    let a = entry(Spotify, "a");
    let mut b = entry(YouTube, "b");
    b.track.metadata.title = "  ТИШИНА ".into();
    b.track.metadata.artists = vec!["Мой   артист ".into()];
    b.track.metadata.duration_ms = Some(199_023);
    let mut c = entry(YandexMusic, "c");
    c.own = true;
    let mut file = c.clone();
    file.track.source = SourceId::Local {
        fingerprint: "ab".repeat(32),
    };
    file.imported = false;
    let mut other = entry(YouTube, "separate");
    other.track.metadata.title = "Другая запись".into();
    let library = Library {
        entries: vec![a.clone(), other.clone(), b.clone(), c.clone(), file.clone()],
        connections: vec![
            connection(Spotify),
            connection(YouTube),
            connection(YandexMusic),
        ],
        ..Library::default()
    };
    assert!(library.is_valid());
    let serialized = to_string(&library).unwrap();
    assert_eq!(from_str::<Library>(&serialized).unwrap(), library);
    let groups = group_recordings(library.entries);
    assert_eq!(groups.len(), 2);
    assert!(groups[0].own());
    assert_eq!(groups[0].sources, [a, b, c, file]);
    assert!(!groups[1].own());
    assert_eq!(groups[1].sources, [other]);
}

#[test]
fn isrc_does_not_override_another_version_artist_or_duration() {
    let mut a = entry(Spotify, "a");
    let mut b = entry(YandexMusic, "b");
    a.track.metadata.isrc = Some("USAAA2400123".into());
    b.track.metadata.isrc = Some("usaaa2400123".into());
    b.track.metadata.duration_ms = None;
    assert!(same_recording(&a.track, &b.track));
    for variant in [
        "Live",
        "Remix",
        "Acoustic",
        "Cover",
        "Radio Edit",
        "Alternative",
    ] {
        let mut alternate = b.clone();
        alternate.track.metadata.version = Some(variant.into());
        assert!(!same_recording(&a.track, &alternate.track));
        alternate.track.metadata.version = None;
        alternate
            .track
            .metadata
            .title
            .push_str(&format!(" ({variant})"));
        assert!(!same_recording(&a.track, &alternate.track));
    }
    let mut cover = b.clone();
    cover.track.metadata.artists = vec!["Кавер-группа".into()];
    assert!(!same_recording(&a.track, &cover.track));
    b.track.metadata.duration_ms = Some(203_000);
    assert!(!same_recording(&a.track, &b.track));
    b.track.metadata.duration_ms = a.track.metadata.duration_ms;
    b.track.metadata.isrc = Some("USAAA2400124".into());
    assert!(!same_recording(&a.track, &b.track));
    assert_eq!(group_recordings(vec![a, b]).len(), 2);
}

#[test]
fn avoids_ambiguous_chains_and_disambiguates_by_isrc() {
    let mut a = entry(Spotify, "a");
    let mut b = entry(YandexMusic, "b");
    let mut c = entry(YouTube, "c");
    b.track.metadata.duration_ms = Some(200_800);
    c.track.metadata.duration_ms = Some(201_600);
    assert!(same_recording(&a.track, &b.track));
    assert!(same_recording(&b.track, &c.track));
    assert!(!same_recording(&a.track, &c.track));
    for candidates in [
        vec![a.clone(), b.clone(), c.clone()],
        vec![b.clone(), c.clone(), a.clone()],
        vec![c.clone(), a.clone(), b.clone()],
    ] {
        assert_eq!(group_recordings(candidates).len(), 3);
    }
    a.track.metadata.isrc = Some("USAAA2400123".into());
    c.track.metadata.isrc = a.track.metadata.isrc.clone();
    let result = group_recordings(vec![a.clone(), b.clone(), c.clone()]);
    assert_eq!(result.len(), 2);
    assert_eq!(result[0].sources, [a, c]);
    assert_eq!(result[1].sources, [b]);
}

#[test]
fn weak_evidence_keeps_separate_rows() {
    let mut a = entry(Spotify, "a");
    let mut b = entry(YouTube, "b");
    let same_service = entry(Spotify, "c");
    assert!(!same_recording(&a.track, &same_service.track));
    b.track.metadata.artists.clear();
    assert!(!same_recording(&a.track, &b.track));
    b.track.metadata.artists = a.track.metadata.artists.clone();
    b.track.metadata.duration_ms = None;
    assert!(!same_recording(&a.track, &b.track));
    b.track.metadata.duration_ms = a.track.metadata.duration_ms;
    a.track.metadata.album = Some("Album".into());
    b.track.metadata.album = Some("In Concert".into());
    assert!(!same_recording(&a.track, &b.track));
    let old: Track = v1::Track {
        service: Spotify,
        track_id: "a".into(),
        title: "Edited".into(),
        artist: "".into(),
    }
    .into();
    assert!(same_recording(&a.track, &old));
    assert!(!same_recording(&b.track, &old));
}

#[test]
fn rejects_unsafe_covers_and_local_paths() {
    let mut meta = entry(Spotify, "a").track.metadata;
    for bad in [
        "http://i.scdn.co/image",
        "https://i.scdn.co.example.org/x",
        "https://i.scdn.co@127.0.0.1/x",
        "file:///tmp/cover",
        "https://user@i.ytimg.com/x",
        "https://i.scdn.co/x?token=secret",
        "https://i.ytimg.com:8000/x",
        "data:image/svg+xml,x",
    ] {
        meta.cover_url = Some(bad.into());
        assert!(!meta.is_valid(), "{bad}");
    }
    meta.cover_url = Some("https://i.scdn.co/image/abc".into());
    assert!(meta.is_valid());
    for bad in ["USAA2400123", "12AAA2400123", "USAAA24O0123", "не код"] {
        meta.isrc = Some(bad.into());
        assert!(!meta.is_valid());
    }
    assert!(SourceId::from_storage("local", "D:/Music/track.mp3".into()).is_none());
    let path = json!({"kind":"local","fingerprint":"aa".repeat(32),"path":"C:/music.aac"});
    assert!(serde_json::from_value::<SourceId>(path).is_err());
    let mut local = entry(Spotify, "a");
    local.track.source = SourceId::Local {
        fingerprint: "ab".repeat(32),
    };
    assert!(!local.is_valid());
}

#[test]
fn imported_rows_require_one_matching_connection_and_unique_sources() {
    let item = entry(YouTube, "id");
    let mut library = Library {
        entries: vec![item.clone()],
        ..Library::default()
    };
    assert!(!library.is_valid());
    library.connections.push(connection(Spotify));
    assert!(!library.is_valid());
    library.connections.push(connection(YouTube));
    assert!(library.is_valid());
    library.connections.push(connection(YouTube));
    assert!(!library.is_valid());
    library.connections.pop();
    library.entries.push(item);
    assert!(!library.is_valid());
}
