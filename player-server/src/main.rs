mod auth;
mod config;
mod log;
mod rate_limit;
mod store;

#[cfg(test)]
mod tests;

use std::{
    env,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json, Router,
    body::Body,
    extract::{ConnectInfo, DefaultBodyLimit, Path as AxumPath, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::{
    net::TcpListener,
    sync::{OwnedSemaphorePermit, Semaphore},
};

use crate::{
    config::ServerConfig,
    rate_limit::{FailureTracker, RateLimiter},
    store::{CURRENT_SCHEMA_VERSION, Store, Updated},
};
use player_library::{
    sync,
    v1::{Snapshot, Update},
};

struct App {
    store: Mutex<Store>,
    password_slots: Arc<Semaphore>,
    dummy_hash: String,
    trust_proxy: bool,
    auth_limiter: RateLimiter,
    api_limiter: RateLimiter,
    login_failures: FailureTracker,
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

enum ApiError {
    Status(StatusCode, &'static str),
    RateLimited {
        retry_after_secs: u64,
        message: &'static str,
    },
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            Self::Status(status, message) => (status, message).into_response(),
            Self::RateLimited {
                retry_after_secs,
                message,
            } => {
                let mut response = (StatusCode::TOO_MANY_REQUESTS, message).into_response();
                if let Ok(value) = HeaderValue::from_str(&retry_after_secs.max(1).to_string()) {
                    response.headers_mut().insert(header::RETRY_AFTER, value);
                }
                response
            }
        }
    }
}

const UNAUTHORIZED: ApiError =
    ApiError::Status(StatusCode::UNAUTHORIZED, "Invalid credentials or session");

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();

    match arg_refs.as_slice() {
        ["create-user", login] => {
            let path = ServerConfig::db_path_from_env();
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
        ["migrate"] => {
            let report = Store::migrate_only(&ServerConfig::db_path_from_env())?;
            println!("{}", serde_json::to_string(&report)?);
        }
        ["check"] => {
            let report = Store::check_readonly(&ServerConfig::db_path_from_env())?;
            println!("{}", serde_json::to_string(&report)?);
        }
        ["backup", destination] => {
            let report = Store::backup(&ServerConfig::db_path_from_env(), Path::new(destination))?;
            println!("{}", serde_json::to_string(&report)?);
        }
        ["restore", source] => {
            let report =
                Store::restore(Path::new(source), &ServerConfig::db_path_from_env(), false)?;
            println!("{}", serde_json::to_string(&report)?);
        }
        ["restore", source, "--force"] => {
            let report =
                Store::restore(Path::new(source), &ServerConfig::db_path_from_env(), true)?;
            println!("{}", serde_json::to_string(&report)?);
        }
        ["prune"] => {
            let report = Store::open(&ServerConfig::db_path_from_env())?.prune()?;
            println!("{}", serde_json::to_string(&report)?);
        }
        ["revoke-sessions", login] => {
            let path = ServerConfig::db_path_from_env();
            let login = auth::normalize_login(login).context(
                "Login must contain 3 to 64 ASCII letters, digits, dots, underscores or hyphens",
            )?;
            let Some(revoked_sessions) = Store::open(&path)?.revoke_sessions(&login)? else {
                bail!("Account does not exist");
            };
            println!(
                "{}",
                serde_json::to_string(&json!({
                    "login": login,
                    "revoked_sessions": revoked_sessions,
                }))?
            );
        }
        ["serve"] => {
            let config = ServerConfig::from_env()?;
            let listener = TcpListener::bind(config.addr).await?;
            let local_addr = listener.local_addr()?;
            let app = App::new(Store::open(&config.db_path)?, &config)?;

            log::info(
                "server.start",
                json!({
                    "addr": local_addr.to_string(),
                    "schema_version": CURRENT_SCHEMA_VERSION,
                    "trust_proxy": config.trust_proxy,
                }),
            );
            println!("Listening on {local_addr}");

            axum::serve(
                listener,
                routes(app.clone()).into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(shutdown_signal())
            .await?;

            let checkpoint_ok = match app.store.lock() {
                Ok(store) => {
                    if let Err(error) = store.checkpoint_truncate() {
                        log::error(
                            "server.checkpoint_failed",
                            json!({ "error": error.to_string() }),
                        );
                        false
                    } else {
                        true
                    }
                }
                Err(error) => {
                    log::error(
                        "server.checkpoint_failed",
                        json!({ "error": error.to_string() }),
                    );
                    false
                }
            };
            log::info(
                "server.shutdown_complete",
                json!({ "checkpoint_ok": checkpoint_ok }),
            );
        }
        _ => bail!(
            "Usage: player-server <serve | create-user <login> | migrate | check | backup <dest> | restore <backup> [--force] | prune | revoke-sessions <login>>"
        ),
    }

    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        let signal_name = tokio::select! {
            _ = tokio::signal::ctrl_c() => "SIGINT",
            _ = term.recv() => "SIGTERM",
        };
        log::info("server.shutdown_start", json!({ "signal": signal_name }));
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        log::info("server.shutdown_start", json!({ "signal": "SIGINT" }));
    }
}

fn routes(app: Arc<App>) -> Router {
    Router::new()
        .route("/health", get(health))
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
        .with_state(app.clone())
        .layer(middleware::from_fn_with_state(
            app,
            observability_and_limits,
        ))
}

async fn observability_and_limits(
    State(app): State<Arc<App>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let started = Instant::now();
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0);
    let client = rate_limit::client_ip(req.headers(), peer, app.trust_proxy);
    let request_id = new_request_id();

    let is_auth_endpoint =
        method == Method::POST && (path == "/v1/accounts" || path == "/v1/session");
    let mut response = if is_auth_endpoint {
        if let Err(retry_after_secs) = app.auth_limiter.check_and_record(&client) {
            log::warn(
                "auth.rate_limited",
                json!({
                    "request_id": &request_id,
                    "scope": "auth_ip",
                    "client": &client,
                    "retry_after_secs": retry_after_secs,
                }),
            );
            ApiError::RateLimited {
                retry_after_secs,
                message: "Too many authentication requests",
            }
            .into_response()
        } else {
            next.run(req).await
        }
    } else if path != "/health" {
        if let Err(retry_after_secs) = app.api_limiter.check_and_record(&client) {
            log::warn(
                "api.rate_limited",
                json!({
                    "request_id": &request_id,
                    "scope": "api_ip",
                    "client": &client,
                    "retry_after_secs": retry_after_secs,
                }),
            );
            ApiError::RateLimited {
                retry_after_secs,
                message: "Too many API requests",
            }
            .into_response()
        } else {
            next.run(req).await
        }
    } else {
        next.run(req).await
    };

    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if let Ok(value) = HeaderValue::from_str(&request_id) {
        headers.insert("x-request-id", value);
    }

    let status = response.status();
    if !(path == "/health" && status == StatusCode::NO_CONTENT) {
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        log::info(
            "http.request",
            json!({
                "request_id": request_id,
                "method": method.as_str(),
                "path": path,
                "status": status.as_u16(),
                "duration_ms": duration_ms,
                "client": client,
            }),
        );
    }

    response
}

async fn health(State(app): State<Arc<App>>) -> Response {
    match app.database(|store| store.health_check()).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => {
            log::error("health.failed", json!({ "status": 503 }));
            (StatusCode::SERVICE_UNAVAILABLE, "Database unavailable").into_response()
        }
    }
}

async fn register(
    State(app): State<Arc<App>>,
    Json(input): Json<Login>,
) -> Result<(StatusCode, Json<Session>), ApiError> {
    let login = auth::normalize_login(&input.login).ok_or(ApiError::Status(
        StatusCode::BAD_REQUEST,
        "Invalid login format",
    ))?;
    auth::validate_new_password(&input.password)
        .map_err(|_| ApiError::Status(StatusCode::BAD_REQUEST, "Invalid password length"))?;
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
        .ok_or(ApiError::Status(
            StatusCode::CONFLICT,
            "Could not register this login",
        ))?;

    Ok((StatusCode::CREATED, Json(Session { token, expires_at })))
}

async fn login(
    State(app): State<Arc<App>>,
    Json(input): Json<Login>,
) -> Result<Json<Session>, ApiError> {
    let login = auth::normalize_login(&input.login).ok_or(UNAUTHORIZED)?;
    if let Err(retry_after_secs) = app.login_failures.check(&login) {
        log::warn(
            "auth.rate_limited",
            json!({
                "scope": "login_failures",
                "retry_after_secs": retry_after_secs,
            }),
        );
        return Err(ApiError::RateLimited {
            retry_after_secs,
            message: "Too many failed login attempts",
        });
    }
    if !(1..=256).contains(&input.password.chars().count()) {
        app.login_failures.record_failure(&login);
        return Err(UNAUTHORIZED);
    }
    let permit = app.password_slot()?;
    let lookup_login = login.clone();
    let credentials = app
        .database(move |store| store.credentials(&lookup_login))
        .await?;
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
        app.login_failures.record_failure(&login);
        return Err(UNAUTHORIZED);
    };
    app.login_failures.clear(&login);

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
        return Err(ApiError::Status(
            StatusCode::BAD_REQUEST,
            "Invalid provider snapshot",
        ));
    }
    let result = app
        .database(move |store| store.replace_import(&digest, import))
        .await?;
    updated_response(result)
}

async fn disconnect_service(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    AxumPath(service): AxumPath<String>,
) -> Result<Response, ApiError> {
    let service = player_library::Service::parse(&service).ok_or(ApiError::Status(
        StatusCode::BAD_REQUEST,
        "Invalid music service",
    ))?;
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
        return Err(ApiError::Status(
            StatusCode::BAD_REQUEST,
            "Invalid library change batch",
        ));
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
                .ok_or(ApiError::Status(
                    StatusCode::BAD_REQUEST,
                    "Invalid idempotency key",
                ))?;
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
        Updated::KeyReused => Err(ApiError::Status(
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
    fn new(store: Store, config: &ServerConfig) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            store: Mutex::new(store),
            password_slots: Arc::new(Semaphore::new(4)),
            dummy_hash: auth::hash_password(&auth::new_token()?)?,
            trust_proxy: config.trust_proxy,
            auth_limiter: RateLimiter::new(config.auth_rate_per_min, Duration::from_secs(60)),
            api_limiter: RateLimiter::new(config.api_rate_per_min, Duration::from_secs(60)),
            login_failures: FailureTracker::new(
                config.login_failure_limit,
                config.login_failure_window(),
            ),
        }))
    }

    fn password_slot(&self) -> Result<OwnedSemaphorePermit, ApiError> {
        self.password_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::RateLimited {
                retry_after_secs: 1,
                message: "Too many concurrent authentication requests",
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

fn new_request_id() -> String {
    let mut bytes = [0_u8; 8];
    if getrandom::fill(&mut bytes).is_ok() {
        hex::encode(bytes)
    } else {
        "0000000000000000".to_owned()
    }
}

fn internal_error(error: impl std::fmt::Display) -> ApiError {
    log::error(
        "server.internal_error",
        json!({ "error": error.to_string() }),
    );
    ApiError::Status(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error")
}
