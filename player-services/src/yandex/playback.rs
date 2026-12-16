use std::{
    io::{self, Read},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use md5::{Digest, Md5};
use player_core::{PartDecoder, PlaybackFailure, Player};
use player_library::{Service, SourceId};
use serde::Deserialize;
use url::Url;

use super::{Catalog, Id, Yandex};
use crate::{Error, Playback, PlaybackCapabilities, PlaybackSession, PlayerEvent, PlayerState};

const MAX_XML: u64 = 32 * 1024;
const MAX_AUDIO: u64 = 512 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DownloadInfo {
    codec: String,
    bitrate_in_kbps: u32,
    download_info_url: String,
    preview: bool,
}

#[derive(Deserialize)]
struct Descriptor {
    host: String,
    path: String,
    ts: String,
    s: String,
}

impl Playback for Yandex {
    fn capabilities(&self) -> PlaybackCapabilities {
        PlaybackCapabilities {
            embedded: true,
            pause: true,
            volume: true,
            background: true,
            ..Default::default()
        }
    }
    fn start(
        &mut self,
        source: &SourceId,
        position: Duration,
    ) -> Result<Box<dyn PlaybackSession>, Error> {
        if !position.is_zero() {
            return Err(Error::Unsupported);
        }
        let SourceId::Remote {
            service: Service::YandexMusic,
            track_id,
        } = source
        else {
            return Err(Error::TrackUnavailable);
        };
        let id = Id::String(track_id.clone()).into_id()?;
        let track = self.track(source)?;
        let choices: Vec<DownloadInfo> = self.get(&format!("tracks/{id}/download-info"), &[])?;
        let choice = choices
            .into_iter()
            .filter(|info| !info.preview && info.codec.eq_ignore_ascii_case("mp3"))
            .max_by_key(|info| info.bitrate_in_kbps)
            .ok_or(Error::TrackUnavailable)?;
        let agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_recv_response(Some(Duration::from_secs(8)))
            .timeout_per_read(Some(Duration::from_secs(4)))
            .http_status_as_error(false)
            .build()
            .into();
        let metadata_url = allowed_url(&choice.download_info_url)?;
        let xml = retrieve(&agent, metadata_url)?
            .into_body()
            .with_config()
            .limit(MAX_XML)
            .read_to_string()
            .map_err(|_| Error::InvalidResponse)?;
        let exact = direct_link(&xml)?;
        let response = retrieve(&agent, exact)?;
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .unwrap_or_default();
        if !valid_audio_content_type(content_type) {
            return Err(Error::InvalidResponse);
        }
        let reader = response.into_body().into_reader();
        let limited = LimitedRead {
            inner: Mutex::new(Box::new(reader)),
            remaining: MAX_AUDIO,
        };
        let decoder =
            PartDecoder::from_reader(limited, Some("mp3")).map_err(|_| Error::InvalidResponse)?;
        let duration = track
            .metadata
            .duration_ms
            .map(Duration::from_millis)
            .or(decoder.duration());
        let player = Player::from_decoder(decoder).map_err(|_| Error::PlaybackDevice)?;
        Ok(Box::new(YandexSession {
            player: Some(player),
            duration,
            last_position: Duration::ZERO,
            last_activity: Instant::now(),
            state: None,
            pending: None,
        }))
    }
}

fn valid_audio_content_type(raw: &str) -> bool {
    let normalized = raw.trim().to_ascii_lowercase();
    let media_type = normalized.split(';').next().unwrap_or_default().trim();
    media_type.starts_with("audio/") || media_type == "application/octet-stream"
}

fn retrieve(agent: &ureq::Agent, mut url: Url) -> Result<ureq::http::Response<ureq::Body>, Error> {
    for _ in 0..4 {
        let response = agent
            .get(url.as_str())
            .call()
            .map_err(|_| Error::Unavailable)?;
        match response.status().as_u16() {
            200 => return Ok(response),
            301 | 302 | 303 | 307 | 308 => {
                let location = response
                    .headers()
                    .get("Location")
                    .and_then(|h| h.to_str().ok())
                    .ok_or(Error::InvalidResponse)?;
                let target = url.join(location).map_err(|_| Error::InvalidResponse)?;
                url = allowed_url(target.as_str())?;
            }
            401 | 403 | 404 | 410 => return Err(Error::TrackUnavailable),
            429 => return Err(Error::RateLimited { retry_after: None }),
            500..=599 => return Err(Error::Unavailable),
            _ => return Err(Error::InvalidResponse),
        }
    }
    Err(Error::InvalidResponse)
}

fn allowed_url(value: &str) -> Result<Url, Error> {
    let url = Url::parse(value).map_err(|_| Error::InvalidResponse)?;
    let allowed = url.host_str().is_some_and(|host| {
        [
            "music.yandex.net",
            "storage.yandex.net",
            "storage.mds.yandex.net",
            "strm.yandex.net",
        ]
        .iter()
        .any(|base| {
            host == *base
                || host
                    .strip_suffix(base)
                    .is_some_and(|part| part.ends_with('.'))
        })
    });
    if url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && allowed
    {
        Ok(url)
    } else {
        Err(Error::InvalidResponse)
    }
}

fn direct_link(xml: &str) -> Result<Url, Error> {
    let info: Descriptor = quick_xml::de::from_str(xml).map_err(|_| Error::InvalidResponse)?;
    let path = info
        .path
        .strip_prefix('/')
        .filter(|s| !s.is_empty() && !s.starts_with('/'))
        .ok_or(Error::InvalidResponse)?;
    if info.host.is_empty()
        || info
            .host
            .contains(|ch: char| !ch.is_ascii_alphanumeric() && ch != '.' && ch != '-')
        || info.ts.is_empty()
        || info.ts.len() > 24
        || !info.ts.bytes().all(|b| b.is_ascii_digit())
        || info.s.is_empty()
        || info.s.len() > 128
        || path.contains(['\\', '?', '#'])
        || path
            .split('/')
            .any(|part| matches!(part, "encraw" | "." | ".."))
        || !path.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(Error::InvalidResponse);
    }
    // Legacy Yandex Music download-info descriptors hand the authorized
    // client the CDN path and a short-lived signing component (MarshalX).
    let mut digest = Md5::new();
    digest.update(b"XGRlBW9FXlekgbPrRHuSiA");
    digest.update(path.as_bytes());
    digest.update(info.s.as_bytes());
    allowed_url(&format!(
        "https://{}/get-mp3/{:x}/{}/{path}",
        info.host,
        digest.finalize(),
        info.ts
    ))
}

struct LimitedRead {
    inner: Mutex<Box<dyn Read + Send>>,
    remaining: u64,
}
impl Read for LimitedRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let size = buf.len().min(self.remaining as usize);
        if size == 0 {
            return Err(io::Error::other("Audio response exceeds limit"));
        }
        let inner = self
            .inner
            .get_mut()
            .map_err(|_| io::Error::other("Audio reader unavailable"))?;
        let read = inner.read(&mut buf[..size])?;
        self.remaining -= read as u64;
        Ok(read)
    }
}

struct YandexSession {
    player: Option<Player>,
    duration: Option<Duration>,
    last_position: Duration,
    last_activity: Instant,
    state: Option<PlayerState>,
    pending: Option<PlayerEvent>,
}

impl PlaybackSession for YandexSession {
    fn stop(&mut self) -> Result<(), Error> {
        self.player.take();
        Ok(())
    }
    fn next_event(&mut self, timeout: Duration) -> Result<Option<PlayerEvent>, Error> {
        if let Some(event) = self.pending.take() {
            return Ok(Some(event));
        }
        let deadline = Instant::now() + timeout.min(Duration::from_secs(1));
        loop {
            let Some(player) = &self.player else {
                return Ok(None);
            };
            let position = player.position();
            let moved = position != self.last_position;
            if moved {
                self.last_position = position;
                self.last_activity = Instant::now();
            }
            let state = match player.failure() {
                Some(PlaybackFailure::Output) => PlayerState::Failed(Error::PlaybackDevice),
                Some(PlaybackFailure::Decode) => PlayerState::Failed(Error::Unavailable),
                None if player.is_finished() => PlayerState::Finished,
                None if player.is_paused() => PlayerState::Paused,
                None if position.is_zero() => PlayerState::Loading,
                None if self.last_activity.elapsed() > Duration::from_millis(300) => {
                    PlayerState::Buffering
                }
                None => PlayerState::Playing,
            };
            let event = moved.then_some(PlayerEvent::Position {
                played: position,
                duration: self.duration,
            });
            if self.state != Some(state) {
                self.state = Some(state);
                self.pending = event;
                return Ok(Some(PlayerEvent::State(state)));
            }
            if event.is_some() || Instant::now() >= deadline {
                return Ok(event);
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    fn set_paused(&mut self, paused: bool) -> Result<(), Error> {
        let player = self.player.as_ref().ok_or(Error::TrackUnavailable)?;
        if player.is_paused() != paused {
            player.toggle_pause();
            self.last_activity = Instant::now();
        }
        Ok(())
    }
    fn volume(&mut self, level: f32) -> Result<(), Error> {
        if !level.is_finite() {
            return Err(Error::InvalidResponse);
        }
        self.player
            .as_ref()
            .ok_or(Error::TrackUnavailable)?
            .set_volume(level);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_uses_provider_cdn_descriptors() {
        let xml = "<download-info><host>music.yandex.net</host><path>/song.mp3</path><ts>123</ts><s>fixture</s></download-info>";
        let url = direct_link(xml).unwrap();
        assert_eq!(url.host_str(), Some("music.yandex.net"));
        assert!(url.path().ends_with("/123/song.mp3"));
        for good in [
            "https://s123.storage.yandex.net/track.mp3",
            "https://s1.storage.mds.yandex.net/track.mp3",
            "https://strm.yandex.net/track.mp3",
        ] {
            assert!(allowed_url(good).is_ok(), "{good}");
        }
        for bad in [
            "http://music.yandex.net/a",
            "https://music.yandex.net.evil.example/a",
            "https://music.yandex.net@127.0.0.1/a",
            "https://storage.yandex.net:444/a",
        ] {
            assert!(matches!(allowed_url(bad), Err(Error::InvalidResponse)));
        }
        assert!(direct_link(&xml.replace("music.yandex.net", "127.0.0.1")).is_err());
        for bad_path in [
            "/encraw/track.mp3",
            "/../track.mp3",
            "/song.mp3?x=1",
            "/song.mp3#frag",
        ] {
            assert!(
                direct_link(&xml.replace("/song.mp3", bad_path)).is_err(),
                "{bad_path}"
            );
        }
        assert!(valid_audio_content_type("Audio/MPEG; charset=binary"));
        assert!(valid_audio_content_type(" application/octet-stream "));
        assert!(!valid_audio_content_type("text/html; charset=utf-8"));
    }
}
