use std::{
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

    let mut path_vec: Vec<PathBuf> = vec![];

    for arg in std::env::args().skip(1) {
        path_vec.push(PathBuf::from(arg));
    }

    if path_vec.is_empty() {
        bail!("Track list is empty!")
    }

    let mut queue = Queue::new(path_vec);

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

    if !try_load_track(&mut queue, &mut player, false, false) {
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
                    if !try_load_track(&mut queue, &mut player, true, false) {
                        println!("Queue ended");
                        return Ok(());
                    }

                    if let Some(path) = queue.current_track() {
                        println!("{:?}", get_track_info(path));
                    }
                }
                KeyboardCommand::Prev => {
                    if !try_load_track(&mut queue, &mut player, false, true) {
                        println!("Queue ended");
                        return Ok(());
                    }

                    if let Some(path) = queue.current_track() {
                        println!("{:?}", get_track_info(path));
                    }
                }
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        if player.is_finished() && !try_load_track(&mut queue, &mut player, true, false) {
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
        "," => Some(KeyboardCommand::Prev),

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

fn try_load_track(queue: &mut Queue, player: &mut Player, next: bool, prev: bool) -> bool {
    loop {
        if next {
            match queue.next_track() {
                Some(path) => {
                    if let Err(e) = player.load(path) {
                        eprintln!("{e}");
                        continue;
                    }
                    return true;
                }
                None => {
                    return false;
                }
            }
        } else if prev {
            match queue.previous_track() {
                Some(path) => {
                    if let Err(e) = player.load(path) {
                        eprintln!("{e}");
                        continue;
                    }
                    return true;
                }
                None => {
                    return false;
                }
            }
        }
        match queue.current_track() {
            Some(path) => {
                if let Err(e) = player.load(path) {
                    eprintln!("{e}");
                    break;
                }
                return true;
            }
            None => {
                return false;
            }
        }
    }

    false
}
