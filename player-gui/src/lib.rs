mod client;
mod links;

use std::sync::Arc;

use tauri::{AppHandle, State};
use tauri_plugin_opener::OpenerExt;

use crate::client::{Change, Changed, Client, ClientError, Library, Service};

#[tauri::command]
async fn sign_in(
    client: State<'_, Arc<Client>>,
    login: String,
    password: String,
) -> Result<Library, ClientError> {
    request(client, move |client| client.sign_in(login, password)).await
}

#[tauri::command]
async fn sign_out(client: State<'_, Arc<Client>>) -> Result<(), ClientError> {
    request(client, Client::sign_out).await
}

#[tauri::command]
async fn library(client: State<'_, Arc<Client>>) -> Result<Library, ClientError> {
    request(client, Client::library).await
}

#[tauri::command]
async fn add_track(
    client: State<'_, Arc<Client>>,
    revision: i64,
    link: String,
    title: String,
    artist: String,
) -> Result<Changed, ClientError> {
    let track = links::from_link(&link, &title, &artist)?;
    request(client, move |client| {
        client.change(revision, Change::Like { track })
    })
    .await
}

#[tauri::command]
async fn remove_track(
    client: State<'_, Arc<Client>>,
    revision: i64,
    service: Service,
    track_id: String,
) -> Result<Changed, ClientError> {
    request(client, move |client| {
        client.change(revision, Change::Unlike { service, track_id })
    })
    .await
}

#[tauri::command]
fn open_track(app: AppHandle, service: Service, track_id: String) -> Result<(), ClientError> {
    let url = links::source_url(service, &track_id)?;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|_| ClientError::Unexpected)
}

async fn request<T: Send + 'static>(
    client: State<'_, Arc<Client>>,
    operation: impl FnOnce(&Client) -> Result<T, ClientError> + Send + 'static,
) -> Result<T, ClientError> {
    let client = Arc::clone(client.inner());
    tauri::async_runtime::spawn_blocking(move || operation(&client))
        .await
        .map_err(|_| ClientError::Unexpected)?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let base_url = std::env::var("PLAYER_GUI_SERVER_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:8080".to_owned());
    let client = Client::new(&base_url).expect("Invalid PLAYER_GUI_SERVER_URL");
    tauri::Builder::default()
        .manage(Arc::new(client))
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            sign_in,
            sign_out,
            library,
            add_track,
            remove_track,
            open_track
        ])
        .run(tauri::generate_context!())
        .expect("Could not start Player");
}
