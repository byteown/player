use std::{
    io::{self, Error},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::Duration,
};

use anyhow::{Context, Result};
use player_core::{Player, get_track_info};

enum KeyboardCommand {
    Pause,
    Louder,
    Quieter,
    Exit,
    Forward,
    Back,
    Next,
    Position,
}

enum KeyboardStatus {
    Empty,
    Error,
    Cmd,
}

fn main() -> Result<()> {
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

    let args: Vec<String> = std::env::args().collect();
    let path1 = args.get(1).context("File path not provided")?;
    let path2 = args.get(2).context("File path not provided")?;

    let info1 = get_track_info(path1.as_ref())?;
    let info2 = get_track_info(path2.as_ref())?;

    println!("{:?}", info1);
    println!("Pause: P");
    println!("Volume up: W");
    println!("Volume down: S");
    println!("Forward +10 s: F");
    println!("Back -10 s: B");
    println!("Get position: I");
    println!("Next track: N");
    println!("Exit: Q");

    let mut player = Player::new()?;

    if let Err(e) = player.load(path1.as_ref()) {
        eprintln!("{e}");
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
                }
                KeyboardCommand::Back => {
                    player.seek(player.position().saturating_sub(Duration::from_secs(10)))
                }
                KeyboardCommand::Position => {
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
                KeyboardCommand::Next => {
                    println!("{:?}", info2);

                    if let Err(e) = player.load(path2.as_ref()) {
                        eprintln!("{e}");
                    }
                }
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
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
        "N" => Some(KeyboardCommand::Next),

        _ => None,
    }
}
