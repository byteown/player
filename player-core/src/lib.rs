mod error;
mod player;
mod progressive;
mod queue;
mod track_decode;
mod track_info;

pub use track_info::{embedded_cover, get_track_info};

pub use error::LibError;
pub use player::{PlaybackFailure, Player, volume_gain};
pub use queue::Queue;
pub use track_decode::DecodedTrack;
pub use track_decode::PartDecoder;
pub use track_info::TrackInfo;
