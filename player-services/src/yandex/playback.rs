use std::{
    collections::HashMap,
    io::Read,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

use md5::{Digest, Md5};
use player_core::{PartDecoder, PlaybackFailure, Player};
use player_library::{Service, SourceId};
use serde::Deserialize;
use url::Url;

use super::{API, CLIENT_HEADER, Id, ResultBody, Yandex, decode};
use crate::{Error, Playback, PlaybackCapabilities, PlaybackSession, PlayerEvent, PlayerState};

const MAX_XML: u64 = 32 * 1024;
const MAX_AUDIO: usize = 64 * 1024 * 1024;
const MAX_CANDIDATES: usize = 4;
const DIRECT_CACHE_TTL: Duration = Duration::from_secs(60);
const DIRECT_CACHE_MAX: usize = 16;

type PrefetchSlot = Arc<(Mutex<Option<Option<(String, Url)>>>, Condvar)>;

struct CachedDirect {
    codec: String,
    url: Url,
    expires_at: Instant,
}

fn api_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_recv_response(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .build()
            .into()
    })
}

fn cdn_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_recv_response(Some(Duration::from_secs(12)))
            .timeout_per_read(Some(Duration::from_secs(12)))
            .http_status_as_error(false)
            .build()
            .into()
    })
}

fn direct_cache() -> &'static Mutex<HashMap<String, CachedDirect>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedDirect>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn prefetch_inflight() -> &'static Mutex<HashMap<String, PrefetchSlot>> {
    static INFLIGHT: OnceLock<Mutex<HashMap<String, PrefetchSlot>>> = OnceLock::new();
    INFLIGHT.get_or_init(|| Mutex::new(HashMap::new()))
}

fn has_fresh_cached_direct(id: &str, now: Instant) -> bool {
    let Ok(mut guard) = direct_cache().lock() else {
        return false;
    };
    guard.retain(|_, entry| entry.expires_at > now);
    guard.contains_key(id)
}

fn get_cached_direct(id: &str, now: Instant) -> Option<(String, Url)> {
    let Ok(mut guard) = direct_cache().lock() else {
        return None;
    };
    guard.retain(|_, entry| entry.expires_at > now);
    guard
        .get(id)
        .map(|entry| (entry.codec.clone(), entry.url.clone()))
}

fn invalidate_cached_direct(id: &str) {
    if let Ok(mut guard) = direct_cache().lock() {
        guard.remove(id);
    }
}

fn store_cached_direct(id: String, codec: String, url: Url, now: Instant) {
    let Ok(mut guard) = direct_cache().lock() else {
        return;
    };
    guard.retain(|_, entry| entry.expires_at > now);
    if !guard.contains_key(&id)
        && guard.len() >= DIRECT_CACHE_MAX
        && let Some(oldest) = guard
            .iter()
            .min_by_key(|(_, entry)| entry.expires_at)
            .map(|(key, _)| key.clone())
    {
        guard.remove(&oldest);
    }
    guard.insert(
        id,
        CachedDirect {
            codec,
            url,
            expires_at: now + DIRECT_CACHE_TTL,
        },
    );
}

struct InflightGuard {
    id: String,
    slot: PrefetchSlot,
    resolved: Option<(String, Url)>,
}

impl InflightGuard {
    fn finish(&mut self, value: (String, Url)) {
        self.resolved = Some(value);
    }
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = prefetch_inflight().lock() {
            guard.remove(&self.id);
        }
        let (lock, cv) = &*self.slot;
        if let Ok(mut outcome) = lock.lock() {
            *outcome = Some(self.resolved.take());
        }
        cv.notify_all();
    }
}

fn begin_inflight_prefetch(id: &str) -> Option<PrefetchSlot> {
    let Ok(mut inflight) = prefetch_inflight().lock() else {
        return None;
    };
    if inflight.contains_key(id) {
        return None;
    }
    let slot = Arc::new((Mutex::new(None), Condvar::new()));
    inflight.insert(id.to_owned(), Arc::clone(&slot));
    Some(slot)
}

fn wait_for_inflight_prefetch(id: &str, aborted: &AtomicBool) -> Option<(String, Url)> {
    let slot = {
        let Ok(inflight) = prefetch_inflight().lock() else {
            return None;
        };
        inflight.get(id).cloned()?
    };
    let (lock, cv) = &*slot;
    let Ok(mut outcome) = lock.lock() else {
        return None;
    };
    let deadline = Instant::now() + Duration::from_secs(6);
    while outcome.is_none() {
        if aborted.load(Ordering::Acquire) || Instant::now() >= deadline {
            return None;
        }
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(20));
        outcome = cv.wait_timeout(outcome, wait).ok()?.0;
    }
    outcome.clone().flatten()
}

pub fn prefetch_with_token(access_token: String, track_id: String) {
    let Ok(id) = Id::String(track_id).into_id() else {
        return;
    };
    if has_fresh_cached_direct(&id, Instant::now()) {
        return;
    }
    let Some(slot) = begin_inflight_prefetch(&id) else {
        return;
    };

    let _ = thread::Builder::new()
        .name("yandex-prefetch".into())
        .spawn(move || {
            let mut guard = InflightGuard {
                id: id.clone(),
                slot,
                resolved: None,
            };
            let aborted = AtomicBool::new(false);
            let Ok(choices) = fetch_download_info(api_agent(), &access_token, &id, &aborted) else {
                return;
            };
            let Some(choice) = ordered_candidates(&choices).into_iter().next() else {
                return;
            };
            let Ok(url) = resolve_candidate_url(cdn_agent(), choice, &aborted) else {
                return;
            };
            store_cached_direct(id, choice.codec.clone(), url.clone(), Instant::now());
            guard.finish((choice.codec.clone(), url));
        });
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DownloadInfo {
    codec: String,
    bitrate_in_kbps: u32,
    download_info_url: String,
    #[serde(default)]
    preview: bool,
    #[serde(default)]
    direct: bool,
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
            seek: true,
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
        let SourceId::Remote {
            service: Service::YandexMusic,
            track_id,
        } = source
        else {
            return Err(Error::TrackUnavailable);
        };
        let access_token = self.access_token()?;
        start_with_token(access_token, track_id.clone(), position)
    }
}

pub fn start_with_token(
    access_token: String,
    track_id: String,
    position: Duration,
) -> Result<Box<dyn PlaybackSession>, Error> {
    start_session(access_token, track_id, position, None)
}

pub fn start_with_token_and_auth_reset(
    access_token: String,
    track_id: String,
    position: Duration,
    on_auth_error: Box<dyn FnOnce() + Send>,
) -> Result<Box<dyn PlaybackSession>, Error> {
    start_session(access_token, track_id, position, Some(on_auth_error))
}

fn start_session(
    access_token: String,
    track_id: String,
    position: Duration,
    on_auth_error: Option<Box<dyn FnOnce() + Send>>,
) -> Result<Box<dyn PlaybackSession>, Error> {
    let id = Id::String(track_id).into_id()?;
    let aborted = Arc::new(AtomicBool::new(false));
    let volume = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
    let paused = Arc::new(AtomicBool::new(false));
    let (sender, receiver) = mpsc::channel();

    let loader_aborted = Arc::clone(&aborted);
    let loader_volume = Arc::clone(&volume);
    let loader_paused = Arc::clone(&paused);
    thread::Builder::new()
        .name("yandex-load".into())
        .spawn(move || {
            let result = load_track(
                &access_token,
                &id,
                position,
                &loader_aborted,
                &loader_volume,
                &loader_paused,
            );
            if matches!(result, Err(Error::AuthorizationRequired))
                && let Some(reset) = on_auth_error
            {
                reset();
            }
            if !loader_aborted.load(Ordering::Acquire) {
                let _ = sender.send(result);
            }
        })
        .map_err(|_| Error::Unavailable)?;

    Ok(Box::new(YandexSession {
        aborted,
        volume,
        paused,
        ready: Some(receiver),
        player: None,
        duration: None,
        last_position: position,
        last_activity: Instant::now(),
        state: None,
        pending: None,
    }))
}

fn load_track(
    access_token: &str,
    id: &str,
    position: Duration,
    aborted: &Arc<AtomicBool>,
    volume: &AtomicU32,
    paused: &AtomicBool,
) -> Result<(Player, Option<Duration>), Error> {
    let started = Instant::now();
    if aborted.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    let api = api_agent();
    let cdn = cdn_agent();

    if let Some((codec, url)) = get_cached_direct(id, Instant::now()) {
        match stream_direct_url(
            cdn, id, &codec, url, position, aborted, volume, paused, true, 0, 0, started,
        ) {
            Ok(ready) => return Ok(ready),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(error) => {
                invalidate_cached_direct(id);
                eprintln!("yandex prefetched playback fallback for track {id}: {error:?}");
            }
        }
    } else if let Some((codec, url)) = wait_for_inflight_prefetch(id, aborted) {
        match stream_direct_url(
            cdn, id, &codec, url, position, aborted, volume, paused, true, 0, 0, started,
        ) {
            Ok(ready) => return Ok(ready),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(error) => {
                invalidate_cached_direct(id);
                eprintln!("yandex inflight prefetch fallback for track {id}: {error:?}");
            }
        }
    }
    if aborted.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }

    let info_start = Instant::now();
    let choices = match fetch_download_info(api, access_token, id, aborted) {
        Ok(choices) => choices,
        Err(error) => {
            if !matches!(error, Error::Cancelled) {
                eprintln!("yandex playback failed for track {id}: download-info: {error:?}");
            }
            return Err(error);
        }
    };
    let info_ms = info_start.elapsed().as_millis();
    let candidates = ordered_candidates(&choices);
    if candidates.is_empty() {
        eprintln!(
            "yandex playback failed for track {id}: no supported candidates (total={})",
            choices.len()
        );
        return Err(Error::TrackUnavailable);
    }

    let mut last_error = Error::TrackUnavailable;
    for choice in candidates.into_iter().take(MAX_CANDIDATES) {
        if aborted.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        match try_candidate(
            cdn, id, choice, position, aborted, volume, paused, info_ms, started,
        ) {
            Ok(ready) => return Ok(ready),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(error) => {
                eprintln!(
                    "yandex playback candidate failed for track {id} (codec={}): {error:?}",
                    choice.codec
                );
                last_error = error;
            }
        }
    }
    eprintln!("yandex playback failed for track {id}: exhausted: {last_error:?}");
    Err(last_error)
}

fn fetch_download_info(
    agent: &ureq::Agent,
    access_token: &str,
    id: &str,
    aborted: &AtomicBool,
) -> Result<Vec<DownloadInfo>, Error> {
    let url = format!("{API}/tracks/{id}/download-info");
    for attempt in 0..2 {
        if aborted.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        let result = agent
            .get(&url)
            .header("Authorization", format!("OAuth {access_token}"))
            .header("X-Yandex-Music-Client", CLIENT_HEADER)
            .call()
            .map_err(|_| Error::Unavailable)
            .and_then(decode::<ResultBody<Vec<DownloadInfo>>>);
        match result {
            Ok(body) => return Ok(body.result),
            Err(Error::Unavailable) if attempt == 0 => continue,
            Err(error) => return Err(error),
        }
    }
    Err(Error::Unavailable)
}

fn ordered_candidates(choices: &[DownloadInfo]) -> Vec<&DownloadInfo> {
    let mut mp3: Vec<&DownloadInfo> = choices
        .iter()
        .filter(|info| !info.preview && info.codec.eq_ignore_ascii_case("mp3"))
        .collect();
    mp3.sort_by_key(|a| std::cmp::Reverse(a.bitrate_in_kbps));

    let mut fallback: Vec<&DownloadInfo> = choices
        .iter()
        .filter(|info| {
            !info.preview
                && !info.codec.eq_ignore_ascii_case("mp3")
                && is_supported_codec(&info.codec)
        })
        .collect();
    fallback.sort_by_key(|a| std::cmp::Reverse(a.bitrate_in_kbps));

    mp3.extend(fallback);
    mp3
}

fn is_supported_codec(codec: &str) -> bool {
    let lower = codec.to_ascii_lowercase();
    lower == "mp3" || lower.contains("mp4") || lower.contains("aac") || lower.contains("flac")
}

fn codec_ext(codec: &str) -> &'static str {
    let lower = codec.to_ascii_lowercase();
    if lower == "mp3" {
        "mp3"
    } else if lower.contains("mp4") {
        "mp4"
    } else if lower.contains("flac") {
        "flac"
    } else {
        "aac"
    }
}

fn resolve_candidate_url(
    cdn_agent: &ureq::Agent,
    choice: &DownloadInfo,
    aborted: &AtomicBool,
) -> Result<Url, Error> {
    let metadata_url = allowed_url(&choice.download_info_url)?;
    if choice.direct {
        Ok(metadata_url)
    } else {
        let xml = retrieve(cdn_agent, metadata_url, aborted)?
            .into_body()
            .with_config()
            .limit(MAX_XML)
            .read_to_string()
            .map_err(|_| Error::InvalidResponse)?;
        direct_link(&xml, &choice.codec)
    }
}

#[allow(clippy::too_many_arguments)]
fn try_candidate(
    cdn_agent: &ureq::Agent,
    id: &str,
    choice: &DownloadInfo,
    position: Duration,
    aborted: &Arc<AtomicBool>,
    volume: &AtomicU32,
    paused: &AtomicBool,
    info_ms: u128,
    started: Instant,
) -> Result<(Player, Option<Duration>), Error> {
    let xml_start = Instant::now();
    let exact = resolve_candidate_url(cdn_agent, choice, aborted)?;
    let xml_ms = xml_start.elapsed().as_millis();
    if aborted.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    stream_direct_url(
        cdn_agent,
        id,
        &choice.codec,
        exact,
        position,
        aborted,
        volume,
        paused,
        false,
        info_ms,
        xml_ms,
        started,
    )
}

#[allow(clippy::too_many_arguments)]
fn stream_direct_url(
    cdn_agent: &ureq::Agent,
    id: &str,
    codec: &str,
    exact: Url,
    position: Duration,
    aborted: &Arc<AtomicBool>,
    volume: &AtomicU32,
    paused: &AtomicBool,
    cache_hit: bool,
    info_ms: u128,
    xml_ms: u128,
    started: Instant,
) -> Result<(Player, Option<Duration>), Error> {
    let http_start = Instant::now();
    let response = retrieve(cdn_agent, exact, aborted)?;
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default();
    if !valid_audio_content_type(content_type) {
        return Err(Error::InvalidResponse);
    }
    let length = response.body().content_length();
    if length.is_some_and(|n| n > MAX_AUDIO as u64) {
        return Err(Error::LimitReached);
    }
    let mut reader = response.into_body().into_reader();
    let mut prefix = [0; 8];
    reader
        .read_exact(&mut prefix)
        .map_err(|_| Error::InvalidResponse)?;
    let http_ms = http_start.elapsed().as_millis();
    let detected_ext = if &prefix[4..] == b"ftyp" {
        "mp4"
    } else {
        codec_ext(codec)
    };
    let probe_start = Instant::now();
    let stream = std::io::Cursor::new(prefix).chain(reader);
    let decoder =
        PartDecoder::from_progressive(stream, length, MAX_AUDIO, aborted.clone(), detected_ext)
            .map_err(|_| Error::InvalidResponse)?;
    let probe_ms = probe_start.elapsed().as_millis();
    if aborted.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    let open_start = Instant::now();
    let duration = decoder.duration();
    let initial_volume = f32::from_bits(volume.load(Ordering::Acquire));
    let player = Player::from_decoder_with_volume(decoder, initial_volume)
        .map_err(|_| Error::PlaybackDevice)?;
    if paused.load(Ordering::Acquire) && !player.is_paused() {
        player.toggle_pause();
    }
    if !position.is_zero() && duration.is_none_or(|total| position < total) {
        player.seek(position);
    }
    let open_ms = open_start.elapsed().as_millis();
    eprintln!(
        "yandex playback ready track={id} codec={codec} ext={detected_ext} cache={cache_hit} info_ms={info_ms} xml_ms={xml_ms} http_ms={http_ms} probe_ms={probe_ms} open_ms={open_ms} total_ms={}",
        started.elapsed().as_millis()
    );
    Ok((player, duration))
}

fn valid_audio_content_type(raw: &str) -> bool {
    let normalized = raw.trim().to_ascii_lowercase();
    let media_type = normalized.split(';').next().unwrap_or_default().trim();
    media_type.is_empty()
        || media_type.starts_with("audio/")
        || media_type == "application/octet-stream"
        || media_type == "binary/octet-stream"
        || media_type == "video/mp4"
}

fn retrieve(
    agent: &ureq::Agent,
    mut url: Url,
    aborted: &AtomicBool,
) -> Result<ureq::http::Response<ureq::Body>, Error> {
    for _ in 0..4 {
        if aborted.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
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
        ["yandex.net", "yandex.ru"].iter().any(|base| {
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

fn direct_link(xml: &str, codec: &str) -> Result<Url, Error> {
    let info: Descriptor = quick_xml::de::from_str(xml).map_err(|_| Error::InvalidResponse)?;
    let host = info.host.trim();
    let ts = info.ts.trim();
    let s = info.s.trim();
    let path = info
        .path
        .trim()
        .strip_prefix('/')
        .filter(|p| !p.is_empty() && !p.starts_with('/'))
        .ok_or(Error::InvalidResponse)?;
    if host.is_empty()
        || host.contains(|ch: char| !ch.is_ascii_alphanumeric() && ch != '.' && ch != '-')
        || ts.is_empty()
        || ts.len() > 64
        || !ts
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        || s.is_empty()
        || s.len() > 256
        || !s.bytes().all(|b| b.is_ascii_graphic())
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
    digest.update(s.as_bytes());
    let lower = codec.to_ascii_lowercase();
    let endpoint = if lower.contains("aac") {
        "get-aac"
    } else if lower.contains("flac") {
        "get-flac"
    } else if lower.contains("mp4") {
        "get-mp4"
    } else {
        "get-mp3"
    };
    allowed_url(&format!(
        "https://{host}/{endpoint}/{:x}/{ts}/{path}",
        digest.finalize()
    ))
}

type ReadyResult = Result<(Player, Option<Duration>), Error>;

struct YandexSession {
    aborted: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
    paused: Arc<AtomicBool>,
    ready: Option<Receiver<ReadyResult>>,
    player: Option<Player>,
    duration: Option<Duration>,
    last_position: Duration,
    last_activity: Instant,
    state: Option<PlayerState>,
    pending: Option<PlayerEvent>,
}

impl Drop for YandexSession {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

impl PlaybackSession for YandexSession {
    fn stop(&mut self) -> Result<(), Error> {
        self.aborted.store(true, Ordering::Release);
        self.ready.take();
        self.player.take();
        Ok(())
    }

    fn next_event(&mut self, timeout: Duration) -> Result<Option<PlayerEvent>, Error> {
        if let Some(event) = self.pending.take() {
            return Ok(Some(event));
        }
        let deadline = Instant::now() + timeout.min(Duration::from_secs(1));
        if self.player.is_none() {
            let Some(rx) = &self.ready else {
                return Ok(None);
            };
            let outcome = if timeout.is_zero() {
                match rx.try_recv() {
                    Ok(res) => Some(res),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => Some(Err(Error::Unavailable)),
                }
            } else {
                match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(res) => Some(res),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => Some(Err(Error::Unavailable)),
                }
            };
            match outcome {
                Some(Ok((player, duration))) => {
                    self.ready = None;
                    player.set_volume(f32::from_bits(self.volume.load(Ordering::Acquire)));
                    let want_paused = self.paused.load(Ordering::Acquire);
                    if player.is_paused() != want_paused {
                        player.toggle_pause();
                    }
                    self.duration = duration;
                    self.player = Some(player);
                    self.last_activity = Instant::now();
                    let initial_state = if want_paused {
                        PlayerState::Paused
                    } else {
                        PlayerState::Playing
                    };
                    self.state = Some(initial_state);
                    self.pending = Some(PlayerEvent::Position {
                        played: self.last_position,
                        duration: self.duration,
                    });
                    return Ok(Some(PlayerEvent::State(initial_state)));
                }
                Some(Err(error)) => {
                    self.ready = None;
                    let failed = PlayerState::Failed(error);
                    self.state = Some(failed);
                    return Ok(Some(PlayerEvent::State(failed)));
                }
                None => {
                    if self.state != Some(PlayerState::Loading) {
                        self.state = Some(PlayerState::Loading);
                        return Ok(Some(PlayerEvent::State(PlayerState::Loading)));
                    }
                    return Ok(None);
                }
            }
        }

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
        self.paused.store(paused, Ordering::Release);
        if let Some(player) = &self.player
            && player.is_paused() != paused
        {
            player.toggle_pause();
            self.last_activity = Instant::now();
        }
        Ok(())
    }

    fn seek(&mut self, position: Duration) -> Result<(), Error> {
        self.player
            .as_ref()
            .ok_or(Error::TrackUnavailable)?
            .seek(position);
        self.last_activity = Instant::now();
        Ok(())
    }

    fn volume(&mut self, level: f32) -> Result<(), Error> {
        if !level.is_finite() {
            return Err(Error::InvalidResponse);
        }
        let clamped = level.clamp(0.0, 1.0);
        self.volume.store(clamped.to_bits(), Ordering::Release);
        if let Some(player) = &self.player {
            player.set_volume(clamped);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_uses_provider_cdn_descriptors() {
        let xml = "<download-info><host>music.yandex.net</host><path>/song.mp3</path><ts>00062ab3f1</ts><s>fixture</s></download-info>";
        let url = direct_link(xml, "mp3").unwrap();
        assert_eq!(url.host_str(), Some("music.yandex.net"));
        assert!(url.path().starts_with("/get-mp3/"));
        assert!(url.path().ends_with("/00062ab3f1/song.mp3"));

        let aac_url = direct_link(xml, "aac-mp4").unwrap();
        assert!(aac_url.path().starts_with("/get-aac/"));

        let flac_url = direct_link(xml, "flac").unwrap();
        assert!(flac_url.path().starts_with("/get-flac/"));

        for good in [
            "https://s123.storage.yandex.net/track.mp3",
            "https://s1.storage.mds.yandex.net/track.mp3",
            "https://s1.mds.yandex.net/track.mp3",
            "https://s2.vla.storage.yandex.net/track.mp3",
            "https://strm.yandex.net/track.mp3",
            "https://music.yandex.ru/get-mp3/track.mp3",
            "https://cdn.yandex.ru/audio.mp4",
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
        assert!(direct_link(&xml.replace("music.yandex.net", "127.0.0.1"), "mp3").is_err());
        assert!(direct_link(&xml.replace("00062ab3f1", "bad!ts"), "mp3").is_err());
        for bad_path in [
            "/encraw/track.mp3",
            "/../track.mp3",
            "/song.mp3?x=1",
            "/song.mp3#frag",
        ] {
            assert!(
                direct_link(&xml.replace("/song.mp3", bad_path), "mp3").is_err(),
                "{bad_path}"
            );
        }
    }

    #[test]
    fn validates_audio_content_types_and_orders_candidates() {
        for valid in [
            "",
            "audio/mpeg",
            "audio/mp4; codecs=\"mp4a.40.2\"",
            "application/octet-stream",
            "binary/octet-stream",
            "video/mp4",
        ] {
            assert!(valid_audio_content_type(valid), "{valid}");
        }
        for invalid in ["text/html", "application/json", "application/xml"] {
            assert!(!valid_audio_content_type(invalid), "{invalid}");
        }

        let choices = vec![
            DownloadInfo {
                codec: "mp3".into(),
                bitrate_in_kbps: 128,
                download_info_url: "https://music.yandex.net/preview".into(),
                preview: true,
                direct: false,
            },
            DownloadInfo {
                codec: "flac-mp4".into(),
                bitrate_in_kbps: 1411,
                download_info_url: "https://music.yandex.net/flac".into(),
                preview: false,
                direct: true,
            },
            DownloadInfo {
                codec: "aac-mp4".into(),
                bitrate_in_kbps: 256,
                download_info_url: "https://music.yandex.net/aac".into(),
                preview: false,
                direct: true,
            },
            DownloadInfo {
                codec: "mp3".into(),
                bitrate_in_kbps: 192,
                download_info_url: "https://music.yandex.net/mp3-192".into(),
                preview: false,
                direct: false,
            },
            DownloadInfo {
                codec: "mp3".into(),
                bitrate_in_kbps: 320,
                download_info_url: "https://music.yandex.net/mp3-320".into(),
                preview: false,
                direct: false,
            },
        ];
        let ordered = ordered_candidates(&choices);
        let urls: Vec<&str> = ordered
            .iter()
            .map(|c| c.download_info_url.as_str())
            .collect();
        assert_eq!(
            urls,
            [
                "https://music.yandex.net/mp3-320",
                "https://music.yandex.net/mp3-192",
                "https://music.yandex.net/flac",
                "https://music.yandex.net/aac",
            ]
        );
    }

    #[test]
    fn session_accepts_volume_and_pause_while_loading_and_stops_cleanly() {
        let (_tx, rx) = mpsc::channel();
        let aborted = Arc::new(AtomicBool::new(false));
        let volume = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
        let paused = Arc::new(AtomicBool::new(false));
        let mut session = YandexSession {
            aborted: Arc::clone(&aborted),
            volume: Arc::clone(&volume),
            paused: Arc::clone(&paused),
            ready: Some(rx),
            player: None,
            duration: None,
            last_position: Duration::ZERO,
            last_activity: Instant::now(),
            state: None,
            pending: None,
        };
        assert_eq!(
            session.next_event(Duration::ZERO).unwrap(),
            Some(PlayerEvent::State(PlayerState::Loading))
        );
        assert_eq!(session.next_event(Duration::ZERO).unwrap(), None);
        session.volume(0.35).unwrap();
        assert!((f32::from_bits(volume.load(Ordering::Acquire)) - 0.35).abs() < 1e-6);
        session.set_paused(true).unwrap();
        assert!(paused.load(Ordering::Acquire));
        session.stop().unwrap();
        assert!(aborted.load(Ordering::Acquire));
    }

    #[test]
    fn direct_url_cache_respects_ttl_and_capacity_bound() {
        let base = Instant::now();
        let url = Url::parse("https://s1.storage.yandex.net/get-mp3/test.mp3").unwrap();
        if let Ok(mut guard) = direct_cache().lock() {
            guard.clear();
        }
        store_cached_direct("1001".into(), "mp3".into(), url.clone(), base);
        assert!(has_fresh_cached_direct(
            "1001",
            base + Duration::from_secs(10)
        ));
        assert!(!has_fresh_cached_direct(
            "1001",
            base + DIRECT_CACHE_TTL + Duration::from_secs(1)
        ));

        for i in 0..=DIRECT_CACHE_MAX {
            store_cached_direct(
                format!("200{i}"),
                "mp3".into(),
                url.clone(),
                base + Duration::from_secs(i as u64),
            );
        }
        let guard = direct_cache().lock().unwrap();
        assert_eq!(guard.len(), DIRECT_CACHE_MAX);
        assert!(!guard.contains_key("2000"));
        assert!(guard.contains_key(&format!("200{DIRECT_CACHE_MAX}")));
        drop(guard);

        let hit = get_cached_direct("2001", base + Duration::from_secs(5));
        assert_eq!(hit.as_ref().map(|(c, _)| c.as_str()), Some("mp3"));
        assert!(get_cached_direct("2001", base + Duration::from_secs(5)).is_some());
        invalidate_cached_direct("2001");
        assert!(get_cached_direct("2001", base + Duration::from_secs(5)).is_none());

        if let Ok(mut guard) = prefetch_inflight().lock() {
            guard.clear();
        }
        let slot = begin_inflight_prefetch("3001").unwrap();
        assert!(begin_inflight_prefetch("3001").is_none());
        let aborted = AtomicBool::new(false);
        let worker = thread::spawn(move || {
            let mut guard = InflightGuard {
                id: "3001".into(),
                slot,
                resolved: None,
            };
            thread::sleep(Duration::from_millis(20));
            guard.finish(("mp3".into(), url));
        });
        let awaited = wait_for_inflight_prefetch("3001", &aborted);
        worker.join().unwrap();
        assert_eq!(awaited.as_ref().map(|(c, _)| c.as_str()), Some("mp3"));
        assert!(begin_inflight_prefetch("3001").is_some());
        if let Ok(mut guard) = prefetch_inflight().lock() {
            guard.clear();
        }
    }
}
