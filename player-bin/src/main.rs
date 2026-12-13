mod services;
mod youtube;

use std::{
    ffi::OsStr,
    io::{self, Error},
    path::PathBuf,
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::Duration,
};

use anyhow::{Result, bail};
use player_core::{Player, Queue, get_track_info};

enum KeyboardCommand {
    Pause,
    Louder,
    Quieter,
    Exit,
    Forward,
    Back,
    Next,
    Prev,
    Position,
}

enum KeyboardStatus {
    Empty,
    Error,
    Cmd,
}

enum QueueDirection {
    Next,
    Prev,
    Current,
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();

    if let Some(command @ ("--open" | "--youtube-playlist")) =
        first.as_deref().and_then(OsStr::to_str)
    {
        let Some(value) = args.next() else {
            bail!("Usage: player-bin {command} <URL>");
        };
        if args.next().is_some() {
            bail!("Usage: player-bin {command} <URL>");
        }
        let Some(value) = value.to_str() else {
            bail!("The URL must be valid UTF-8");
        };
        let (service, url) = services::parse_url(value)?;

        if command == "--open" {
            return services::open_url(service, &url);
        }
        if service != services::Service::YouTube {
            bail!("Expected a YouTube playlist URL");
        }
        return youtube::print_playlist(&url);
    }

    let paths = first.into_iter().chain(args).map(PathBuf::from).collect();
    play_files(paths)
}

fn play_files(paths: Vec<PathBuf>) -> Result<()> {
    if paths.is_empty() {
        bail!("Track list is empty!")
    }

    let (tx, rx) = mpsc::channel();

    thread::spawn(move || {
        loop {
            let mut input = String::new();
            let result = io::stdin().read_line(&mut input);

            let status = check_keyboard_status(result);

            match status {
                KeyboardStatus::Empty => break,
                KeyboardStatus::Error => break,
                KeyboardStatus::Cmd => {}
            }

            let cmd = check_keyboard_command(input);

            match cmd {
                Some(t) => {
                    let res = tx.send(t);
                    match res {
                        Ok(_) => continue,
                        Err(_) => break,
                    }
                }
                None => continue,
            }
        }
    });

    let mut queue = Queue::new(paths);

    println!("Pause: P");
    println!("Volume up: W");
    println!("Volume down: S");
    println!("Forward +10 s: F");
    println!("Back -10 s: B");
    println!("Get position: I");
    println!("Next track: /");
    println!("Prev track: .");
    println!("Exit: Q");

    let mut player = Player::new()?;

    if !try_load_track(&mut queue, &mut player, QueueDirection::Current) {
        println!("Queue ended");
        return Ok(());
    }

    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(cmd) => match cmd {
                KeyboardCommand::Pause => {
                    player.toggle_pause();
                    if player.is_paused() {
                        println!("Paused");
                    } else {
                        println!("Unpaused");
                    }
                }
                KeyboardCommand::Louder => {
                    let volume = player.volume();
                    player.set_volume(volume + 0.1);
                    println!("Volume: {:.1}", player.volume());
                }
                KeyboardCommand::Quieter => {
                    let volume = player.volume();
                    player.set_volume(volume - 0.1);
                    println!("Volume: {:.1}", player.volume());
                }
                KeyboardCommand::Exit => {
                    println!("Stopping");
                    break;
                }
                KeyboardCommand::Forward => {
                    player.seek(player.position() + Duration::from_secs(10));
                    print_position(&player);
                }
                KeyboardCommand::Back => {
                    player.seek(player.position().saturating_sub(Duration::from_secs(10)));
                    print_position(&player);
                }
                KeyboardCommand::Position => {
                    print_position(&player);
                }
                KeyboardCommand::Next => {
                    if !try_load_track(&mut queue, &mut player, QueueDirection::Next) {
                        println!("No next track");
                    }
                }
                KeyboardCommand::Prev => {
                    if !try_load_track(&mut queue, &mut player, QueueDirection::Prev) {
                        println!("No previous track");
                    }
                }
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        if player.is_finished() && !try_load_track(&mut queue, &mut player, QueueDirection::Next) {
            println!("Queue ended");
            return Ok(());
        }
    }

    Ok(())
}

fn check_keyboard_status(result: Result<usize, Error>) -> KeyboardStatus {
    match result {
        Ok(0) => KeyboardStatus::Empty,
        Err(_) => KeyboardStatus::Error,
        Ok(_) => KeyboardStatus::Cmd,
    }
}

fn check_keyboard_command(input: String) -> Option<KeyboardCommand> {
    match input.trim().to_uppercase().as_str() {
        "W" => Some(KeyboardCommand::Louder),
        "S" => Some(KeyboardCommand::Quieter),
        "P" => Some(KeyboardCommand::Pause),
        "Q" => Some(KeyboardCommand::Exit),
        "F" => Some(KeyboardCommand::Forward),
        "B" => Some(KeyboardCommand::Back),
        "I" => Some(KeyboardCommand::Position),
        "/" => Some(KeyboardCommand::Next),
        "." => Some(KeyboardCommand::Prev),

        _ => None,
    }
}

fn print_position(player: &Player) {
    let position = player.position().as_secs();

    let played_minutes = position / 60;
    let played_seconds = position % 60;

    if let Some(duration) = player.duration() {
        let dur = duration.as_secs();

        let duration_minutes = dur / 60;
        let duration_seconds = dur % 60;

        println!(
            "{:02}:{:02} / {:02}:{:02}",
            played_minutes, played_seconds, duration_minutes, duration_seconds
        );
    } else {
        println!("{:02}:{:02} / --:--", played_minutes, played_seconds)
    }
}

fn try_load_track(queue: &mut Queue, player: &mut Player, mut option: QueueDirection) -> bool {
    loop {
        let path = match option {
            QueueDirection::Next => queue.next_track(),
            QueueDirection::Prev => queue.previous_track(),
            QueueDirection::Current => queue.current_track(),
        };

        if let Some(p) = path {
            if let Err(e) = player.load(p) {
                eprintln!("{e}");

                if matches!(option, QueueDirection::Current) {
                    option = QueueDirection::Next;
                }

                continue;
            }

            println!("{:?}", get_track_info(p));
            return true;
        } else {
            return false;
        }
    }
}
