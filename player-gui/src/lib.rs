mod audio;
mod auth_window;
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
mod youtube_frame;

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
    request_client(server, move |client| client.sign_in(login, password)).await
}

#[tauri::command]
async fn register_account(
    server: State<'_, Arc<ServerManager>>,
    login: String,
    password: String,
) -> Result<LibraryView, ClientError> {
    request_client(server, move |client| client.register(login, password)).await
}

#[tauri::command]
async fn restore_session(
    server: State<'_, Arc<ServerManager>>,
) -> Result<Option<client::RestoredSession>, ClientError> {
    request_client(server, Client::restore).await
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
        Service::YouTube => client.youtube_candidates(&query),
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
async fn youtube_status(
    server: State<'_, Arc<ServerManager>>,
) -> Result<client::ConnectionStatus, ClientError> {
    request_client(server, Client::youtube_status).await
}

#[tauri::command]
async fn youtube_begin(
    app: AppHandle,
    server: State<'_, Arc<ServerManager>>,
    auth_windows: State<'_, Arc<auth_window::AuthWindowManager>>,
) -> Result<(), ClientError> {
    match request_client(server.clone(), Client::youtube_begin).await? {
        client::YoutubeBegin::Window => {
            auth_windows.cancel_youtube(&app);
            auth_windows.open_youtube_login(&app)
        }
        client::YoutubeBegin::Browser(url) => {
            if app.opener().open_url(url.as_str(), None::<&str>).is_err() {
                let _ = request_client(server, Client::youtube_cancel).await;
                return Err(ClientError::YoutubeUnavailable);
            }
            Ok(())
        }
    }
}

#[tauri::command]
async fn youtube_finish(
    app: AppHandle,
    server: State<'_, Arc<ServerManager>>,
    auth_windows: State<'_, Arc<auth_window::AuthWindowManager>>,
) -> Result<bool, ClientError> {
    if let Some(outcome) = auth_windows.poll_youtube(&app) {
        return match outcome {
            auth_window::YoutubeAuthOutcome::Pending => Ok(false),
            auth_window::YoutubeAuthOutcome::Cancelled => Err(ClientError::YoutubeDisconnected),
            auth_window::YoutubeAuthOutcome::Cookies(cookies) => {
                request_client(server, move |client| {
                    client.youtube_complete_cookies(cookies)
                })
                .await?;
                Ok(true)
            }
        };
    }
    request_client(server, Client::youtube_finish).await
}

#[tauri::command]
async fn youtube_connect_cookies(
    app: AppHandle,
    server: State<'_, Arc<ServerManager>>,
    auth_windows: State<'_, Arc<auth_window::AuthWindowManager>>,
    cookies: String,
) -> Result<(), ClientError> {
    auth_windows.cancel_youtube(&app);
    request_client(server, move |client| {
        client.youtube_complete_cookies(cookies)
    })
    .await
}

#[tauri::command]
async fn youtube_cancel(
    app: AppHandle,
    server: State<'_, Arc<ServerManager>>,
    auth_windows: State<'_, Arc<auth_window::AuthWindowManager>>,
) -> Result<(), ClientError> {
    auth_windows.cancel_youtube(&app);
    request_client(server, Client::youtube_cancel).await
}

#[tauri::command]
async fn youtube_import(server: State<'_, Arc<ServerManager>>) -> Result<(), ClientError> {
    request_client(server, Client::youtube_import).await
}

#[tauri::command]
async fn youtube_disconnect(server: State<'_, Arc<ServerManager>>) -> Result<(), ClientError> {
    request_client(server, Client::youtube_disconnect).await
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
    auth_windows: State<'_, Arc<auth_window::AuthWindowManager>>,
) -> Result<Option<String>, ClientError> {
    match request_client(server.clone(), Client::yandex_begin).await? {
        client::YandexBegin::Window(url) => {
            auth_windows.cancel_yandex(&app);
            auth_windows.open_yandex_login(&app, url)?;
            Ok(None)
        }
        client::YandexBegin::Device { url, user_code } => {
            if app.opener().open_url(url.as_str(), None::<&str>).is_err() {
                let _ = request_client(server, Client::yandex_cancel).await;
                return Err(ClientError::YandexUnavailable);
            }
            Ok(Some(user_code))
        }
    }
}

#[tauri::command]
async fn yandex_finish(
    app: AppHandle,
    server: State<'_, Arc<ServerManager>>,
    auth_windows: State<'_, Arc<auth_window::AuthWindowManager>>,
) -> Result<bool, ClientError> {
    if let Some(outcome) = auth_windows.poll_yandex(&app) {
        return match outcome {
            auth_window::YandexAuthOutcome::Pending => Ok(false),
            auth_window::YandexAuthOutcome::Cancelled => Err(ClientError::YandexDisconnected),
            auth_window::YandexAuthOutcome::Token {
                access_token,
                expires_in,
            } => {
                request_client(server, move |client| {
                    client.yandex_complete_token(access_token, expires_in)
                })
                .await?;
                Ok(true)
            }
        };
    }
    request_client(server, Client::yandex_finish).await
}

#[tauri::command]
async fn yandex_cancel(
    app: AppHandle,
    server: State<'_, Arc<ServerManager>>,
    auth_windows: State<'_, Arc<auth_window::AuthWindowManager>>,
) -> Result<(), ClientError> {
    auth_windows.cancel_yandex(&app);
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
) -> Result<audio::Snapshot, &'static str> {
    #[cfg(feature = "yandex-playback")]
    {
        let client = server.client();
        player
            .open_service(
                player_library::Service::YandexMusic,
                title,
                Box::new(move || {
                    client.yandex_play(&track_id).map_err(|error| match error {
                        ClientError::YandexConfiguration | ClientError::YandexDisconnected =>
                            "Подключи аккаунт Яндекс Музыки в настройках Player.",
                        ClientError::YandexRateLimited => "Яндекс Музыка временно ограничила запросы.",
                        _ => "Не удалось запустить трек Яндекс Музыки. Проверь подписку и доступность записи.",
                    })
                }),
            )
            .await
    }
    #[cfg(not(feature = "yandex-playback"))]
    {
        let _ = (player, server, track_id, title);
        Err("В этой сборке встроенный плеер Яндекс Музыки недоступен.")
    }
}

#[tauri::command]
async fn sign_out(
    app: AppHandle,
    server: State<'_, Arc<ServerManager>>,
    auth_windows: State<'_, Arc<auth_window::AuthWindowManager>>,
    audio: State<'_, audio::Playback>,
) -> Result<(), ClientError> {
    auth_windows.cancel_yandex(&app);
    auth_windows.cancel_youtube(&app);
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
    if !track.is_valid() {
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
            app.manage(Arc::new(auth_window::AuthWindowManager::default()));
            youtube_frame::setup(app);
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
            youtube_frame::youtube_embedded_available,
            youtube_frame::youtube_frame_origin,
            youtube_status,
            youtube_begin,
            youtube_finish,
            youtube_connect_cookies,
            youtube_cancel,
            youtube_import,
            youtube_disconnect,
            save_provider_config,
            clear_provider_config,
            spotify_embedded_available,
            play_spotify,
            yandex_status,
            yandex_begin,
            yandex_finish,
            yandex_cancel,
            yandex_import,
            yandex_disconnect,
            yandex_embedded_available,
            play_yandex,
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
            save_queue,
            load_queue,
            subscribe_playback,
            playback
        ])
        .run(tauri::generate_context!())
        .expect("Could not start Player");
}
