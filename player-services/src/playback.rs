use std::time::Duration;

use player_library::SourceId;

use crate::Error;

/// Capabilities describe this playback surface, not the entire service.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct PlaybackCapabilities {
    pub embedded: bool,
    pub pause: bool,
    pub seek: bool,
    pub volume: bool,
    pub background: bool,
    pub visual_surface_required: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerState {
    Loading,
    Playing,
    Paused,
    Buffering,
    Finished,
    Failed(Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerEvent {
    State(PlayerState),
    Position {
        played: Duration,
        duration: Option<Duration>,
    },
}

pub trait Playback: Send {
    fn capabilities(&self) -> PlaybackCapabilities;
    fn start(
        &mut self,
        source: &SourceId,
        position: Duration,
    ) -> Result<Box<dyn PlaybackSession>, Error>;
}

/// A session carries confirmed events for one start request. Stopping or
/// dropping it must release its audio before any successor starts.
pub trait PlaybackSession: Send {
    fn stop(&mut self) -> Result<(), Error>;
    fn next_event(&mut self, timeout: Duration) -> Result<Option<PlayerEvent>, Error>;
    fn set_paused(&mut self, _paused: bool) -> Result<(), Error> {
        Err(Error::Unsupported)
    }
    fn seek(&mut self, _position: Duration) -> Result<(), Error> {
        Err(Error::Unsupported)
    }
    fn volume(&mut self, _level: f32) -> Result<(), Error> {
        Err(Error::Unsupported)
    }
}
