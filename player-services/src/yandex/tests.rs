use super::*;
use serde_json::json;

#[test]
fn parses_track_ids_and_exact_version_metadata() {
    let source = json!({
        "id": 123,
        "title":"Запись",
        "version":"Remix",
        "coverUri":"avatars.yandex.net/get-music-content/42/%%",
        "artists":[{"name":"Исполнитель"}],
        "albums":[{"title":"Альбом"}],
        "durationMs":179000
    });
    let (id, track) = serde_json::from_value::<YandexTrack>(source)
        .unwrap()
        .into_track()
        .unwrap();
    assert_eq!(id, "123");
    assert_eq!(track.metadata.version.as_deref(), Some("Remix"));
    assert_eq!(track.metadata.duration_ms, Some(179_000));
    assert_eq!(
        track.metadata.cover_url.as_deref(),
        Some("https://avatars.yandex.net/get-music-content/42/200x200")
    );
    assert_eq!(track.source.service(), Some(Service::YandexMusic));
    for raw in ["0", "-12", "bad", "2/3", "2:3", "12345678901234567"] {
        assert_eq!(
            Id::String(raw.into()).into_id(),
            Err(Error::InvalidResponse)
        );
    }
}

#[test]
fn keeps_source_ids_and_order_from_the_library_revision() {
    let payload: ResultBody<Likes> = serde_json::from_value(json!({"result":{"library":{
        "revision":75,"tracks":[{"id":"22","albumId":"44"},{"id":61}]
    }}}))
    .unwrap();
    assert_eq!(payload.result.library.revision, 75);
    let ids = payload
        .result
        .library
        .tracks
        .into_iter()
        .map(|row| row.id.into_id())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(ids, ["22", "61"]);
    assert!(serde_json::from_value::<ResultBody<Likes>>(json!({"result":{}})).is_err());
}
