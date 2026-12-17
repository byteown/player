use std::{
    sync::{
        Arc, Once,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use librespot_core::{
    Session, SessionConfig, SpotifyId, SpotifyUri, authentication::Credentials, error::ErrorKind,
};
use librespot_playback::{
    audio_backend::{Sink, SinkError, SinkResult},
    config::{PlayerConfig, VolumeCtrl},
    convert::Converter,
    decoder::AudioPacket,
    mixer::{Mixer, MixerConfig, softmixer::SoftMixer},
    player::{Player, PlayerEvent as SpotifyEvent, PlayerEventChannel},
};
use librespot_protocol::metadata::{Restriction, Track as ProtoTrack};
use player_library::{Service, SourceId};
use protobuf::Message;
use rtrb::{Producer, RingBuffer};
use tokio::runtime::Runtime;

use super::{Spotify, now, valid_id};
use crate::{Error, Playback, PlaybackCapabilities, PlaybackSession, PlayerEvent, PlayerState};

const RATE: u32 = 44_100;
const SAMPLES: usize = RATE as usize / 5 * 2;
static TLS_INIT: Once = Once::new();

pub(crate) fn ensure_crypto_provider() {
    TLS_INIT.call_once(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

pub(super) async fn connect_session(client_id: &str, access: &str) -> Result<Session, Error> {
    ensure_crypto_provider();
    let config = SessionConfig {
        client_id: client_id.to_owned(),
        autoplay: Some(false),
        ..Default::default()
    };
    let session = Session::new(config, None);
    let connected = tokio::time::timeout(
        Duration::from_secs(15),
        session.connect(Credentials::with_access_token(access.to_owned()), false),
    )
    .await
    .map_err(|_| Error::Unavailable)?;
    if let Err(err) = connected {
        session.shutdown();
        return Err(map_session_error(&err));
    }
    Ok(session)
}

pub(super) fn map_session_error(err: &librespot_core::Error) -> Error {
    match err.kind {
        ErrorKind::Unauthenticated | ErrorKind::PermissionDenied => Error::AuthorizationRequired,
        ErrorKind::ResourceExhausted => Error::RateLimited { retry_after: None },
        _ => Error::Unavailable,
    }
}

pub(super) fn resolve_username(client_id: &str, access: &str) -> Result<String, Error> {
    ensure_crypto_provider();
    let client_id = client_id.to_owned();
    let access = access.to_owned();
    thread::Builder::new()
        .name("spotify-profile".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| Error::Unavailable)?;
            runtime.block_on(async {
                let session = connect_session(&client_id, &access).await?;
                let username = session.username();
                session.shutdown();
                Ok(username)
            })
        })
        .map_err(|_| Error::Unavailable)?
        .join()
        .map_err(|_| Error::Unavailable)?
}

async fn wait_for_session_ready(session: &Session) {
    // DispatchTask populates country and product attributes asynchronously after
    // Session::connect returns; loading before CountryCode arrives fails availability checks.
    for _ in 0..150 {
        if session.is_invalid() || !session.country().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    if !session.country().is_empty() && session.get_user_attribute("catalogue").is_none() {
        for _ in 0..15 {
            if session.is_invalid() || session.get_user_attribute("catalogue").is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

fn country_list_contains(codes: &str, country: &str) -> bool {
    country.len() == 2
        && codes
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .any(|pair| pair.eq_ignore_ascii_case(country.as_bytes()))
}

fn is_track_allowed_in_country(
    restrictions: &[Restriction],
    country: &str,
    catalogue: &str,
) -> bool {
    for restriction in restrictions
        .iter()
        .filter(|r| r.catalogue_str.iter().any(|c| c == catalogue))
    {
        if restriction.has_countries_allowed() {
            return country_list_contains(restriction.countries_allowed(), country);
        }
        if restriction.has_countries_forbidden() {
            return !country_list_contains(restriction.countries_forbidden(), country);
        }
    }
    true
}

fn alternative_track_uri(alt: &ProtoTrack) -> Option<SpotifyUri> {
    let id = SpotifyId::from_raw(alt.gid()).ok()?;
    Some(SpotifyUri::Track { id })
}

async fn resolve_playable_uri(session: &Session, uri: SpotifyUri) -> SpotifyUri {
    let country = session.country();
    if country.is_empty() {
        return uri;
    }
    let catalogue = session
        .get_user_attribute("catalogue")
        .unwrap_or_else(|| String::from("premium"));
    let Ok(Ok(raw)) = tokio::time::timeout(
        Duration::from_secs(8),
        session.spclient().get_track_metadata(&uri),
    )
    .await
    else {
        return uri;
    };
    let Ok(proto) = ProtoTrack::parse_from_bytes(&raw) else {
        return uri;
    };
    if !proto.file.is_empty()
        && is_track_allowed_in_country(&proto.restriction, &country, &catalogue)
    {
        return uri;
    }
    for alt in proto.alternative.iter().take(6) {
        let Some(alt_uri) = alternative_track_uri(alt) else {
            continue;
        };
        if !alt.file.is_empty()
            && is_track_allowed_in_country(&alt.restriction, &country, &catalogue)
        {
            return alt_uri;
        }
        let Ok(Ok(alt_raw)) = tokio::time::timeout(
            Duration::from_secs(6),
            session.spclient().get_track_metadata(&alt_uri),
        )
        .await
        else {
            continue;
        };
        if let Ok(alt_proto) = ProtoTrack::parse_from_bytes(&alt_raw)
            && !alt_proto.file.is_empty()
            && is_track_allowed_in_country(&alt_proto.restriction, &country, &catalogue)
        {
            return alt_uri;
        }
    }
    uri
}

impl Playback for Spotify {
    fn capabilities(&self) -> PlaybackCapabilities {
        PlaybackCapabilities {
            embedded: true,
            pause: true,
            seek: true,
            volume: true,
            background: true,
            visual_surface_required: false,
        }
    }

    fn start(
        &mut self,
        source: &SourceId,
        position: Duration,
    ) -> Result<Box<dyn PlaybackSession>, Error> {
        let SourceId::Remote {
            service: Service::Spotify,
            track_id,
        } = source
        else {
            return Err(Error::TrackUnavailable);
        };
        ensure_crypto_provider();
        if !valid_id(track_id) {
            return Err(Error::TrackUnavailable);
        }
        let uri = SpotifyUri::from_uri(&format!("spotify:track:{track_id}"))
            .map_err(|_| Error::TrackUnavailable)?;
        if self.session()?.expires_at <= now().saturating_add(30) {
            self.refresh()?;
        }
        let access = self.session()?.access.clone();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|_| Error::Unavailable)?;
        let config = SessionConfig {
            client_id: self.client_id.clone(),
            autoplay: Some(false),
            ..Default::default()
        };
        let (session, playable_uri) = runtime.block_on(async {
            let session = Session::new(config, None);
            let result = tokio::time::timeout(
                Duration::from_secs(12),
                session.connect(Credentials::with_access_token(access), false),
            )
            .await
            .map_err(|_| Error::Unavailable)?;
            result.map_err(|_| Error::AuthorizationRequired)?;
            wait_for_session_ready(&session).await;
            let playable_uri = resolve_playable_uri(&session, uri).await;
            Ok::<_, Error>((session, playable_uri))
        })?;
        let mixer = SoftMixer::open(MixerConfig {
            volume_ctrl: VolumeCtrl::Linear,
            ..Default::default()
        })
        .map_err(|_| Error::PlaybackDevice)?;
        mixer.set_volume(u16::MAX);
        let shared = Arc::new(OutputState::default());
        let target = shared.clone();
        let player = Player::new(
            PlayerConfig {
                position_update_interval: Some(Duration::from_millis(250)),
                ..Default::default()
            },
            session.clone(),
            mixer.get_soft_volume(),
            move || Box::new(AudioSink::new(target)),
        );
        let events = player.get_player_event_channel();
        player.load(playable_uri, true, milliseconds(position));
        Ok(Box::new(NativeSession {
            _runtime: runtime,
            session,
            player: Some(player),
            events,
            shared,
            mixer,
            pending: None,
            ended: None,
            fatal: false,
            duration: None,
        }))
    }
}

fn volume_gain(level: f32) -> f32 {
    if !level.is_finite() || level <= 0.0 {
        0.0
    } else if level >= 1.0 {
        1.0
    } else {
        level.clamp(0.0, 1.0).powf(2.2)
    }
}

fn milliseconds(time: Duration) -> u32 {
    u32::try_from(time.as_millis()).unwrap_or(u32::MAX)
}

struct NativeSession {
    _runtime: Runtime,
    session: Session,
    player: Option<Arc<Player>>,
    events: PlayerEventChannel,
    shared: Arc<OutputState>,
    mixer: SoftMixer,
    pending: Option<PlayerEvent>,
    ended: Option<Instant>,
    fatal: bool,
    duration: Option<Duration>,
}

impl NativeSession {
    fn position(&self, ms: u32) -> PlayerEvent {
        PlayerEvent::Position {
            played: Duration::from_millis(ms.into()),
            duration: self.duration,
        }
    }

    fn player(&self) -> Result<&Player, Error> {
        self.player.as_deref().ok_or(Error::TrackUnavailable)
    }
}

impl PlaybackSession for NativeSession {
    fn stop(&mut self) -> Result<(), Error> {
        self.shared.aborted.store(true, Ordering::Release);
        if let Some(player) = self.player.take() {
            player.stop();
            self.session.shutdown();
            drop(player);
        }
        Ok(())
    }

    fn next_event(&mut self, timeout: Duration) -> Result<Option<PlayerEvent>, Error> {
        if self.shared.failed.load(Ordering::Acquire) && !self.fatal {
            self.fatal = true;
            return Ok(Some(PlayerEvent::State(PlayerState::Failed(
                Error::PlaybackDevice,
            ))));
        }
        if self.fatal || self.player.is_none() {
            return Ok(None);
        }
        if let Some(event) = self.pending.take() {
            return Ok(Some(event));
        }
        if let Some(until) = self.ended
            && (self.shared.samples.load(Ordering::Acquire) == 0 || Instant::now() >= until)
        {
            self.fatal = true;
            return Ok(Some(PlayerEvent::State(PlayerState::Finished)));
        }
        let deadline = Instant::now() + timeout.min(Duration::from_secs(1));
        loop {
            let event = if timeout.is_zero() {
                self.events.try_recv().ok()
            } else {
                self._runtime.block_on(async {
                    tokio::time::timeout(
                        deadline.saturating_duration_since(Instant::now()),
                        self.events.recv(),
                    )
                    .await
                    .ok()
                    .flatten()
                })
            };
            let Some(event) = event else {
                return Ok(None);
            };
            match event {
                SpotifyEvent::Loading { .. } => {
                    return Ok(Some(PlayerEvent::State(PlayerState::Loading)));
                }
                SpotifyEvent::Playing { position_ms, .. } => {
                    self.pending = Some(self.position(position_ms));
                    return Ok(Some(PlayerEvent::State(PlayerState::Playing)));
                }
                SpotifyEvent::Paused { position_ms, .. } => {
                    self.pending = Some(self.position(position_ms));
                    return Ok(Some(PlayerEvent::State(PlayerState::Paused)));
                }
                SpotifyEvent::TrackChanged { audio_item } => {
                    self.duration = Some(Duration::from_millis(audio_item.duration_ms.into()));
                }
                SpotifyEvent::Seeked { position_ms, .. }
                | SpotifyEvent::PositionChanged { position_ms, .. }
                | SpotifyEvent::PositionCorrection { position_ms, .. } => {
                    return Ok(Some(self.position(position_ms)));
                }
                SpotifyEvent::EndOfTrack { .. } => {
                    self.ended = Some(Instant::now() + Duration::from_millis(500));
                    return Ok(None);
                }
                SpotifyEvent::Unavailable { track_id, .. } => {
                    eprintln!(
                        "spotify playback unavailable: track={track_id} country={} catalogue={:?}",
                        self.session.country(),
                        self.session.get_user_attribute("catalogue")
                    );
                    self.fatal = true;
                    return Ok(Some(PlayerEvent::State(PlayerState::Failed(
                        Error::TrackUnavailable,
                    ))));
                }
                SpotifyEvent::SessionDisconnected { .. } => {
                    self.fatal = true;
                    return Ok(Some(PlayerEvent::State(PlayerState::Failed(
                        Error::Unavailable,
                    ))));
                }
                _ => {}
            }
        }
    }

    fn set_paused(&mut self, paused: bool) -> Result<(), Error> {
        if paused {
            self.player()?.pause();
        } else {
            self.player()?.play();
        }
        Ok(())
    }

    fn seek(&mut self, position: Duration) -> Result<(), Error> {
        self.player()?.seek(milliseconds(position));
        Ok(())
    }

    fn volume(&mut self, level: f32) -> Result<(), Error> {
        if !level.is_finite() {
            return Err(Error::InvalidResponse);
        }
        let gain = volume_gain(level.clamp(0.0, 1.0));
        self.mixer
            .set_volume((gain * f32::from(u16::MAX)).round() as u16);
        Ok(())
    }
}

impl Drop for NativeSession {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[derive(Default)]
struct OutputState {
    aborted: AtomicBool,
    failed: AtomicBool,
    samples: AtomicUsize,
}

struct AudioSink {
    stream: Option<cpal::Stream>,
    producer: Option<Producer<f32>>,
    shared: Arc<OutputState>,
}

impl AudioSink {
    fn new(shared: Arc<OutputState>) -> Self {
        Self {
            stream: None,
            producer: None,
            shared,
        }
    }

    fn open(&mut self) -> SinkResult<()> {
        self.stop()?;
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| SinkError::NotConnected("No output device".into()))?;
        let output_channels = device
            .default_output_config()
            .ok()
            .map(|config| config.channels())
            .filter(|&channels| channels == 1)
            .unwrap_or(2);
        #[cfg(target_os = "linux")]
        let buffer_size = if host.id() == cpal::HostId::PulseAudio {
            cpal::BufferSize::Fixed(1024)
        } else {
            cpal::BufferSize::Default
        };
        #[cfg(not(target_os = "linux"))]
        let buffer_size = cpal::BufferSize::Default;
        let (producer, mut consumer) = RingBuffer::<f32>::new(SAMPLES);
        let state = self.shared.clone();
        let failure = self.shared.clone();
        let stream = device
            .build_output_stream(
                cpal::StreamConfig {
                    channels: output_channels,
                    sample_rate: RATE,
                    buffer_size,
                },
                move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    let consumed = fill_output_buffer(
                        out,
                        output_channels,
                        &mut consumer,
                        state.aborted.load(Ordering::Acquire),
                    );
                    if consumed > 0 {
                        state.samples.fetch_sub(consumed, Ordering::Release);
                    }
                },
                move |_: cpal::Error| {
                    failure.failed.store(true, Ordering::Release);
                },
                None,
            )
            .map_err(|e| SinkError::ConnectionRefused(e.to_string()))?;
        stream
            .play()
            .map_err(|e| SinkError::StateChange(e.to_string()))?;
        self.stream = Some(stream);
        self.producer = Some(producer);
        Ok(())
    }
}

fn fill_output_buffer(
    out: &mut [f32],
    output_channels: u16,
    consumer: &mut rtrb::Consumer<f32>,
    aborted: bool,
) -> usize {
    if aborted {
        out.fill(0.0);
        return 0;
    }
    let mut consumed = 0;
    if output_channels == 1 {
        for sample in out {
            if consumer.slots() >= 2 {
                let left = consumer.pop().unwrap_or(0.0);
                let right = consumer.pop().unwrap_or(0.0);
                consumed += 2;
                *sample = left * 0.5 + right * 0.5;
            } else {
                *sample = 0.0;
            }
        }
    } else {
        for sample in out {
            *sample = consumer
                .pop()
                .inspect(|_| {
                    consumed += 1;
                })
                .unwrap_or(0.0);
        }
    }
    consumed
}

impl Sink for AudioSink {
    fn start(&mut self) -> SinkResult<()> {
        let result = self.open();
        if result.is_err() {
            self.shared.failed.store(true, Ordering::Release);
        }
        result
    }

    fn stop(&mut self) -> SinkResult<()> {
        self.stream.take();
        self.producer.take();
        self.shared.samples.store(0, Ordering::Release);
        Ok(())
    }

    fn write(&mut self, packet: AudioPacket, _: &mut Converter) -> SinkResult<()> {
        let AudioPacket::Samples(samples) = packet else {
            return Err(SinkError::InvalidParams("PCM samples required".into()));
        };
        let producer = self
            .producer
            .as_mut()
            .ok_or_else(|| SinkError::NotConnected("No active stream".into()))?;
        for sample in samples {
            while producer.is_full() {
                if self.shared.aborted.load(Ordering::Acquire)
                    || self.shared.failed.load(Ordering::Acquire)
                {
                    return Err(SinkError::OnWrite("Output unavailable".into()));
                }
                thread::sleep(Duration::from_millis(2));
            }
            if self.shared.aborted.load(Ordering::Acquire)
                || self.shared.failed.load(Ordering::Acquire)
            {
                return Err(SinkError::OnWrite("Output unavailable".into()));
            }
            self.shared.samples.fetch_add(1, Ordering::Release);
            if producer.push(sample as f32).is_err() {
                self.shared.samples.fetch_sub(1, Ordering::Release);
                return Err(SinkError::OnWrite("Output buffer is full".into()));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_stereo_and_mono_buffers_and_aborts_cleanly() {
        let (mut producer, mut consumer) = RingBuffer::<f32>::new(8);
        for sample in [0.75_f32, 0.25, 0.25, -0.25] {
            producer.push(sample).unwrap();
        }
        let mut mono = [0.0_f32; 3];
        assert_eq!(fill_output_buffer(&mut mono, 1, &mut consumer, false), 4);
        assert_eq!(mono, [0.5, 0.0, 0.0]);

        for sample in [0.1_f32, -0.2] {
            producer.push(sample).unwrap();
        }
        let mut stereo = [0.0_f32; 2];
        assert_eq!(fill_output_buffer(&mut stereo, 2, &mut consumer, true), 0);
        assert_eq!(stereo, [0.0, 0.0]);
        assert_eq!(fill_output_buffer(&mut stereo, 2, &mut consumer, false), 2);
        assert_eq!(stereo, [0.1, -0.2]);
        assert_eq!(milliseconds(Duration::from_millis(1234)), 1234);
    }

    #[test]
    fn crypto_provider_allows_creating_librespot_session() {
        ensure_crypto_provider();
        assert!(rustls::crypto::CryptoProvider::get_default().is_some());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let session = Session::new(SessionConfig::default(), None);
            session.shutdown();
        });
    }

    #[test]
    fn spotify_volume_gain_matches_perceptual_curve() {
        assert_eq!(volume_gain(0.0), 0.0);
        assert_eq!(volume_gain(1.0), 1.0);
        let half = volume_gain(0.5);
        assert!(half > 0.15 && half < 0.30, "unexpected 50% gain: {half}");
        assert!(volume_gain(0.25) < half && half < volume_gain(0.75));
    }

    #[test]
    fn country_restrictions_and_alternative_uri_resolve_cleanly() {
        let mut whitelist = Restriction::new();
        whitelist.catalogue_str.push("premium".into());
        whitelist.set_countries_allowed("USGBDE".into());
        assert!(is_track_allowed_in_country(
            std::slice::from_ref(&whitelist),
            "US",
            "premium"
        ));
        assert!(!is_track_allowed_in_country(
            std::slice::from_ref(&whitelist),
            "RU",
            "premium"
        ));
        assert!(!is_track_allowed_in_country(
            std::slice::from_ref(&whitelist),
            "",
            "premium"
        ));
        assert!(is_track_allowed_in_country(
            std::slice::from_ref(&whitelist),
            "RU",
            "free"
        ));

        let mut blacklist = Restriction::new();
        blacklist.catalogue_str.push("premium".into());
        blacklist.set_countries_forbidden("RU".into());
        assert!(!is_track_allowed_in_country(
            std::slice::from_ref(&blacklist),
            "RU",
            "premium"
        ));
        assert!(is_track_allowed_in_country(&[blacklist], "US", "premium"));

        let id = SpotifyId::from_base62("4uLU6hMCjMI75M1A2tKUQC").unwrap();
        let mut alt = ProtoTrack::new();
        alt.set_gid(id.to_raw().to_vec());
        assert_eq!(
            alternative_track_uri(&alt).unwrap().to_uri().unwrap(),
            "spotify:track:4uLU6hMCjMI75M1A2tKUQC"
        );
    }
}
