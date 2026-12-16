//! Contracts for service integrations. Blocking operations belong on worker threads.

#[cfg(any(feature = "spotify", feature = "youtube"))]
mod browser;
mod catalog;
mod playback;
#[cfg(feature = "spotify")]
pub mod spotify;
#[cfg(feature = "yandex")]
pub mod yandex;
#[cfg(feature = "youtube")]
pub mod youtube;
#[cfg(feature = "youtube")]
pub mod youtube_music;

pub use catalog::{
    Catalog, CatalogCapabilities, LikePage, LikeSnapshot, SyncLimits, read_all_likes,
};
pub use playback::{Playback, PlaybackCapabilities, PlaybackSession, PlayerEvent, PlayerState};

use std::time::Duration;

use player_library::{ConnectionInfo, Service};
use thiserror::Error;
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum Error {
    #[error("this account or service does not provide this operation")]
    Unsupported,
    #[error("service authorization is required")]
    AuthorizationRequired,
    #[error("waiting for service authorization")]
    PendingAuthorization,
    #[error("authorization was cancelled")]
    Cancelled,
    #[error("service request failed temporarily")]
    Unavailable,
    #[error("service is rate limiting requests")]
    RateLimited { retry_after: Option<Duration> },
    #[error("the service returned inconsistent data")]
    InvalidResponse,
    #[error("account changed while reading a snapshot")]
    AccountChanged,
    #[error("service result exceeded the configured limits")]
    LimitReached,
    #[error("this recording is unavailable")]
    TrackUnavailable,
    #[error("the playback device failed")]
    PlaybackDevice,
}

/// The provider owns any transient PKCE state or device code. Only a public
/// URL and user-facing device code may be shared with the interface.
pub enum Authorization {
    Browser {
        url: Url,
    },
    Device {
        url: Url,
        user_code: String,
        expires_in: Duration,
    },
}

pub trait Accounts: Send {
    fn service(&self) -> Service;
    fn connection(&self) -> Result<Option<ConnectionInfo>, Error>;
    fn begin_connect(&mut self) -> Result<Authorization, Error>;
    fn finish_connect(&mut self, timeout: Duration) -> Result<ConnectionInfo, Error>;
    fn cancel_connect(&mut self);
    /// Restore and, if needed, refresh credentials from platform storage.
    fn restore(&mut self) -> Result<Option<ConnectionInfo>, Error>;
    fn disconnect(&mut self) -> Result<(), Error>;
}

pub trait CredentialStore: Send {
    fn load(&self) -> std::io::Result<Option<Vec<u8>>>;
    fn store(&self, payload: &mut [u8]) -> std::io::Result<()>;
    fn clear(&self) -> std::io::Result<()>;
}
