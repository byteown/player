mod audio;
mod client;
mod guest;
mod links;
#[cfg(windows)]
mod media_keys;
#[cfg(any(target_os = "linux", all(test, target_os = "macos")))]
#[path = "mpris.rs"]
mod media_keys;
mod outbox;
mod provider_config;
mod queue_store;
mod server_config;
mod session_vault;

use std::sync::Arc;

use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::client::{Change, Changed, Client, ClientError, LibraryView, Service};
use crate::guest::Guest;
use crate::server_config::ServerManager;
use queue_store::{QueueStore, SavedQueue};

async fn queue_scope(app: &AppHandle, login: Option<String>) -> Result<String, ClientError> {
    match login {
        Some(name) => {
            request_client(app.state::<Arc<ServerManager>>(), move |client| {
                client.playback_scope(&name)
            })
            .await
        }
        None if request(app.state::<Arc<Guest>>(), Guest::active).await? => Ok("guest".into()),
        None => Err(ClientError::SignedOut),
    }
}

#[tauri::command]
async fn load_queue(
    app: AppHandle,
    login: Option<String>,
    store: State<'_, Arc<QueueStore>>,
) -> Result<Option<SavedQueue>, ClientError> {
    let scope = queue_scope(&app, login).await?;
    request(store, move |store| store.load(&scope)).await
}

#[tauri::command]
async fn save_queue(
    app: AppHandle,
    login: Option<String>,
    store: State<'_, Arc<QueueStore>>,
    queue: SavedQueue,
) -> Result<(), ClientError> {
    let scope = queue_scope(&app, login).await?;
    request(store, move |store| store.save(&scope, queue)).await
}

#[tauri::command]
async fn play_local(
    app: AppHandle,
    login: Option<String>,
    store: State<'_, Arc<QueueStore>>,
    player: State<'_, audio::Playback>,
    track_id: String,
    position: f64,
) -> Result<audio::Snapshot, &'static str> {
    let scope = queue_scope(&app, login).await.map_err(|_| "Войди снова.")?;
    let path = request(store, move |store| store.resolve(&scope, &track_id))
        .await
        .map_err(|_| "Файл недоступен. Выбери его заново.")?;
    player.open(vec![path], position).await
}

#[tauri::command]
async fn local_cover(
    app: AppHandle,
    login: Option<String>,
    store: State<'_, Arc<QueueStore>>,
    track_id: String,
) -> Result<Option<String>, ClientError> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let scope = queue_scope(&app, login).await?;
    request(store, move |store| {
        let path = store.resolve(&scope, &track_id)?;
        Ok(player_core::embedded_cover(&path)
            .map(|(mime, bytes)| format!("data:{mime};base64,{}", STANDARD.encode(bytes))))
    })
    .await
}

const MAX_REMOTE_COVER_BYTES: usize = 2 * 1024 * 1024;
const MAX_REMOTE_COVER_CACHE: usize = 512;

fn cover_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some("image/png")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12
        && &bytes[4..8] == b"ftyp"
        && matches!(&bytes[8..12], b"avif" | b"avis" | b"mif1")
    {
        Some("image/avif")
    } else {
        None
    }
}

fn valid_cover_redirect(url: &url::Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.fragment().is_none()
        && url.host_str().is_some_and(player_library::valid_cover_host)
}

fn yandex_size_fallbacks(url: &str) -> Vec<String> {
    let Some(prefix) = url.strip_suffix("/200x200") else {
        return Vec::new();
    };
    let Ok(parsed) = url::Url::parse(url) else {
        return Vec::new();
    };
    if !parsed
        .host_str()
        .is_some_and(player_library::valid_yandex_cover_host)
    {
        return Vec::new();
    }
    ["/400x400", "/m200x200", "/orig"]
        .into_iter()
        .map(|suffix| format!("{prefix}{suffix}"))
        .collect()
}

fn fetch_cover_data_url(agent: &ureq::Agent, candidate: &str) -> Result<String, Option<u16>> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::io::Read;

    let mut current = url::Url::parse(candidate).map_err(|_| None)?;
    let mut response = None;
    for _ in 0..4 {
        let res = agent.get(current.as_str()).call().map_err(|_| None)?;
        let status = res.status().as_u16();
        match status {
            200 => {
                response = Some(res);
                break;
            }
            301 | 302 | 303 | 307 | 308 => {
                let location = res
                    .headers()
                    .get("Location")
                    .and_then(|v| v.to_str().ok())
                    .ok_or(Some(status))?;
                let next = current.join(location).map_err(|_| None)?;
                if !valid_cover_redirect(&next) {
                    return Err(Some(status));
                }
                current = next;
            }
            _ => return Err(Some(status)),
        }
    }
    let response = response.ok_or(None)?;
    if response
        .body()
        .content_length()
        .is_some_and(|len| len > MAX_REMOTE_COVER_BYTES as u64)
    {
        return Err(None);
    }
    let mut bytes = Vec::new();
    response
        .into_body()
        .into_reader()
        .take((MAX_REMOTE_COVER_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| None)?;
    if bytes.len() > MAX_REMOTE_COVER_BYTES {
        return Err(None);
    }
    let mime = cover_mime(&bytes).ok_or(None)?;
    Ok(format!("data:{mime};base64,{}", STANDARD.encode(&bytes)))
}

fn remote_cover_sync(url: &str) -> Option<String> {
    use std::{
        collections::HashMap,
        sync::{Mutex, OnceLock},
        time::Duration,
    };

    if !player_library::valid_cover(url) {
        return None;
    }

    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(cached) = guard.get(url)
    {
        return Some(cached.clone());
    }

    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    let agent = AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_recv_response(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(10)))
            .http_status_as_error(false)
            .build()
            .into()
    });

    let mut data_url = fetch_cover_data_url(agent, url);
    if matches!(data_url, Err(Some(404)) | Err(None)) {
        for fallback in yandex_size_fallbacks(url) {
            data_url = fetch_cover_data_url(agent, &fallback);
            if data_url.is_ok() {
                break;
            }
        }
    }
    let data_url = match data_url {
        Ok(data_url) => data_url,
        Err(status) => {
            let host = url::Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_default();
            eprintln!("remote_cover failed: host={host} status={status:?}");
            return None;
        }
    };
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= MAX_REMOTE_COVER_CACHE {
            guard.clear();
        }
        guard.insert(url.to_owned(), data_url.clone());
    }
    Some(data_url)
}

#[tauri::command]
async fn remote_cover(url: String) -> Result<Option<String>, ClientError> {
    if !player_library::valid_cover(&url) {
        return Ok(None);
    }
    tauri::async_runtime::spawn_blocking(move || remote_cover_sync(&url))
        .await
        .map_err(|_| ClientError::Unexpected)
}

#[tauri::command]
async fn choose_audio(
    app: AppHandle,
    login: Option<String>,
    store: State<'_, Arc<QueueStore>>,
) -> Result<Vec<queue_store::Source>, ClientError> {
    let scope = queue_scope(&app, login).await?;
    let files = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Открыть аудиофайлы")
            .add_filter(
                "Аудиофайлы",
                &["flac", "mp3", "wav", "ogg", "m4a", "aac", "aiff"],
            )
            .blocking_pick_files()
    })
    .await
    .map_err(|_| ClientError::Unexpected)?;
    let Some(files) = files else {
        return Ok(Vec::new());
    };
    let paths = files
        .into_iter()
        .map(|file| file.into_path())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| ClientError::InvalidTrack)?;

    request(store, move |store| store.register(&scope, &paths)).await
}

#[tauri::command]
async fn subscribe_playback(
    window: tauri::WebviewWindow,
    player: State<'_, audio::Playback>,
    events: tauri::ipc::Channel<()>,
) -> Result<(), &'static str> {
    if window.label() != "main" {
        return Err("Недоступно в этом окне.");
    }
    player.subscribe(events).await
}

#[tauri::command]
async fn playback(
    player: State<'_, audio::Playback>,
    control: audio::Control,
) -> Result<audio::Snapshot, &'static str> {
    player.control(control).await
}

#[tauri::command]
async fn sign_in(
    server: State<'_, Arc<ServerManager>>,
    login: String,
    password: String,
) -> Result<LibraryView, ClientError> {
    let view = request_client(server.clone(), move |client| {
        client.sign_in(login, password)
    })
    .await?;
    warm_yandex_async(&server);
    Ok(view)
}

#[tauri::command]
async fn register_account(
    server: State<'_, Arc<ServerManager>>,
    login: String,
    password: String,
) -> Result<LibraryView, ClientError> {
    let view = request_client(server.clone(), move |client| {
        client.register(login, password)
    })
    .await?;
    warm_yandex_async(&server);
    Ok(view)
}

#[tauri::command]
async fn restore_session(
    server: State<'_, Arc<ServerManager>>,
) -> Result<Option<client::RestoredSession>, ClientError> {
    let restored = request_client(server.clone(), Client::restore).await?;
    if restored.is_some() {
        warm_yandex_async(&server);
    }
    Ok(restored)
}

fn warm_yandex_async(server: &Arc<ServerManager>) {
    #[cfg(feature = "yandex-playback")]
    {
        let client = server.client();
        drop(tauri::async_runtime::spawn_blocking(move || {
            client.warm_yandex_token()
        }));
    }
    #[cfg(not(feature = "yandex-playback"))]
    let _ = server;
}

#[tauri::command]
async fn server_config(
    server: State<'_, Arc<ServerManager>>,
) -> Result<server_config::ServerStatus, ClientError> {
    request(server, |manager| Ok(manager.status())).await
}

#[tauri::command]
async fn set_server_url(
    server: State<'_, Arc<ServerManager>>,
    url: String,
) -> Result<server_config::ServerStatus, ClientError> {
    request(server, move |manager| manager.set_url(&url)).await
}

#[tauri::command]
async fn check_server_health(
    server: State<'_, Arc<ServerManager>>,
    url: Option<String>,
) -> Result<bool, ClientError> {
    request(server, move |manager| manager.check_health(url.as_deref())).await
}

#[tauri::command]
async fn flow_candidates(
    server: State<'_, Arc<ServerManager>>,
    service: Service,
    query: String,
) -> Result<Vec<player_library::Track>, ClientError> {
    request_client(server, move |client| match service {
        Service::YandexMusic if cfg!(feature = "yandex-playback") => {
            client.yandex_candidates(&query)
        }
        _ => Err(ClientError::InvalidTrack),
    })
    .await
}

#[tauri::command]
async fn spotify_status(
    server: State<'_, Arc<ServerManager>>,
) -> Result<client::ConnectionStatus, ClientError> {
    request_client(server, Client::spotify_status).await
}

#[tauri::command]
async fn spotify_begin(
    app: AppHandle,
    server: State<'_, Arc<ServerManager>>,
) -> Result<(), ClientError> {
    let url = request_client(server.clone(), Client::spotify_begin).await?;
    if app.opener().open_url(url.as_str(), None::<&str>).is_err() {
        let _ = request_client(server, Client::spotify_cancel).await;
        return Err(ClientError::SpotifyUnavailable);
    }
    Ok(())
}

#[tauri::command]
async fn spotify_finish(server: State<'_, Arc<ServerManager>>) -> Result<bool, ClientError> {
    request_client(server, Client::spotify_finish).await
}

#[tauri::command]
async fn spotify_cancel(server: State<'_, Arc<ServerManager>>) -> Result<(), ClientError> {
    request_client(server, Client::spotify_cancel).await
}

#[tauri::command]
async fn spotify_import(server: State<'_, Arc<ServerManager>>) -> Result<(), ClientError> {
    request_client(server, Client::spotify_import).await
}

#[tauri::command]
async fn spotify_disconnect(server: State<'_, Arc<ServerManager>>) -> Result<(), ClientError> {
    request_client(server, Client::spotify_disconnect).await
}

#[tauri::command]
async fn sync_providers(
    server: State<'_, Arc<ServerManager>>,
) -> Result<client::ProviderSyncReport, ClientError> {
    request_client(server, Client::sync_connected_providers).await
}

#[tauri::command]
async fn save_provider_config(
    server: State<'_, Arc<ServerManager>>,
    service: Service,
    client_id: String,
    client_secret: Option<String>,
) -> Result<client::ConnectionStatus, ClientError> {
    request_client(server, move |client| {
        client.save_provider_config(service, client_id, client_secret)
    })
    .await
}

#[tauri::command]
async fn clear_provider_config(
    server: State<'_, Arc<ServerManager>>,
    service: Service,
) -> Result<client::ConnectionStatus, ClientError> {
    request_client(server, move |client| client.clear_provider_config(service)).await
}

#[tauri::command]
fn spotify_embedded_available() -> bool {
    cfg!(feature = "spotify-playback")
}

#[tauri::command]
async fn play_spotify(
    player: State<'_, audio::Playback>,
    server: State<'_, Arc<ServerManager>>,
    track_id: String,
    title: String,
    position: f64,
) -> Result<audio::Snapshot, &'static str> {
    #[cfg(feature = "spotify-playback")]
    {
        let position = std::time::Duration::try_from_secs_f64(position)
            .map_err(|_| "Некорректная позиция.")?;
        let client = server.client();
        player
            .open_service(
                player_library::Service::Spotify,
                title,
                Box::new(move || {
                    client.spotify_play(&track_id,position).map_err(|error| match error {
                        ClientError::SpotifyConfiguration | ClientError::SpotifyDisconnected =>
                            "Подключи аккаунт Spotify в настройках Player.",
                        ClientError::SpotifyRateLimited => "Spotify временно ограничил запросы.",
                        _ => "Не удалось запустить трек Spotify. Проверь подписку и доступность записи.",
                    })
                }),
            )
            .await
    }
    #[cfg(not(feature = "spotify-playback"))]
    {
        let _ = (player, server, track_id, title, position);
        Err("В этой сборке встроенный плеер Spotify недоступен.")
    }
}

#[derive(serde::Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
enum YandexBeginResponse {
    BrowserToken,
    Device { user_code: String },
}

#[tauri::command]
async fn yandex_status(
    server: State<'_, Arc<ServerManager>>,
) -> Result<client::ConnectionStatus, ClientError> {
    request_client(server, Client::yandex_status).await
}

#[tauri::command]
async fn yandex_begin(
    app: AppHandle,
    server: State<'_, Arc<ServerManager>>,
) -> Result<YandexBeginResponse, ClientError> {
    match request_client(server.clone(), Client::yandex_begin).await? {
        client::YandexBegin::BrowserToken(url) => {
            if app.opener().open_url(url.as_str(), None::<&str>).is_err() {
                return Err(ClientError::YandexUnavailable);
            }
            Ok(YandexBeginResponse::BrowserToken)
        }
        client::YandexBegin::Device { url, user_code } => {
            if app.opener().open_url(url.as_str(), None::<&str>).is_err() {
                let _ = request_client(server, Client::yandex_cancel).await;
                return Err(ClientError::YandexUnavailable);
            }
            Ok(YandexBeginResponse::Device { user_code })
        }
    }
}

#[tauri::command]
async fn yandex_connect_token(
    server: State<'_, Arc<ServerManager>>,
    input: String,
) -> Result<(), ClientError> {
    request_client(server, move |client| client.yandex_complete_input(input)).await
}

#[tauri::command]
async fn yandex_finish(server: State<'_, Arc<ServerManager>>) -> Result<bool, ClientError> {
    request_client(server, Client::yandex_finish).await
}

#[tauri::command]
async fn yandex_cancel(server: State<'_, Arc<ServerManager>>) -> Result<(), ClientError> {
    request_client(server, Client::yandex_cancel).await
}

#[tauri::command]
async fn yandex_import(server: State<'_, Arc<ServerManager>>) -> Result<(), ClientError> {
    request_client(server, Client::yandex_import).await
}

#[tauri::command]
async fn yandex_disconnect(server: State<'_, Arc<ServerManager>>) -> Result<(), ClientError> {
    request_client(server, Client::yandex_disconnect).await
}

#[tauri::command]
fn yandex_embedded_available() -> bool {
    cfg!(feature = "yandex-playback")
}

#[tauri::command]
async fn play_yandex(
    player: State<'_, audio::Playback>,
    server: State<'_, Arc<ServerManager>>,
    track_id: String,
    title: String,
    position: Option<f64>,
) -> Result<audio::Snapshot, &'static str> {
    #[cfg(feature = "yandex-playback")]
    {
        let position = std::time::Duration::try_from_secs_f64(position.unwrap_or(0.0))
            .map_err(|_| "Некорректная позиция.")?;
        let client = server.client();
        player
            .open_service(
                player_library::Service::YandexMusic,
                title,
                Box::new(move || {
                    client.yandex_play(&track_id, position).map_err(|error| match error {
                        ClientError::YandexConfiguration | ClientError::YandexDisconnected =>
                            "Подключи аккаунт Яндекс Музыки в настройках Player.",
                        ClientError::YandexRateLimited => "Яндекс Музыка временно ограничила запросы.",
                        ClientError::YandexTrackUnavailable =>
                            "Этот трек недоступен в Яндекс Музыке для текущего аккаунта.",
                        ClientError::PlaybackDevice => "Не удалось открыть устройство вывода звука.",
                        _ => "Не удалось запустить трек Яндекс Музыки. Проверь подписку и доступность записи.",
                    })
                }),
            )
            .await
    }
    #[cfg(not(feature = "yandex-playback"))]
    {
        let _ = (player, server, track_id, title, position);
        Err("В этой сборке встроенный плеер Яндекс Музыки недоступен.")
    }
}

#[tauri::command]
fn prefetch_yandex(server: State<'_, Arc<ServerManager>>, track_id: String) {
    #[cfg(feature = "yandex-playback")]
    {
        let client = server.client();
        drop(tauri::async_runtime::spawn_blocking(move || {
            client.yandex_prefetch(&track_id)
        }));
    }
    #[cfg(not(feature = "yandex-playback"))]
    let _ = (server, track_id);
}

#[tauri::command]
async fn sign_out(
    server: State<'_, Arc<ServerManager>>,
    audio: State<'_, audio::Playback>,
) -> Result<(), ClientError> {
    let _ = audio.close_service().await;
    request_client(server, Client::sign_out).await
}

#[tauri::command]
async fn guest_active(guest: State<'_, Arc<Guest>>) -> Result<bool, ClientError> {
    request(guest, Guest::active).await
}

#[tauri::command]
async fn enter_guest(
    guest: State<'_, Arc<Guest>>,
    confirmed: bool,
) -> Result<LibraryView, ClientError> {
    request(guest, move |guest| guest.enter(confirmed)).await
}

#[tauri::command]
async fn leave_guest(guest: State<'_, Arc<Guest>>) -> Result<(), ClientError> {
    request(guest, Guest::leave).await
}

#[tauri::command]
async fn library(
    server: State<'_, Arc<ServerManager>>,
    guest: State<'_, Arc<Guest>>,
    local: bool,
    force: Option<bool>,
    revision: Option<i64>,
) -> Result<Option<LibraryView>, ClientError> {
    if local {
        request(guest, Guest::library).await.map(Some)
    } else {
        request_client(server, move |client| {
            client.library(force.unwrap_or(false), revision)
        })
        .await
    }
}

#[tauri::command]
async fn set_library_sort(
    server: State<'_, Arc<ServerManager>>,
    guest: State<'_, Arc<Guest>>,
    local: bool,
    sort: player_library::Sort,
) -> Result<LibraryView, ClientError> {
    if local {
        request(guest, move |guest| guest.sort(sort)).await
    } else {
        request_client(server, move |client| client.sort(sort)).await
    }
}

#[tauri::command]
async fn music_library(
    server: State<'_, Arc<ServerManager>>,
    guest: State<'_, Arc<Guest>>,
    local: bool,
) -> Result<player_library::Library, ClientError> {
    if local {
        request(guest, Guest::music_library).await
    } else {
        request_client(server, Client::music_library).await
    }
}

#[tauri::command]
async fn add_track(
    server: State<'_, Arc<ServerManager>>,
    guest: State<'_, Arc<Guest>>,
    local: bool,
    revision: i64,
    link: String,
    title: String,
    artist: String,
) -> Result<Changed, ClientError> {
    let track = links::from_link(&link, &title, &artist)?;
    change_library(server, guest, local, revision, Change::Like { track }).await
}

#[tauri::command]
async fn set_hidden(
    server: State<'_, Arc<ServerManager>>,
    sources: Vec<player_library::SourceId>,
    hidden: bool,
) -> Result<Vec<player_library::SourceId>, ClientError> {
    request_client(server, move |client| client.set_hidden(sources, hidden)).await
}

#[tauri::command]
async fn like_source(
    server: State<'_, Arc<ServerManager>>,
    revision: i64,
    track: client::Track,
) -> Result<Changed, ClientError> {
    if track.service == Service::YouTube || !track.is_valid() {
        return Err(ClientError::InvalidTrack);
    }
    request_client(server, move |client| {
        client.change(revision, Change::Like { track })
    })
    .await
}

#[tauri::command]
async fn remove_track(
    server: State<'_, Arc<ServerManager>>,
    guest: State<'_, Arc<Guest>>,
    local: bool,
    revision: i64,
    service: Service,
    track_id: String,
) -> Result<Changed, ClientError> {
    change_library(
        server,
        guest,
        local,
        revision,
        Change::Unlike { service, track_id },
    )
    .await
}

async fn change_library(
    server: State<'_, Arc<ServerManager>>,
    guest: State<'_, Arc<Guest>>,
    local: bool,
    revision: i64,
    change: Change,
) -> Result<Changed, ClientError> {
    if local {
        request(guest, move |guest| guest.change(revision, change)).await
    } else {
        request_client(server, move |client| client.change(revision, change)).await
    }
}

#[tauri::command]
fn open_track(app: AppHandle, service: Service, track_id: String) -> Result<(), ClientError> {
    let url = links::source_url(service, &track_id)?;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|_| ClientError::Unexpected)
}

async fn request<S: Send + Sync + 'static, T: Send + 'static>(
    state: State<'_, Arc<S>>,
    operation: impl FnOnce(&S) -> Result<T, ClientError> + Send + 'static,
) -> Result<T, ClientError> {
    let state = Arc::clone(state.inner());
    tauri::async_runtime::spawn_blocking(move || operation(&state))
        .await
        .map_err(|_| ClientError::Unexpected)?
}

async fn request_client<T: Send + 'static>(
    state: State<'_, Arc<ServerManager>>,
    operation: impl FnOnce(&Client) -> Result<T, ClientError> + Send + 'static,
) -> Result<T, ClientError> {
    let client = state.client();
    tauri::async_runtime::spawn_blocking(move || operation(&client))
        .await
        .map_err(|_| ClientError::Unexpected)?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(feature = "spotify-playback")]
    player_services::spotify::init_tls();
    let paths = std::env::args_os().skip(1).map(Into::into).collect();
    let audio = audio::Playback::start(paths).expect("Could not start local playback");
    tauri::Builder::default()
        .manage(audio)
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            let data_dir = app.path().app_local_data_dir()?;
            let path = match std::env::var_os("PLAYER_GUI_GUEST_DB") {
                Some(path) => path.into(),
                None => data_dir.join("guest.sqlite3"),
            };
            app.manage(Arc::new(QueueStore(
                path.with_extension("playback.sqlite3"),
            )));
            app.manage(Arc::new(Guest::new(path)));
            let account_db = match std::env::var_os("PLAYER_GUI_ACCOUNT_DB") {
                Some(path) => path.into(),
                None => data_dir.join("account-cache.sqlite3"),
            };
            let server_config_path = data_dir.join("server.json");
            app.manage(Arc::new(ServerManager::new(server_config_path, account_db)));
            #[cfg(any(windows, target_os = "linux", all(test, target_os = "macos")))]
            app.manage(media_keys::MediaKeys::default());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            sign_in,
            register_account,
            sign_out,
            restore_session,
            server_config,
            set_server_url,
            check_server_health,
            flow_candidates,
            spotify_status,
            spotify_begin,
            spotify_finish,
            spotify_cancel,
            spotify_import,
            spotify_disconnect,
            sync_providers,
            save_provider_config,
            clear_provider_config,
            spotify_embedded_available,
            play_spotify,
            yandex_status,
            yandex_begin,
            yandex_connect_token,
            yandex_finish,
            yandex_cancel,
            yandex_import,
            yandex_disconnect,
            yandex_embedded_available,
            play_yandex,
            prefetch_yandex,
            guest_active,
            enter_guest,
            leave_guest,
            library,
            music_library,
            set_library_sort,
            add_track,
            remove_track,
            like_source,
            set_hidden,
            open_track,
            #[cfg(any(windows, target_os = "linux", all(test, target_os = "macos")))]
            media_keys::subscribe_media,
            #[cfg(any(windows, target_os = "linux", all(test, target_os = "macos")))]
            media_keys::update_media,
            choose_audio,
            play_local,
            local_cover,
            remote_cover,
            save_queue,
            load_queue,
            subscribe_playback,
            playback
        ])
        .run(tauri::generate_context!())
        .expect("Could not start Player");
}

#[cfg(test)]
mod tests {
    use super::{cover_mime, remote_cover_sync, yandex_size_fallbacks};

    #[test]
    fn remote_cover_validates_urls_and_detects_image_magic_bytes() {
        assert_eq!(cover_mime(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(
            cover_mime(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]),
            Some("image/png")
        );
        assert_eq!(cover_mime(b"RIFF\x00\x00\x00\x00WEBP"), Some("image/webp"));
        assert_eq!(cover_mime(b"GIF89a\x01\x00"), Some("image/gif"));
        assert_eq!(
            cover_mime(b"\x00\x00\x00\x1cftypavif\x00\x00"),
            Some("image/avif")
        );
        assert_eq!(cover_mime(b"<svg></svg>"), None);
        assert!(remote_cover_sync("http://avatars.yandex.net/x").is_none());
        assert!(remote_cover_sync("https://evil.example/x").is_none());
        assert!(remote_cover_sync("https://avatars.yandex.net/x?token=1").is_none());
        assert_eq!(
            yandex_size_fallbacks("https://avatars.yandex.net/get-music-content/42/abc/200x200"),
            vec![
                "https://avatars.yandex.net/get-music-content/42/abc/400x400",
                "https://avatars.yandex.net/get-music-content/42/abc/m200x200",
                "https://avatars.yandex.net/get-music-content/42/abc/orig",
            ]
        );
        assert!(yandex_size_fallbacks("https://i.scdn.co/image/200x200").is_empty());
    }
}
