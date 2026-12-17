use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

use player_core::{LibError, PlaybackFailure, Player, Queue};
use player_library::Service;
use player_services::{PlaybackSession, PlayerEvent, PlayerState};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tokio::sync::oneshot;

const WORKER_ERROR: &str = "Плеер недоступен.";

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Control {
    Status,
    TogglePause,
    Previous,
    Next,
    Seek { seconds: f64 },
    Volume { value: f32 },
    Close,
}

#[derive(Serialize)]
pub struct Snapshot {
    title: Option<String>,
    source: &'static str,
    state: &'static str,
    seekable: bool,
    paused: bool,
    finished: bool,
    position: f64,
    duration: Option<f64>,
    volume: f32,
    has_previous: bool,
    has_next: bool,
    message: Option<String>,
}

enum Action {
    Subscribe(Channel<()>),
    Open(Vec<PathBuf>, f64),
    #[cfg(any(feature = "spotify-playback", feature = "yandex-playback"))]
    OpenService {
        service: Service,
        title: String,
        start: StartService,
    },
    CloseService,
    Control(Control),
}

#[cfg(any(feature = "spotify-playback", feature = "yandex-playback"))]
type StartService = Box<dyn FnOnce() -> Result<Box<dyn PlaybackSession>, &'static str> + Send>;

struct Request {
    action: Action,
    reply: oneshot::Sender<Snapshot>,
}

pub struct Playback(Sender<Request>);

impl Playback {
    pub fn start(paths: Vec<PathBuf>) -> std::io::Result<Self> {
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("local-playback".into())
            .spawn(move || {
                let mut playback = LocalPlayback::new();
                if !paths.is_empty() {
                    playback.open(paths);
                }
                playback.run(receiver);
            })?;

        Ok(Self(sender))
    }

    pub async fn subscribe(&self, events: Channel<()>) -> Result<(), &'static str> {
        self.send(Action::Subscribe(events)).await.map(|_| ())
    }

    pub async fn control(&self, control: Control) -> Result<Snapshot, &'static str> {
        self.send(Action::Control(control)).await
    }

    pub async fn open(&self, paths: Vec<PathBuf>, position: f64) -> Result<Snapshot, &'static str> {
        self.send(Action::Open(paths, position)).await
    }

    #[cfg(any(feature = "spotify-playback", feature = "yandex-playback"))]
    pub async fn open_service(
        &self,
        service: Service,
        title: String,
        start: StartService,
    ) -> Result<Snapshot, &'static str> {
        self.send(Action::OpenService {
            service,
            title,
            start,
        })
        .await
    }

    pub async fn close_service(&self) -> Result<Snapshot, &'static str> {
        self.send(Action::CloseService).await
    }

    async fn send(&self, action: Action) -> Result<Snapshot, &'static str> {
        let (reply, result) = oneshot::channel();
        self.0
            .send(Request { action, reply })
            .map_err(|_| WORKER_ERROR)?;
        result.await.map_err(|_| WORKER_ERROR)
    }
}

struct LocalPlayback {
    queue: Queue,
    player: Option<Player>,
    // The WebView advances its own queue after receiving the finished snapshot.
    // Keep only a drained Linux output across its close/open pair.
    drained: Option<(Instant, Player)>,
    duration: Option<Duration>,
    finished: bool,
    volume: f32,
    message: Option<String>,
    service: Option<ServicePlayback>,
}

struct ServicePlayback {
    session: Option<Box<dyn PlaybackSession>>,
    title: String,
    position: Duration,
    duration: Option<Duration>,
    state: PlayerState,
    service: Service,
}

#[derive(Clone, Copy)]
enum Direction {
    Current,
    Previous,
    Next,
}

impl Direction {
    fn track(self, queue: &mut Queue) -> Option<&Path> {
        match self {
            Self::Current => queue.current_track(),
            Self::Previous => queue.previous_track(),
            Self::Next => queue.next_track(),
        }
    }
}

impl LocalPlayback {
    fn new() -> Self {
        Self {
            queue: Queue::new(Vec::new()),
            player: None,
            drained: None,
            duration: None,
            finished: false,
            volume: 1.0,
            message: None,
            service: None,
        }
    }

    fn run(&mut self, receiver: Receiver<Request>) {
        let mut observer: Option<Channel<()>> = None;
        loop {
            let request = if self.player.is_some()
                || self.drained.is_some()
                || self.service.as_ref().is_some_and(|p| p.session.is_some())
            {
                let timeout = if self
                    .service
                    .as_ref()
                    .is_some_and(|p| p.state == PlayerState::Loading)
                {
                    Duration::from_millis(25)
                } else {
                    Duration::from_millis(100)
                };
                match receiver.recv_timeout(timeout) {
                    Ok(request) => Some(request),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            } else {
                match receiver.recv() {
                    Ok(request) => Some(request),
                    Err(_) => return,
                }
            };

            if self.drained.as_ref().is_some_and(|(ended, player)| {
                ended.elapsed() >= Duration::from_secs(1) || player.failure().is_some()
            }) {
                self.drained = None;
            }

            if let Some(request) = request {
                match request.action {
                    Action::Subscribe(channel) => observer = Some(channel),
                    Action::Open(paths, position) => {
                        self.control(Control::Close);
                        self.open(paths);
                        if position > 0.0
                            && self.duration.is_some_and(|d| position < d.as_secs_f64())
                        {
                            self.control(Control::Seek { seconds: position });
                        }
                    }
                    #[cfg(any(feature = "spotify-playback", feature = "yandex-playback"))]
                    Action::OpenService {
                        service,
                        title,
                        start,
                    } => self.open_service(service, title, start),
                    Action::CloseService => self.close_service(),
                    Action::Control(control) => self.control(control),
                }
                self.advance_finished();
                let _ = request.reply.send(self.snapshot());
            } else {
                // A hidden WebView may suspend timers. Only wake it for a state
                // transition, and let it query the current snapshot to avoid
                // applying an old track's events after a user action.
                let before = self.transport_state();
                self.advance_finished();
                if before != self.transport_state()
                    && let Some(channel) = &observer
                    && channel.send(()).is_err()
                {
                    observer = None;
                }
            }
        }
    }

    fn transport_state(&self) -> (bool, Option<PlayerState>) {
        (self.finished, self.service.as_ref().map(|s| s.state))
    }

    fn open(&mut self, paths: Vec<PathBuf>) {
        self.close_service();
        self.message = None;
        if self.load(Queue::new(paths), Direction::Current) {
            if let Some(player) = &self.player
                && player.is_paused()
            {
                player.toggle_pause();
            }
        } else if self.message.is_none() {
            self.message = Some("Не удалось открыть выбранные файлы.".into());
        }
    }

    fn control(&mut self, control: Control) {
        if self.service.is_some() && self.service_control(&control) {
            return;
        }
        match control {
            Control::Status => {}
            Control::TogglePause => {
                if let Some(player) = &self.player {
                    player.toggle_pause();
                } else if self.finished {
                    self.load(self.queue.clone(), Direction::Current);
                }
            }
            Control::Previous => {
                if self.queue.has_previous_track() {
                    self.load(self.queue.clone(), Direction::Previous);
                }
            }
            Control::Next => {
                if self.queue.has_next_track() {
                    self.load(self.queue.clone(), Direction::Next);
                }
            }
            Control::Seek { seconds } => {
                if let (Some(player), Ok(position)) =
                    (&self.player, Duration::try_from_secs_f64(seconds))
                {
                    player.seek(position);
                }
            }
            Control::Volume { value } => {
                if value.is_finite() {
                    self.volume = value.clamp(0.0, 1.0);
                    if let Some(player) = &self.player {
                        player.set_volume(self.volume);
                    }
                }
            }
            Control::Close => {
                self.player = None;
                self.queue = Queue::new(Vec::new());
                self.finished = false;
                self.duration = None;
                self.message = None;
            }
        }
    }

    fn advance_finished(&mut self) {
        if self.service.is_some() {
            self.poll_service();
            return;
        }
        if let Some(failure) = self.player.as_ref().and_then(Player::failure) {
            self.player = None;
            self.finished = true;
            self.message = Some(
                match failure {
                    PlaybackFailure::Output => "Сбой устройства вывода звука.",
                    PlaybackFailure::Decode => "Не удалось дочитать аудиофайл.",
                }
                .into(),
            );
            return;
        }
        if self.player.as_ref().is_some_and(Player::is_finished)
            && !self.load(self.queue.clone(), Direction::Next)
        {
            if cfg!(target_os = "linux") && self.message.is_none() {
                self.drained = self.player.take().map(|player| (Instant::now(), player));
            } else {
                self.player = None;
            }
            self.finished = true;
        }
    }

    fn load(&mut self, mut queue: Queue, mut direction: Direction) -> bool {
        let mut skipped = None;
        while let Some(path) = direction.track(&mut queue) {
            if let Some((_, mut player)) = self.drained.take() {
                player.set_volume(self.volume);
                if player.load(path).is_ok() {
                    self.duration = player.duration();
                    self.player = Some(player);
                    self.queue = queue;
                    self.finished = false;
                    self.message = None;
                    return true;
                }
            }
            match load_track(&mut self.player, path, self.volume) {
                Ok(duration) => {
                    self.duration = duration;
                    self.queue = queue;
                    self.finished = false;
                    self.message = skipped;
                    return true;
                }
                Err(error) => {
                    skipped = Some(format!("{} — {}", track_name(path), playback_error(&error)));
                    if matches!(
                        error,
                        LibError::NoOutputDevice | LibError::NoDefaultOutputConfig(_)
                    ) {
                        break;
                    }
                    if matches!(direction, Direction::Current) {
                        direction = Direction::Next;
                    }
                }
            }
        }
        if skipped.is_some() {
            self.message = skipped;
        }
        false
    }

    fn snapshot(&self) -> Snapshot {
        if let Some(service) = &self.service {
            return Snapshot {
                title: Some(service.title.clone()),
                source: service.service.as_str(),
                seekable: matches!(service.service, Service::Spotify | Service::YandexMusic),
                state: state_label(service.state),
                paused: service.state == PlayerState::Paused,
                finished: matches!(
                    service.state,
                    PlayerState::Finished | PlayerState::Failed(_)
                ),
                position: service.position.as_secs_f64(),
                duration: service.duration.map(|time| time.as_secs_f64()),
                volume: self.volume,
                has_previous: false,
                has_next: false,
                message: self.message.clone(),
            };
        }
        Snapshot {
            title: self.queue.current_track().map(track_name),
            source: "local",
            seekable: true,
            state: if self.player.is_none() && self.message.is_some() {
                "error"
            } else if self.finished {
                "finished"
            } else if self.player.as_ref().is_some_and(Player::is_paused) {
                "paused"
            } else if self.player.is_some() {
                "playing"
            } else {
                "idle"
            },
            paused: self.player.as_ref().is_none_or(Player::is_paused),
            finished: self.finished,
            position: self
                .player
                .as_ref()
                .map(Player::position)
                .or(self.duration)
                .map_or(0.0, |time| time.as_secs_f64()),
            duration: self.duration.map(|time| time.as_secs_f64()),
            volume: self.volume,
            has_previous: self.queue.has_previous_track(),
            has_next: self.queue.has_next_track(),
            message: self.message.clone(),
        }
    }

    #[cfg(any(feature = "spotify-playback", feature = "yandex-playback"))]
    fn open_service(&mut self, service: Service, title: String, start: StartService) {
        self.close_service();
        self.player = None;
        self.drained = None;
        self.queue = Queue::new(Vec::new());
        self.message = None;
        self.finished = false;
        self.duration = None;
        let session = match start() {
            Ok(mut session) => {
                let _ = session.volume(self.volume);
                Some(session)
            }
            Err(error) => {
                self.message = Some(error.into());
                None
            }
        };
        let state = if session.is_some() {
            PlayerState::Loading
        } else {
            PlayerState::Failed(player_services::Error::Unavailable)
        };
        self.service = Some(ServicePlayback {
            session,
            title,
            position: Duration::ZERO,
            duration: None,
            state,
            service,
        });
    }

    fn close_service(&mut self) {
        if let Some(mut session) = self.service.take().and_then(|service| service.session) {
            let _ = session.stop();
        }
    }

    fn service_control(&mut self, control: &Control) -> bool {
        if matches!(control, Control::Close) {
            self.close_service();
            return false;
        }
        let Some(service) = self.service.as_mut() else {
            return false;
        };
        if let Control::Volume { value } = control
            && value.is_finite()
        {
            self.volume = value.clamp(0.0, 1.0);
        }
        let Some(session) = service.session.as_mut() else {
            return true;
        };
        let result = match control {
            Control::TogglePause
                if matches!(service.state, PlayerState::Playing | PlayerState::Paused) =>
            {
                session.set_paused(service.state == PlayerState::Playing)
            }
            Control::Seek { seconds } => Duration::try_from_secs_f64(*seconds)
                .ok()
                .map_or(Ok(()), |time| session.seek(time)),
            Control::Volume { .. } => session.volume(self.volume),
            _ => Ok(()),
        };
        if result.is_err() {
            self.message = Some("Не удалось выполнить команду плеера.".into());
        }
        true
    }

    fn poll_service(&mut self) {
        let Some(service) = self.service.as_mut() else {
            return;
        };
        let Some(session) = &mut service.session else {
            return;
        };
        for _ in 0..32 {
            match session.next_event(Duration::ZERO) {
                Ok(Some(PlayerEvent::Position { played, duration })) => {
                    service.position = played;
                    service.duration = duration;
                }
                Ok(Some(PlayerEvent::State(state))) => {
                    service.state = state;
                    if matches!(state, PlayerState::Finished | PlayerState::Failed(_)) {
                        if let PlayerState::Failed(error) = state {
                            self.message = Some(service_playback_error(error).into());
                        }
                        let _ = session.stop();
                        service.session = None;
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    service.state = PlayerState::Failed(error);
                    self.message = Some(service_playback_error(error).into());
                    let _ = session.stop();
                    service.session = None;
                    break;
                }
            }
        }
    }
}

fn state_label(state: PlayerState) -> &'static str {
    match state {
        PlayerState::Loading => "loading",
        PlayerState::Playing => "playing",
        PlayerState::Paused => "paused",
        PlayerState::Buffering => "buffering",
        PlayerState::Finished => "finished",
        PlayerState::Failed(_) => "error",
    }
}

fn service_playback_error(error: player_services::Error) -> &'static str {
    match error {
        player_services::Error::PlaybackDevice => "Не удалось открыть устройство вывода звука.",
        player_services::Error::TrackUnavailable => "Этот трек недоступен для воспроизведения.",
        player_services::Error::AuthorizationRequired => "Подключи сервис заново в «Подключениях».",
        player_services::Error::RateLimited { .. } => {
            "Сервис временно ограничил запросы. Повтори позже."
        }
        player_services::Error::InvalidResponse => {
            "Сервис вернул неподдерживаемый ответ для этого трека."
        }
        player_services::Error::Unavailable => "Не удалось загрузить трек. Проверь подключение.",
        _ => "Воспроизведение прервалось.",
    }
}

#[cfg(all(test, feature = "spotify-playback"))]
mod service_tests {
    use super::*;
    use std::{
        collections::VecDeque,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    struct Fixture {
        events: VecDeque<PlayerEvent>,
        stopped: Arc<AtomicUsize>,
    }

    impl PlaybackSession for Fixture {
        fn stop(&mut self) -> Result<(), player_services::Error> {
            self.stopped.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        fn volume(&mut self, _level: f32) -> Result<(), player_services::Error> {
            Ok(())
        }
        fn next_event(
            &mut self,
            _timeout: Duration,
        ) -> Result<Option<PlayerEvent>, player_services::Error> {
            Ok(self.events.pop_front())
        }
    }

    #[test]
    fn service_state_comes_from_events_and_previous_session_is_stopped() {
        let mut audio = LocalPlayback::new();
        let stopped = Arc::new(AtomicUsize::new(0));
        let first = stopped.clone();
        audio.open_service(
            Service::Spotify,
            "First".into(),
            Box::new(move || {
                Ok(Box::new(Fixture {
                    events: VecDeque::from([
                        PlayerEvent::State(PlayerState::Playing),
                        PlayerEvent::Position {
                            played: Duration::from_secs(31),
                            duration: Some(Duration::from_secs(190)),
                        },
                    ]),
                    stopped: first,
                }))
            }),
        );
        assert_eq!(audio.snapshot().state, "loading");
        audio.advance_finished();
        assert_eq!(audio.snapshot().state, "playing");
        assert_eq!(audio.snapshot().position, 31.0);
        let second = stopped.clone();
        let previous = stopped.clone();
        audio.open_service(
            Service::Spotify,
            "Second".into(),
            Box::new(move || {
                assert_eq!(previous.load(Ordering::Relaxed), 1);
                Ok(Box::new(Fixture {
                    events: VecDeque::from([PlayerEvent::State(PlayerState::Finished)]),
                    stopped: second,
                }))
            }),
        );
        audio.advance_finished();
        assert!(audio.snapshot().finished);
        assert_eq!(stopped.load(Ordering::Relaxed), 2);
    }
}

fn load_track(
    current: &mut Option<Player>,
    path: &Path,
    volume: f32,
) -> Result<Option<Duration>, LibError> {
    if let Some(player) = current {
        match player.load(path) {
            Ok(()) => return Ok(player.duration()),
            Err(LibError::SampleRateDiff { .. } | LibError::ChannelsDiff { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    let next = Player::from_track_with_volume(path, volume)?;
    if let Some(player) = current {
        if player.is_paused() {
            next.toggle_pause();
        } else {
            player.toggle_pause();
        }
    }
    let duration = next.duration();
    *current = Some(next);
    Ok(duration)
}

fn track_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn playback_error(error: &LibError) -> String {
    match error {
        LibError::NoOutputDevice | LibError::NoDefaultOutputConfig(_) | LibError::Stream(_) => {
            "Не удалось запустить устройство вывода звука.".into()
        }
        LibError::SampleRateDiff { expected, got } => {
            format!("устройство настроено на {expected} Гц, файл записан в {got} Гц.")
        }
        LibError::ChannelsDiff { expected, got } => {
            format!("устройство ожидает каналов: {expected}, в файле: {got}.")
        }
        _ => "не удалось прочитать аудиофайл.".into(),
    }
}
