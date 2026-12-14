use axum::{
    body::{Body, to_bytes},
    http::{Method, Request},
};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;

#[tokio::test]
async fn registers_one_account_and_issues_its_first_session() {
    let database = TestDatabase(env::temp_dir().join(format!(
        "player-registration-{}.sqlite3",
        auth::new_token().unwrap()
    )));
    let app = database.router();
    let password = "the first registration password";
    let other_password = "a different registration password";

    for (login, password) in [("bad login", password), ("listener", "short")] {
        let response = register_account(&app, login, password).await;
        assert_eq!(response.0, StatusCode::BAD_REQUEST);
        assert!(response.1.get("token").is_none());
    }

    let (first, second) = tokio::join!(
        register_account(&app, "Listener", password),
        register_account(&app, "listener", other_password),
    );
    let (created, duplicate, accepted_password, rejected_password) =
        if first.0 == StatusCode::CREATED {
            (first, second, password, other_password)
        } else {
            (second, first, other_password, password)
        };
    assert_eq!(created.0, StatusCode::CREATED);
    assert!(created.1["expires_at"].is_i64());
    assert_eq!(duplicate.0, StatusCode::CONFLICT);
    assert!(duplicate.1.get("token").is_none());
    let first_session = created.1["token"].as_str().unwrap();
    assert_eq!(
        library(&app, first_session).await,
        json!({ "revision": 0, "tracks": [] })
    );

    let other_device = sign_in(&app, "LISTENER", accepted_password).await;
    assert_ne!(other_device, first_session);
    assert_eq!(
        library(&app, &other_device).await,
        library(&app, first_session).await
    );
    let response = request(
        &app,
        Method::POST,
        "/v1/session",
        None,
        Some(json!({ "login": "listener", "password": rejected_password })),
    )
    .await;
    assert_eq!(response.0, StatusCode::UNAUTHORIZED);
}

async fn register_account(app: &Router, login: &str, password: &str) -> (StatusCode, Value) {
    request(
        app,
        Method::POST,
        "/v1/accounts",
        None,
        Some(json!({ "login": login, "password": password })),
    )
    .await
}

#[tokio::test]
async fn synchronizes_two_devices_and_isolates_accounts() {
    let path = env::temp_dir().join(format!(
        "player-test-{}.sqlite3",
        auth::new_token().unwrap()
    ));
    let database = TestDatabase(path);
    let store = Store::open(&database.0).unwrap();
    let password = "the first test password";
    let other_password = "a different test password";
    assert!(
        store
            .create_account("listener", &auth::hash_password(password).unwrap())
            .unwrap()
    );
    assert!(
        store
            .create_account("another", &auth::hash_password(other_password).unwrap())
            .unwrap()
    );
    drop(store);

    let app = database.router();
    let (status, _) = request(
        &app,
        Method::POST,
        "/v1/session",
        None,
        Some(json!({ "login": "listener", "password": "incorrect" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let desktop = sign_in(&app, "Listener", password).await;
    let phone = sign_in(&app, "listener", password).await;
    let other = sign_in(&app, "another", other_password).await;
    assert_ne!(desktop, phone);
    assert_eq!(
        library(&app, &phone).await,
        json!({ "revision": 0, "tracks": [] })
    );

    let first = liked("spotify", "track1");
    let second = liked("youtube", "track2");
    let (desktop_update, phone_update) = tokio::join!(
        changes(&app, &desktop, 0, json!([first.clone()])),
        changes(&app, &phone, 0, json!([second.clone()])),
    );
    let (winning, stale, pending) = if desktop_update.0 == StatusCode::OK {
        (desktop_update, phone_update, second)
    } else {
        (phone_update, desktop_update, first)
    };
    assert_eq!(winning, (StatusCode::OK, json!({ "revision": 1 })));
    assert_eq!(stale, (StatusCode::CONFLICT, json!({ "revision": 1 })));
    let current = library(&app, &phone).await;
    assert_eq!(current["tracks"].as_array().unwrap().len(), 1);
    assert_eq!(
        changes(&app, &phone, 1, json!([pending.clone()])).await,
        (StatusCode::OK, json!({ "revision": 2 }))
    );
    assert_eq!(
        changes(&app, &phone, 2, json!([pending])).await,
        (StatusCode::OK, json!({ "revision": 2 }))
    );
    let before_restart = library(&app, &desktop).await;
    assert_eq!(before_restart["tracks"].as_array().unwrap().len(), 2);
    let (status, expanded) = request(&app, Method::GET, "/v2/likes", Some(&desktop), None).await;
    assert_eq!(status, StatusCode::OK);
    let expanded: player_library::Library = serde_json::from_value(expanded).unwrap();
    assert!(expanded.is_valid());
    assert_eq!(expanded.revision, 2);
    assert_eq!(expanded.entries.len(), 2);
    let (status, isolated) = request(&app, Method::GET, "/v2/likes", Some(&other), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(isolated["entries"], json!([]));
    assert_eq!(
        request(&app, Method::GET, "/v2/likes", None, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        library(&app, &other).await,
        json!({ "revision": 0, "tracks": [] })
    );

    drop(app);
    let app = database.router();
    assert_eq!(library(&app, &phone).await, before_restart);
    assert_eq!(
        changes(
            &app,
            &desktop,
            2,
            json!([{ "op": "unlike", "service": "spotify", "track_id": "track1" }])
        )
        .await,
        (StatusCode::OK, json!({ "revision": 3 }))
    );
    assert_eq!(
        library(&app, &phone).await["tracks"][0]["track_id"],
        "track2"
    );
    assert_eq!(
        request(&app, Method::DELETE, "/v1/session", Some(&desktop), None)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        request(&app, Method::GET, "/v1/likes", Some(&desktop), None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(library(&app, &phone).await["revision"], 3);
}

fn liked(service: &str, track_id: &str) -> Value {
    json!({
        "op": "like",
        "track": {"service": service, "track_id": track_id, "title": "Song", "artist": "Artist"}
    })
}

async fn sign_in(app: &Router, login: &str, password: &str) -> String {
    let (status, response) = request(
        app,
        Method::POST,
        "/v1/session",
        None,
        Some(json!({ "login": login, "password": password })),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert!(response["expires_at"].is_i64());
    response["token"].as_str().unwrap().to_owned()
}

async fn library(app: &Router, token: &str) -> Value {
    let (status, response) = request(app, Method::GET, "/v1/likes", Some(token), None).await;

    assert_eq!(status, StatusCode::OK);
    response
}

async fn changes(
    app: &Router,
    token: &str,
    base_revision: i64,
    changes: Value,
) -> (StatusCode, Value) {
    request(
        app,
        Method::POST,
        "/v1/likes/changes",
        Some(token),
        Some(json!({
            "base_revision": base_revision,
            "changes": changes,
        })),
    )
    .await
}

async fn request(
    app: &Router,
    method: Method,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    send(app, method, path, token, body, None).await
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
    key: Option<&str>,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(key) = key {
        request = request.header("idempotency-key", key);
    }
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let body = if let Some(body) = body {
        request = request.header(header::CONTENT_TYPE, "application/json");
        Body::from(body.to_string())
    } else {
        Body::empty()
    };
    let response = app
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let status = response.status();
    let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

pub(crate) struct TestDatabase(pub(crate) PathBuf);

#[tokio::test]
async fn full_provider_import_replaces_only_its_own_likes() {
    let file = TestDatabase(env::temp_dir().join(format!(
        "player-import-http-{}.sqlite3",
        auth::new_token().unwrap()
    )));
    let mut store = Store::open(&file.0).unwrap();
    let token = "f".repeat(64);
    store.create_account("listener", "test-hash").unwrap();
    store
        .create_session(1, &auth::token_digest(&token).unwrap())
        .unwrap();
    drop(store);
    let app = file.router();
    assert_eq!(
        changes(
            &app,
            &token,
            0,
            json!([liked("spotify", "own"), liked("youtube", "another")])
        )
        .await
        .0,
        StatusCode::OK
    );
    let remote = |id, service| {
        json!({"source":{"kind":"remote","service":service,"track_id":id},
        "metadata":{"title":"Imported","artists":["Artist"],"duration_ms":123000}})
    };
    let data = |revision, tracks| {
        json!({"base_revision":revision,
        "connection":{"service":"spotify","account_id":"spotify-account","display_name":"Listener","last_sync_at":null},
        "tracks":tracks})
    };
    let put =
        |body| async { request(&app, Method::PUT, "/v2/imports", Some(&token), Some(body)).await };
    let first = json!([remote("own", "spotify"), remote("imported", "spotify")]);
    assert_eq!(
        put(data(1, first.clone())).await,
        (StatusCode::OK, json!({"revision":2}))
    );
    assert_eq!(
        put(data(2, first)).await,
        (StatusCode::OK, json!({"revision":2}))
    );
    assert_eq!(
        put(data(2, json!([remote("wrong", "youtube")]))).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(put(data(1, json!([]))).await.0, StatusCode::CONFLICT);
    let (_, kept) = request(&app, Method::GET, "/v2/likes", Some(&token), None).await;
    assert_eq!(kept["entries"].as_array().unwrap().len(), 3);
    let (_, synced) = request(&app, Method::GET, "/v2/sync", Some(&token), None).await;
    assert_eq!(synced["revision"], kept["revision"]);
    assert_eq!(
        synced["details"],
        serde_json::Value::Array(
            kept["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["track"].clone())
                .collect()
        )
    );
    assert_eq!(
        put(data(2, json!([]))).await,
        (StatusCode::OK, json!({"revision":3}))
    );
    let (_, kept) = request(&app, Method::GET, "/v2/likes", Some(&token), None).await;
    assert_eq!(kept["entries"].as_array().unwrap().len(), 2);
    assert!(
        kept["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["own"] == true && row["imported"] == false)
    );
    assert_eq!(
        request(
            &app,
            Method::DELETE,
            "/v2/imports/spotify",
            Some(&token),
            None
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, empty_connection) = request(&app, Method::GET, "/v2/likes", Some(&token), None).await;
    assert_eq!(empty_connection["connections"], json!([]));
    assert_eq!(empty_connection["entries"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn replays_committed_changes_after_lost_reply_and_reopen() {
    let file = TestDatabase(env::temp_dir().join(format!(
        "player-receipt-{}.sqlite3",
        auth::new_token().unwrap()
    )));
    let mut store = Store::open(&file.0).unwrap();
    let desktop = "a".repeat(64);
    let other = "b".repeat(64);
    for (id, login, token) in [(1, "listener", &desktop), (2, "other", &other)] {
        store.create_account(login, "test-hash").unwrap();
        store
            .create_session(id, &auth::token_digest(token).unwrap())
            .unwrap();
    }
    drop(store);
    let app = file.router();
    let key = "1234567890abcdef".repeat(2);
    let like = json!({"base_revision":0,"changes":[liked("spotify","track1")]});
    let unlike = json!([{"op":"unlike","service":"spotify","track_id":"track1"}]);
    let apply = |body: Value| async {
        send(
            &app,
            Method::POST,
            "/v2/likes/changes",
            Some(&desktop),
            Some(body),
            Some(&key),
        )
        .await
    };
    assert_eq!(
        apply(like.clone()).await,
        (StatusCode::OK, json!({"revision":1}))
    );
    assert_eq!(changes(&app, &desktop, 1, unlike).await.0, StatusCode::OK);
    drop(app);
    let app = file.router();
    assert_eq!(
        send(
            &app,
            Method::POST,
            "/v2/likes/changes",
            Some(&desktop),
            Some(like.clone()),
            Some(&key)
        )
        .await,
        (StatusCode::OK, json!({"revision":1}))
    );
    assert_eq!(
        library(&app, &desktop).await,
        json!({"revision":2,"tracks":[]})
    );
    let different = json!({"base_revision":2,"changes":[liked("spotify","different")]});
    assert_eq!(
        send(
            &app,
            Method::POST,
            "/v2/likes/changes",
            Some(&desktop),
            Some(different),
            Some(&key)
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(
            &app,
            Method::POST,
            "/v2/likes/changes",
            Some(&other),
            Some(like.clone()),
            Some("invalid")
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Method::POST,
            "/v2/likes/changes",
            Some(&other),
            Some(like),
            Some(&key)
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(library(&app, &other).await["revision"], 1);
}

#[tokio::test]
async fn sorting_syncs_to_the_same_account_without_affecting_other_accounts() {
    let file = TestDatabase(env::temp_dir().join(format!(
        "player-settings-{}.sqlite3",
        auth::new_token().unwrap()
    )));
    let mut store = Store::open(&file.0).unwrap();
    let desktop = "c".repeat(64);
    let phone = "d".repeat(64);
    let other = "e".repeat(64);
    store.create_account("listener", "test-hash").unwrap();
    store.create_account("other", "test-hash").unwrap();
    for (id, token) in [(1, &desktop), (1, &phone), (2, &other)] {
        store
            .create_session(id, &auth::token_digest(token).unwrap())
            .unwrap();
    }
    drop(store);
    let app = file.router();
    let payload = json!({"base_revision":0,"changes":[{"sort":"title"}]});
    assert_eq!(
        request(
            &app,
            Method::POST,
            "/v1/likes/changes",
            Some(&desktop),
            Some(payload.clone())
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        request(
            &app,
            Method::POST,
            "/v2/likes/changes",
            Some(&desktop),
            Some(payload)
        )
        .await,
        (StatusCode::OK, json!({"revision":1}))
    );
    drop(app);
    let app = file.router();
    let (status, synced) = request(&app, Method::GET, "/v2/sync", Some(&phone), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(synced["settings"]["sort"], "title");
    assert_eq!(synced["revision"], 1);
    for (token, revision, expected) in [
        (&phone, "1", StatusCode::NO_CONTENT),
        (&phone, "0", StatusCode::OK),
        (&phone, "invalid", StatusCode::OK),
        (&other, "1", StatusCode::OK),
        (&"z".repeat(64), "1", StatusCode::UNAUTHORIZED),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::get("/v2/sync")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header("x-player-revision", revision)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        if expected == StatusCode::NO_CONTENT {
            assert!(to_bytes(response.into_body(), 0).await.unwrap().is_empty());
        }
    }
    let (_, private) = request(&app, Method::GET, "/v2/sync", Some(&other), None).await;
    assert_eq!(private["settings"]["sort"], "newest");
    let invalid = json!({"base_revision":1,"changes":[{"sort":"unexpected"}]});
    assert_eq!(
        request(
            &app,
            Method::POST,
            "/v2/likes/changes",
            Some(&phone),
            Some(invalid)
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let unchanged = json!({"base_revision":1,"changes":[{"sort":"title"}]});
    assert_eq!(
        request(
            &app,
            Method::POST,
            "/v2/likes/changes",
            Some(&phone),
            Some(unchanged)
        )
        .await,
        (StatusCode::OK, json!({"revision":1}))
    );
}

impl TestDatabase {
    fn router(&self) -> Router {
        routes(Arc::new(App {
            store: Mutex::new(Store::open(&self.0).unwrap()),
            password_slots: Arc::new(Semaphore::new(4)),
            dummy_hash: auth::hash_password("test-only unused dummy password").unwrap(),
        }))
    }
}

impl Drop for TestDatabase {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
