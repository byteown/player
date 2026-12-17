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

#[test]
fn builds_default_authorize_url_and_parses_oauth_fragments() {
    struct NoStore;
    impl CredentialStore for NoStore {
        fn load(&self) -> std::io::Result<Option<Vec<u8>>> {
            Ok(None)
        }
        fn store(&self, _payload: &mut [u8]) -> std::io::Result<()> {
            Ok(())
        }
        fn clear(&self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let yandex = Yandex::new_default(Box::new(NoStore)).unwrap();
    let url = yandex.authorize_url();
    assert_eq!(url.scheme(), "https");
    assert_eq!(url.host_str(), Some("oauth.yandex.ru"));
    let params: std::collections::HashMap<_, _> = url.query_pairs().collect();
    assert_eq!(params["response_type"], "token");
    assert_eq!(params["client_id"], DEFAULT_CLIENT_ID);

    assert_eq!(
        parse_oauth_fragment("access_token=y0_test_token&token_type=bearer&expires_in=31536000")
            .unwrap(),
        Some(("y0_test_token".to_owned(), Some(31_536_000)))
    );
    assert_eq!(parse_oauth_fragment("foo=bar").unwrap(), None);
    assert_eq!(
        parse_oauth_fragment("error=access_denied"),
        Err(Error::Cancelled)
    );
    assert_eq!(
        parse_oauth_fragment("access_token=bad%20token"),
        Err(Error::InvalidResponse)
    );

    assert_eq!(
        parse_oauth_input("https://music.yandex.ru/#access_token=y0_url_tok&expires_in=7200")
            .unwrap(),
        ("y0_url_tok".to_owned(), Some(7200))
    );
    assert_eq!(
        parse_oauth_input("#access_token=y0_frag_tok").unwrap(),
        ("y0_frag_tok".to_owned(), None)
    );
    assert_eq!(
        parse_oauth_input("y0_bare_tok").unwrap(),
        ("y0_bare_tok".to_owned(), None)
    );
    assert_eq!(
        parse_oauth_input("https://music.yandex.ru/#error=access_denied"),
        Err(Error::Cancelled)
    );
    assert_eq!(
        parse_oauth_input("https://music.yandex.ru/"),
        Err(Error::AuthorizationRequired)
    );
    assert_eq!(parse_oauth_input("   "), Err(Error::AuthorizationRequired));
}

#[test]
fn uses_safe_album_art_when_track_cover_is_missing_or_invalid() {
    for cover in [
        json!(null),
        json!("https://evil.example/%%"),
        json!("avatars.yandex.net/x?secret=1"),
    ] {
        let raw = json!({"id": 42,"title":"Song","artists":[],"coverUri":cover,
            "albums":[{"title":"Test","coverUri":"https://avatars.mds.yandex.net/art/%%"}]});
        let (_, track) = serde_json::from_value::<YandexTrack>(raw)
            .unwrap()
            .into_track()
            .unwrap();
        assert_eq!(
            track.metadata.cover_url.as_deref(),
            Some("https://avatars.mds.yandex.net/art/200x200")
        );
    }
}

#[test]
fn normalizes_http_trailing_slash_uppercase_hosts_and_nested_covers() {
    for (raw, expected) in [
        (
            json!({"id": 1, "title": "A", "artists": [], "albums": [], "coverUri": "http://avatars.yandex.net/get-music-content/42/%%"}),
            Some("https://avatars.yandex.net/get-music-content/42/200x200"),
        ),
        (
            json!({"id": 2, "title": "B", "artists": [], "albums": [], "coverUri": "HTTPS://Avatars.Yandex.RU/get-music-content/42/"}),
            Some("https://avatars.yandex.ru/get-music-content/42/200x200"),
        ),
        (
            json!({"id": 3, "title": "C", "artists": [], "albums": [], "cover": {"uri": "//avatars.mds.yandex.ru/get-music-content/42/%%"}}),
            Some("https://avatars.mds.yandex.ru/get-music-content/42/200x200"),
        ),
        (
            json!({"id": 4, "title": "D", "artists": [], "albums": [], "coverUri": "https://avatars.yandex.net/get-music-content/42/200x200?secret=1"}),
            None,
        ),
    ] {
        let (_, track) = serde_json::from_value::<YandexTrack>(raw)
            .unwrap()
            .into_track()
            .unwrap();
        assert_eq!(track.metadata.cover_url.as_deref(), expected);
    }
}

#[test]
fn parses_string_cover_bare_paths_partial_albums_and_short_track_album_ids() {
    let payload: ResultBody<Likes> = serde_json::from_value(json!({"result":{"library":{
        "revision":12,"tracks":[{"id":"22","albumId":"44"},{"id":61}]
    }}}))
    .unwrap();
    assert_eq!(
        payload.result.library.tracks[0]
            .album_id
            .as_ref()
            .map(|id| match id {
                Id::String(s) => s.as_str(),
                _ => "",
            }),
        Some("44")
    );

    for (raw, expected) in [
        (
            json!({"id": 10, "title": "Str", "cover": "avatars.yandex.net/get-music-content/42/abc/%%"}),
            Some("https://avatars.yandex.net/get-music-content/42/abc/200x200"),
        ),
        (
            json!({"id": 11, "title": "Bare", "albums": [{"coverUri": "avatars.yandex.net/get-music-content/42/abc"}]}),
            Some("https://avatars.yandex.net/get-music-content/42/abc/200x200"),
        ),
        (
            json!({"id": 12, "title": "Subdomain", "coverUri": "https://cdn01.mds.yandex.net/get-music-content/42/abc/%%"}),
            Some("https://cdn01.mds.yandex.net/get-music-content/42/abc/200x200"),
        ),
    ] {
        let (_, track) = serde_json::from_value::<YandexTrack>(raw)
            .unwrap()
            .into_track()
            .unwrap();
        assert_eq!(track.metadata.cover_url.as_deref(), expected);
    }
}
