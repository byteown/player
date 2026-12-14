mod auth;
mod store;

#[cfg(test)]
mod tests;

use std::{
    env,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{
    net::TcpListener,
    sync::{OwnedSemaphorePermit, Semaphore},
};

use crate::store::{Store, Updated};
use player_library::{
    sync,
    v1::{Snapshot, Update},
};

struct App {
    store: Mutex<Store>,
    password_slots: Arc<Semaphore>,
    dummy_hash: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    login: String,
    password: String,
}

#[derive(Serialize)]
struct Session {
    token: String,
    expires_at: i64,
}

#[derive(Serialize)]
struct Revision {
    revision: i64,
}

type ApiError = (StatusCode, &'static str);

const UNAUTHORIZED: ApiError = (StatusCode::UNAUTHORIZED, "Invalid credentials or session");

#[tokio::main]
async fn main() -> Result<()> {
    let path = env::var_os("PLAYER_SERVER_DB")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("player-server.sqlite3"));
    let args: Vec<_> = env::args().skip(1).collect();

    match args.as_slice() {
        [command, login] if command == "create-user" => {
            let login = auth::normalize_login(login).context(
                "Login must contain 3 to 64 ASCII letters, digits, dots, underscores or hyphens",
            )?;
            let password = rpassword::prompt_password("Password: ")?;
            auth::validate_new_password(&password)?;
            ensure!(
                password == rpassword::prompt_password("Repeat password: ")?,
                "Passwords do not match"
            );
            let hash = auth::hash_password(&password)?;
            ensure!(
                Store::open(&path)?.create_account(&login, &hash)?,
                "Login already exists"
            );
            println!("Created account {login}");
        }
        [command] if command == "serve" => {
            let address: SocketAddr = env::var("PLAYER_SERVER_ADDR")
                .unwrap_or_else(|_| "127.0.0.1:8080".to_owned())
                .parse()
                .context("Invalid PLAYER_SERVER_ADDR")?;
            ensure!(address.ip().is_loopback(), "Use a loopback listen address");
            let listener = TcpListener::bind(address).await?;
            let app = Arc::new(App {
                store: Mutex::new(Store::open(&path)?),
                password_slots: Arc::new(Semaphore::new(4)),
                dummy_hash: auth::hash_password(&auth::new_token()?)?,
            });

            println!("Listening on {}", listener.local_addr()?);
            axum::serve(listener, routes(app))
                .with_graceful_shutdown(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await?;
        }
        _ => bail!("Usage: player-server serve | create-user <login>"),
    }

    Ok(())
}

fn routes(app: Arc<App>) -> Router {
    Router::new()
        .route("/health", get(|| async { StatusCode::NO_CONTENT }))
        .route(
            "/v1/accounts",
            post(register).layer(DefaultBodyLimit::max(4 * 1024)),
        )
        .route(
            "/v1/session",
            post(login)
                .delete(logout)
                .layer(DefaultBodyLimit::max(4 * 1024)),
        )
        .route("/v1/likes", get(snapshot))
        .route("/v2/likes", get(music_library))
        .route("/v2/sync", get(sync_snapshot))
        .route(
            "/v2/imports",
            put(import_library).layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route("/v2/imports/{service}", delete(disconnect_service))
        .route(
            "/v2/likes/changes",
            post(sync_likes).layer(DefaultBodyLimit::max(2 * 1024 * 1024)),
        )
        .route(
            "/v1/likes/changes",
            post(update_likes).layer(DefaultBodyLimit::max(2 * 1024 * 1024)),
        )
        .layer(middleware::map_response(
            |mut response: Response| async move {
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    header::HeaderValue::from_static("no-store"),
                );
                response
            },
        ))
        .with_state(app)
}

async fn register(
    State(app): State<Arc<App>>,
    Json(input): Json<Login>,
) -> Result<(StatusCode, Json<Session>), ApiError> {
    let login = auth::normalize_login(&input.login)
        .ok_or((StatusCode::BAD_REQUEST, "Invalid login format"))?;
    auth::validate_new_password(&input.password)
        .map_err(|_| (StatusCode::BAD_REQUEST, "Invalid password length"))?;
    let permit = app.password_slot()?;
    let hash = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        auth::hash_password(&input.password)
    })
    .await
    .map_err(internal_error)?
    .map_err(internal_error)?;
    let token = auth::new_token().map_err(internal_error)?;
    let digest = auth::token_digest(&token).expect("generated session token has a valid format");
    let expires_at = app
        .database(move |store| store.register(&login, &hash, &digest))
        .await?
        .ok_or((StatusCode::CONFLICT, "Could not register this login"))?;

    Ok((StatusCode::CREATED, Json(Session { token, expires_at })))
}

async fn login(
    State(app): State<Arc<App>>,
    Json(input): Json<Login>,
) -> Result<Json<Session>, ApiError> {
    let login = auth::normalize_login(&input.login).ok_or(UNAUTHORIZED)?;
    if !(1..=256).contains(&input.password.chars().count()) {
        return Err(UNAUTHORIZED);
    }
    let permit = app.password_slot()?;
    let credentials = app.database(move |store| store.credentials(&login)).await?;
    let account_id = credentials.as_ref().map(|(id, _)| *id);
    let hash = credentials.map_or_else(|| app.dummy_hash.clone(), |(_, hash)| hash);
    let matches = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        auth::verify_password(&input.password, &hash)
    })
    .await
    .map_err(internal_error)?
    .map_err(internal_error)?;
    let Some(account_id) = account_id.filter(|_| matches) else {
        return Err(UNAUTHORIZED);
    };

    let token = auth::new_token().map_err(internal_error)?;
    let digest = auth::token_digest(&token).expect("generated session token has a valid format");
    let expires_at = app
        .database(move |store| store.create_session(account_id, &digest))
        .await?;

    Ok(Json(Session { token, expires_at }))
}

async fn logout(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<StatusCode, ApiError> {
    let digest = bearer(&headers)?;
    app.database(move |store| store.delete_session(&digest))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn snapshot(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Result<Json<Snapshot>, ApiError> {
    let digest = bearer(&headers)?;
    app.database(move |store| store.snapshot(&digest))
        .await?
        .map(Json)
        .ok_or(UNAUTHORIZED)
}

async fn music_library(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Result<Json<player_library::Library>, ApiError> {
    let digest = bearer(&headers)?;
    app.database(move |store| store.library(&digest))
        .await?
        .map(Json)
        .ok_or(UNAUTHORIZED)
}

async fn update_likes(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(update): Json<Update>,
) -> Result<Response, ApiError> {
    apply_update(app, headers, update.into()).await
}

async fn sync_snapshot(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let digest = bearer(&headers)?;
    let revision = headers
        .get("x-player-revision")
        .and_then(|value| value.to_str().ok()?.parse::<i64>().ok());
    match app
        .database(move |store| store.sync_snapshot(&digest, revision))
        .await?
    {
        None => Err(UNAUTHORIZED),
        Some(store::SyncResult::Unchanged) => Ok(StatusCode::NO_CONTENT.into_response()),
        Some(store::SyncResult::Changed(snapshot)) => Ok(Json(snapshot).into_response()),
    }
}

async fn sync_likes(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(update): Json<sync::Update>,
) -> Result<Response, ApiError> {
    apply_update(app, headers, update).await
}

async fn import_library(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(import): Json<sync::ProviderImport>,
) -> Result<Response, ApiError> {
    let digest = bearer(&headers)?;
    if !import.is_valid() {
        return Err((StatusCode::BAD_REQUEST, "Invalid provider snapshot"));
    }
    let result = app
        .database(move |store| store.replace_import(&digest, import))
        .await?;
    updated_response(result)
}

async fn disconnect_service(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(service): Path<String>,
) -> Result<Response, ApiError> {
    let service = player_library::Service::parse(&service)
        .ok_or((StatusCode::BAD_REQUEST, "Invalid music service"))?;
    let digest = bearer(&headers)?;
    let result = app
        .database(move |store| store.disconnect_service(&digest, service))
        .await?;
    updated_response(result)
}

async fn apply_update(
    app: Arc<App>,
    headers: HeaderMap,
    update: sync::Update,
) -> Result<Response, ApiError> {
    let digest = bearer(&headers)?;
    if !update.is_valid() {
        return Err((StatusCode::BAD_REQUEST, "Invalid library change batch"));
    }

    let receipt = headers
        .get("idempotency-key")
        .map(|key| {
            let value = key
                .to_str()
                .ok()
                .filter(|s| {
                    s.len() == 32
                        && s.bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                })
                .ok_or((StatusCode::BAD_REQUEST, "Invalid idempotency key"))?;
            let encoded = serde_json::to_vec(&update).map_err(internal_error)?;
            Ok((value.to_owned(), Sha256::digest(encoded)))
        })
        .transpose()?;
    let result = app
        .database(move |store| {
            store.sync_update(
                &digest,
                update,
                receipt
                    .as_ref()
                    .map(|(key, hash)| (key.as_str(), &hash[..])),
            )
        })
        .await?;
    updated_response(result)
}

fn updated_response(result: Updated) -> Result<Response, ApiError> {
    match result {
        Updated::Applied(revision) => Ok(Json(Revision { revision }).into_response()),
        Updated::Conflict(revision) => {
            Ok((StatusCode::CONFLICT, Json(Revision { revision })).into_response())
        }
        Updated::Unauthorized => Err(UNAUTHORIZED),
        Updated::KeyReused => Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            "Idempotency key already used",
        )),
    }
}

fn bearer(headers: &HeaderMap) -> Result<[u8; 32], ApiError> {
    let (scheme, token) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .ok_or(UNAUTHORIZED)?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return Err(UNAUTHORIZED);
    }

    auth::token_digest(token).ok_or(UNAUTHORIZED)
}

impl App {
    fn password_slot(&self) -> Result<OwnedSemaphorePermit, ApiError> {
        self.password_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    "Too many concurrent authentication requests",
                )
            })
    }

    async fn database<T: Send + 'static>(
        self: &Arc<Self>,
        operation: impl FnOnce(&mut Store) -> Result<T> + Send + 'static,
    ) -> Result<T, ApiError> {
        let app = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut store = app.store.lock().map_err(internal_error)?;
            operation(&mut store).map_err(internal_error)
        })
        .await
        .map_err(internal_error)?
    }
}

fn internal_error(error: impl std::fmt::Display) -> ApiError {
    eprintln!("Server error: {error}");
    (StatusCode::INTERNAL_SERVER_ERROR, "Internal server error")
}
