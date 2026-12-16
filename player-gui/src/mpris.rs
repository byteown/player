//! Linux transport controls. Own a session bus name only during native playback.
use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
};
use tauri::{State, WebviewWindow, ipc::Channel};
use tokio::sync::Mutex;
use zbus::{
    Connection,
    connection::Builder,
    interface,
    zvariant::{ObjectPath, Value},
};

const PATH: &str = "/org/mpris/MediaPlayer2";

fn bus_name() -> String {
    format!(
        "org.mpris.MediaPlayer2.Player.instance{}",
        std::process::id()
    )
}

struct Root;

#[interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    #[zbus(property)]
    fn identity(&self) -> &str {
        "Player"
    }
    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        vec![]
    }
    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        vec![]
    }
}

struct Snapshot {
    title: String,
    status: &'static str,
    previous: bool,
    next: bool,
}

// Do not expose paths, provider IDs or account identifiers on the session bus.
fn track_path() -> ObjectPath<'static> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    ObjectPath::try_from(format!(
        "/org/mpris/MediaPlayer2/track/{}",
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
    .expect("numeric track path")
}

struct Transport {
    track: ObjectPath<'static>,
    events: Channel<String>,
    snapshot: Snapshot,
}

impl Transport {
    fn send(&self, action: &'static str) {
        let _ = self.events.send(action.into());
    }
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl Transport {
    fn play(&self) {
        if self.snapshot.status == "Paused" {
            self.send("play");
        }
    }
    fn pause(&self) {
        if self.snapshot.status == "Playing" {
            self.send("pause");
        }
    }
    fn play_pause(&self) {
        if self.snapshot.status == "Playing" {
            self.pause();
        } else {
            self.play();
        }
    }
    fn next(&self) {
        if self.can_go_next() {
            self.send("next");
        }
    }
    fn previous(&self) {
        if self.can_go_previous() {
            self.send("previous");
        }
    }
    fn stop(&self) {
        self.send("close");
    }

    #[zbus(property)]
    fn playback_status(&self) -> &str {
        self.snapshot.status
    }
    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_play(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_pause(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.snapshot.next
    }
    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.snapshot.previous
    }
    #[zbus(property)]
    fn can_seek(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn metadata(&self) -> HashMap<&str, Value<'_>> {
        HashMap::from([
            ("xesam:title", Value::from(self.snapshot.title.as_str())),
            ("mpris:trackid", Value::from(self.track.clone())),
        ])
    }
}

#[derive(Default)]
struct Session {
    events: Option<Channel<String>>,
    connection: Option<Connection>,
}

impl Session {
    async fn clear(&mut self) {
        if let Some(connection) = self.connection.take() {
            let _ = connection.close().await;
        }
    }

    async fn publish(&mut self, snapshot: Snapshot) -> zbus::Result<()> {
        if let Some(bus) = &self.connection
            && !bus.is_closed()
        {
            let iface = bus.object_server().interface::<_, Transport>(PATH).await?;
            let mut player = iface.get_mut().await;
            let old = std::mem::replace(&mut player.snapshot, snapshot);
            let emitter = iface.signal_emitter();
            if old.status != player.snapshot.status {
                player.playback_status_changed(emitter).await?;
            }
            if old.next != player.snapshot.next {
                player.can_go_next_changed(emitter).await?;
            }
            if old.previous != player.snapshot.previous {
                player.can_go_previous_changed(emitter).await?;
            }
            if old.title != player.snapshot.title {
                player.track = track_path();
                player.metadata_changed(emitter).await?;
            }
        } else {
            let events = self
                .events
                .clone()
                .ok_or(zbus::Error::Failure("No subscriber".into()))?;
            self.connection = Some(
                Builder::session()?
                    .serve_at(PATH, Root)?
                    .serve_at(
                        PATH,
                        Transport {
                            events,
                            snapshot,
                            track: track_path(),
                        },
                    )?
                    .name(bus_name())?
                    .build()
                    .await?,
            );
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct MediaKeys(Mutex<Session>);

#[tauri::command]
pub async fn subscribe_media(
    window: WebviewWindow,
    keys: State<'_, MediaKeys>,
    events: Channel<String>,
) -> Result<bool, ()> {
    if window.label() != "main" {
        return Ok(false);
    }
    let mut session = keys.0.lock().await;
    session.clear().await;
    session.events = Some(events);
    Ok(true)
}

#[tauri::command]
pub async fn update_media(
    window: WebviewWindow,
    keys: State<'_, MediaKeys>,
    title: String,
    status: String,
    previous: bool,
    next: bool,
) -> Result<bool, ()> {
    if window.label() != "main" {
        return Ok(false);
    }
    let mut session = keys.0.lock().await;
    let status = match status.as_str() {
        "playing" => "Playing",
        "paused" => "Paused",
        _ => "Stopped",
    };
    if title.is_empty() || title.len() > 4096 || status == "Stopped" {
        session.clear().await;
        return Ok(false);
    }
    if session
        .publish(Snapshot {
            title,
            status,
            previous,
            next,
        })
        .await
        .is_err()
    {
        session.clear().await;
        return Ok(false);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::ipc::InvokeResponseBody;
    use zbus::{Proxy, proxy::CacheProperties, zvariant::OwnedValue};

    #[test]
    #[ignore = "needs an isolated D-Bus session"]
    fn controls_follow_confirmed_playback() {
        tauri::async_runtime::block_on(async {
            let (tx, rx) = std::sync::mpsc::channel();
            let events = Channel::new(move |body| {
                let InvokeResponseBody::Json(json) = body else {
                    panic!("expected JSON")
                };
                tx.send(serde_json::from_str::<String>(&json).unwrap())
                    .unwrap();
                Ok(())
            });
            let mut session = Session {
                events: Some(events),
                connection: None,
            };
            session
                .publish(Snapshot {
                    title: "Трек".into(),
                    status: "Playing",
                    previous: false,
                    next: true,
                })
                .await
                .unwrap();
            let client = Connection::session().await.unwrap();
            let proxy = zbus::proxy::Builder::<Proxy<'_>>::new(&client)
                .destination(bus_name())
                .unwrap()
                .path(PATH)
                .unwrap()
                .interface("org.mpris.MediaPlayer2.Player")
                .unwrap()
                .cache_properties(CacheProperties::No)
                .build()
                .await
                .unwrap();
            assert_eq!(
                proxy
                    .get_property::<String>("PlaybackStatus")
                    .await
                    .unwrap(),
                "Playing"
            );
            let metadata: HashMap<String, OwnedValue> =
                proxy.get_property("Metadata").await.unwrap();
            assert_eq!(<&str>::try_from(&metadata["xesam:title"]).unwrap(), "Трек");
            for method in ["Previous", "Play", "Next", "PlayPause"] {
                proxy.call::<_, _, ()>(method, &()).await.unwrap();
            }
            assert_eq!(rx.try_iter().collect::<Vec<_>>(), ["next", "pause"]);
            assert_eq!(
                proxy
                    .get_property::<String>("PlaybackStatus")
                    .await
                    .unwrap(),
                "Playing"
            );
            session
                .publish(Snapshot {
                    title: "Другой".into(),
                    status: "Paused",
                    previous: true,
                    next: false,
                })
                .await
                .unwrap();
            assert_eq!(
                proxy
                    .get_property::<String>("PlaybackStatus")
                    .await
                    .unwrap(),
                "Paused"
            );
            let changed: HashMap<String, OwnedValue> =
                proxy.get_property("Metadata").await.unwrap();
            assert_ne!(metadata["mpris:trackid"], changed["mpris:trackid"]);
            for method in ["Next", "Pause", "Previous", "PlayPause", "Stop"] {
                proxy.call::<_, _, ()>(method, &()).await.unwrap();
            }
            assert_eq!(
                rx.try_iter().collect::<Vec<_>>(),
                ["previous", "play", "close"]
            );
            assert!(
                proxy
                    .call::<_, _, ()>("OpenUri", &("file:///example",))
                    .await
                    .is_err()
            );
            session.clear().await;
            assert!(proxy.call::<_, _, ()>("Play", &()).await.is_err());
        });
    }
}
