use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::Duration,
};

use player_core::{LibError, Player, Queue};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

const WORKER_ERROR: &str = "Локальный плеер недоступен.";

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
    Open(Vec<PathBuf>),
    Control(Control),
}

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

    pub async fn control(&self, control: Control) -> Result<Snapshot, &'static str> {
        self.send(Action::Control(control)).await
    }

    pub async fn open(&self, paths: Vec<PathBuf>) -> Result<Snapshot, &'static str> {
        self.send(Action::Open(paths)).await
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
    duration: Option<Duration>,
    finished: bool,
    volume: f32,
    message: Option<String>,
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
            duration: None,
            finished: false,
            volume: 1.0,
            message: None,
        }
    }

    fn run(&mut self, receiver: Receiver<Request>) {
        loop {
            let request = if self.player.is_some() {
                match receiver.recv_timeout(Duration::from_millis(100)) {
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

            if let Some(request) = request {
                match request.action {
                    Action::Open(paths) => self.open(paths),
                    Action::Control(control) => self.control(control),
                }
                self.advance_finished();
                let _ = request.reply.send(self.snapshot());
            } else {
                self.advance_finished();
            }
        }
    }

    fn open(&mut self, paths: Vec<PathBuf>) {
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
        if self.player.as_ref().is_some_and(Player::is_finished)
            && !self.load(self.queue.clone(), Direction::Next)
        {
            self.player = None;
            self.finished = true;
        }
    }

    fn load(&mut self, mut queue: Queue, mut direction: Direction) -> bool {
        let mut skipped = None;
        while let Some(path) = direction.track(&mut queue) {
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
        Snapshot {
            title: self.queue.current_track().map(track_name),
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
    let next = Player::from_track(path)?;
    next.set_volume(volume);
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
