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
mod queue_store;
mod session_vault;
mod youtube_frame;

use std::sync::Arc;

use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::client::{Change, Changed, Client, ClientError, LibraryView, Service};
use crate::guest::Guest;
use queue_store::{QueueStore, SavedQueue};

async fn queue_scope(app: &AppHandle, login: Option<String>) -> Result<String, ClientError> {
    match login {
        Some(name) => {
            request(app.state::<Arc<Client>>(), move |client| {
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
    client: State<'_, Arc<Client>>,
    login: String,
    password: String,
) -> Result<LibraryView, ClientError> {
    request(client, move |client| client.sign_in(login, password)).await
}

#[tauri::command]
async fn register_account(
    client: State<'_, Arc<Client>>,
    login: String,
    password: String,
) -> Result<LibraryView, ClientError> {
    request(client, move |client| client.register(login, password)).await
}

#[tauri::command]
async fn restore_session(
    client: State<'_, Arc<Client>>,
) -> Result<Option<client::RestoredSession>, ClientError> {
    request(client, Client::restore).await
}

#[tauri::command]
async fn flow_candidates(
    client: State<'_, Arc<Client>>,
    service: Service,
    query: String,
) -> Result<Vec<player_library::Track>, ClientError> {
    request(client, move |client| match service {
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
    client: State<'_, Arc<Client>>,
) -> Result<client::ConnectionStatus, ClientError> {
    request(client, Client::spotify_status).await
}

#[tauri::command]
async fn spotify_begin(app: AppHandle, client: State<'_, Arc<Client>>) -> Result<(), ClientError> {
    let url = request(client.clone(), Client::spotify_begin).await?;
    if app.opener().open_url(url.as_str(), None::<&str>).is_err() {
        let _ = request(client, Client::spotify_cancel).await;
        return Err(ClientError::SpotifyUnavailable);
    }
    Ok(())
}

#[tauri::command]
async fn spotify_finish(client: State<'_, Arc<Client>>) -> Result<bool, ClientError> {
    request(client, Client::spotify_finish).await
}

#[tauri::command]
async fn spotify_cancel(client: State<'_, Arc<Client>>) -> Result<(), ClientError> {
    request(client, Client::spotify_cancel).await
}

#[tauri::command]
async fn spotify_import(client: State<'_, Arc<Client>>) -> Result<(), ClientError> {
    request(client, Client::spotify_import).await
}

#[tauri::command]
async fn spotify_disconnect(client: State<'_, Arc<Client>>) -> Result<(), ClientError> {
    request(client, Client::spotify_disconnect).await
}

#[tauri::command]
async fn youtube_status(
    client: State<'_, Arc<Client>>,
) -> Result<client::ConnectionStatus, ClientError> {
    request(client, Client::youtube_status).await
}

#[tauri::command]
async fn youtube_begin(app: AppHandle, client: State<'_, Arc<Client>>) -> Result<(), ClientError> {
    let url = request(client.clone(), Client::youtube_begin).await?;
    if app.opener().open_url(url.as_str(), None::<&str>).is_err() {
        let _ = request(client, Client::youtube_cancel).await;
        return Err(ClientError::YoutubeUnavailable);
    }
    Ok(())
}

#[tauri::command]
async fn youtube_finish(client: State<'_, Arc<Client>>) -> Result<bool, ClientError> {
    request(client, Client::youtube_finish).await
}

#[tauri::command]
async fn youtube_cancel(client: State<'_, Arc<Client>>) -> Result<(), ClientError> {
    request(client, Client::youtube_cancel).await
}

#[tauri::command]
async fn youtube_import(client: State<'_, Arc<Client>>) -> Result<(), ClientError> {
    request(client, Client::youtube_import).await
}

#[tauri::command]
async fn youtube_disconnect(client: State<'_, Arc<Client>>) -> Result<(), ClientError> {
    request(client, Client::youtube_disconnect).await
}

#[tauri::command]
fn spotify_embedded_available() -> bool {
    cfg!(feature = "spotify-playback")
}

#[tauri::command]
async fn play_spotify(
    player: State<'_, audio::Playback>,
    client: State<'_, Arc<Client>>,
    track_id: String,
    title: String,
    position: f64,
) -> Result<audio::Snapshot, &'static str> {
    #[cfg(feature = "spotify-playback")]
    {
        let position = std::time::Duration::try_from_secs_f64(position)
            .map_err(|_| "Некорректная позиция.")?;
        let client = Arc::clone(client.inner());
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
        let _ = (player, client, track_id, title, position);
        Err("В этой сборке встроенный плеер Spotify недоступен.")
    }
}

#[tauri::command]
async fn yandex_status(
    client: State<'_, Arc<Client>>,
) -> Result<client::ConnectionStatus, ClientError> {
    request(client, Client::yandex_status).await
}

#[tauri::command]
async fn yandex_begin(
    app: AppHandle,
    client: State<'_, Arc<Client>>,
) -> Result<String, ClientError> {
    let (url, user_code) = request(client.clone(), Client::yandex_begin).await?;
    if app.opener().open_url(url.as_str(), None::<&str>).is_err() {
        let _ = request(client, Client::yandex_cancel).await;
        return Err(ClientError::YandexUnavailable);
    }
    Ok(user_code)
}

#[tauri::command]
async fn yandex_finish(client: State<'_, Arc<Client>>) -> Result<bool, ClientError> {
    request(client, Client::yandex_finish).await
}

#[tauri::command]
async fn yandex_cancel(client: State<'_, Arc<Client>>) -> Result<(), ClientError> {
    request(client, Client::yandex_cancel).await
}

#[tauri::command]
async fn yandex_import(client: State<'_, Arc<Client>>) -> Result<(), ClientError> {
    request(client, Client::yandex_import).await
}

#[tauri::command]
async fn yandex_disconnect(client: State<'_, Arc<Client>>) -> Result<(), ClientError> {
    request(client, Client::yandex_disconnect).await
}

#[tauri::command]
fn yandex_embedded_available() -> bool {
    cfg!(feature = "yandex-playback")
}

#[tauri::command]
async fn play_yandex(
    player: State<'_, audio::Playback>,
    client: State<'_, Arc<Client>>,
    track_id: String,
    title: String,
) -> Result<audio::Snapshot, &'static str> {
    #[cfg(feature = "yandex-playback")]
    {
        let client = Arc::clone(client.inner());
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
        let _ = (player, client, track_id, title);
        Err("В этой сборке встроенный плеер Яндекс Музыки недоступен.")
    }
}

#[tauri::command]
async fn sign_out(
    client: State<'_, Arc<Client>>,
    audio: State<'_, audio::Playback>,
) -> Result<(), ClientError> {
    let _ = audio.close_service().await;
    request(client, Client::sign_out).await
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
    client: State<'_, Arc<Client>>,
    guest: State<'_, Arc<Guest>>,
    local: bool,
    force: Option<bool>,
    revision: Option<i64>,
) -> Result<Option<LibraryView>, ClientError> {
    if local {
        request(guest, Guest::library).await.map(Some)
    } else {
        request(client, move |client| {
            client.library(force.unwrap_or(false), revision)
        })
        .await
    }
}

#[tauri::command]
async fn set_library_sort(
    client: State<'_, Arc<Client>>,
    guest: State<'_, Arc<Guest>>,
    local: bool,
    sort: player_library::Sort,
) -> Result<LibraryView, ClientError> {
    if local {
        request(guest, move |guest| guest.sort(sort)).await
    } else {
        request(client, move |client| client.sort(sort)).await
    }
}

#[tauri::command]
async fn music_library(
    client: State<'_, Arc<Client>>,
    guest: State<'_, Arc<Guest>>,
    local: bool,
) -> Result<player_library::Library, ClientError> {
    if local {
        request(guest, Guest::music_library).await
    } else {
        request(client, Client::music_library).await
    }
}

#[tauri::command]
async fn add_track(
    client: State<'_, Arc<Client>>,
    guest: State<'_, Arc<Guest>>,
    local: bool,
    revision: i64,
    link: String,
    title: String,
    artist: String,
) -> Result<Changed, ClientError> {
    let track = links::from_link(&link, &title, &artist)?;
    change_library(client, guest, local, revision, Change::Like { track }).await
}

#[tauri::command]
async fn set_hidden(
    client: State<'_, Arc<Client>>,
    sources: Vec<player_library::SourceId>,
    hidden: bool,
) -> Result<Vec<player_library::SourceId>, ClientError> {
    request(client, move |client| client.set_hidden(sources, hidden)).await
}

#[tauri::command]
async fn like_source(
    client: State<'_, Arc<Client>>,
    revision: i64,
    track: client::Track,
) -> Result<Changed, ClientError> {
    if !track.is_valid() {
        return Err(ClientError::InvalidTrack);
    }
    request(client, move |client| {
        client.change(revision, Change::Like { track })
    })
    .await
}

#[tauri::command]
async fn remove_track(
    client: State<'_, Arc<Client>>,
    guest: State<'_, Arc<Guest>>,
    local: bool,
    revision: i64,
    service: Service,
    track_id: String,
) -> Result<Changed, ClientError> {
    change_library(
        client,
        guest,
        local,
        revision,
        Change::Unlike { service, track_id },
    )
    .await
}

async fn change_library(
    client: State<'_, Arc<Client>>,
    guest: State<'_, Arc<Guest>>,
    local: bool,
    revision: i64,
    change: Change,
) -> Result<Changed, ClientError> {
    if local {
        request(guest, move |guest| guest.change(revision, change)).await
    } else {
        request(client, move |client| client.change(revision, change)).await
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let base_url = std::env::var("PLAYER_GUI_SERVER_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:8080".to_owned());
    let paths = std::env::args_os().skip(1).map(Into::into).collect();
    let audio = audio::Playback::start(paths).expect("Could not start local playback");
    tauri::Builder::default()
        .manage(audio)
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            let path = match std::env::var_os("PLAYER_GUI_GUEST_DB") {
                Some(path) => path.into(),
                None => app.path().app_local_data_dir()?.join("guest.sqlite3"),
            };
            app.manage(Arc::new(QueueStore(
                path.with_extension("playback.sqlite3"),
            )));
            app.manage(Arc::new(Guest::new(path)));
            let account_db = match std::env::var_os("PLAYER_GUI_ACCOUNT_DB") {
                Some(path) => path.into(),
                None => app
                    .path()
                    .app_local_data_dir()?
                    .join("account-cache.sqlite3"),
            };
            let client =
                Client::new(&base_url, Some(account_db)).expect("Invalid PLAYER_GUI_SERVER_URL");
            app.manage(Arc::new(client));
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
            flow_candidates,
            spotify_status,
            spotify_begin,
            spotify_finish,
            spotify_cancel,
            spotify_import,
            spotify_disconnect,
            youtube_frame::youtube_embedded_available,
            youtube_status,
            youtube_begin,
            youtube_finish,
            youtube_cancel,
            youtube_import,
            youtube_disconnect,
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
