//! Shared music library contracts. No audio device, networking or GUI required.

mod matching;
mod model;
pub mod v1;

pub use matching::{Recording, group_recordings, same_recording};
pub use model::*;
pub use v1::Service;
