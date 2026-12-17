use std::collections::HashSet;
use std::num::NonZeroUsize;

use player_library::{ConnectionInfo, Service, SourceId, Track};

use crate::Error;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct CatalogCapabilities {
    pub likes: bool,
    pub metadata: bool,
    pub search: bool,
    pub recommendations: bool,
}

pub trait Catalog: Send {
    fn service(&self) -> Service;
    fn capabilities(&self) -> CatalogCapabilities;
    fn connection(&self) -> Result<ConnectionInfo, Error>;

    fn likes_page(&mut self, _cursor: Option<&str>) -> Result<LikePage, Error> {
        Err(Error::Unsupported)
    }
    /// A different backend may restart a failed snapshot from its own first page.
    fn likes_fallback_cursor(&self, _error: Error) -> Option<&'static str> {
        None
    }
    fn track(&mut self, _source: &SourceId) -> Result<Track, Error> {
        Err(Error::Unsupported)
    }
    fn search(&mut self, _query: &str, _limit: NonZeroUsize) -> Result<Vec<Track>, Error> {
        Err(Error::Unsupported)
    }
    fn recommendations(
        &mut self,
        _seeds: &[SourceId],
        _limit: NonZeroUsize,
    ) -> Result<Vec<Track>, Error> {
        Err(Error::Unsupported)
    }
}

pub struct LikePage {
    pub tracks: Vec<Track>,
    pub next: Option<String>,
    /// Use totals only if they count every raw item across pages. Adapters
    /// that exclude unavailable or non-music entries validate counts before
    /// filtering and leave this field empty.
    pub total: Option<usize>,
}

/// Success means the entire pagination finished and belongs to one account.
pub struct LikeSnapshot {
    pub connection: ConnectionInfo,
    pub tracks: Vec<Track>,
}

pub struct SyncLimits {
    pub pages: NonZeroUsize,
    pub items: NonZeroUsize,
}

impl Default for SyncLimits {
    fn default() -> Self {
        Self {
            pages: NonZeroUsize::new(4_000).unwrap(),
            items: NonZeroUsize::new(100_000).unwrap(),
        }
    }
}

pub fn read_all_likes(
    catalog: &mut dyn Catalog,
    limits: SyncLimits,
) -> Result<LikeSnapshot, Error> {
    if !catalog.capabilities().likes {
        return Err(Error::Unsupported);
    }
    let connection = catalog.connection()?;
    if !connection.is_valid() || connection.service != catalog.service() {
        return Err(Error::InvalidResponse);
    }
    match collect_pages(catalog, &limits, &connection, None) {
        Err(error) => {
            let Some(first) = catalog.likes_fallback_cursor(error) else {
                return Err(error);
            };
            // Discard all previous pages. Keep the original account guard across the retry.
            collect_pages(catalog, &limits, &connection, Some(first.to_owned()))
        }
        ok => ok,
    }
}

fn collect_pages(
    catalog: &mut dyn Catalog,
    limits: &SyncLimits,
    connection: &ConnectionInfo,
    mut cursor: Option<String>,
) -> Result<LikeSnapshot, Error> {
    let mut tracks: Vec<Track> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut identities = HashSet::new();
    let mut expected = None;
    let mut count = 0_usize;

    for _ in 0..limits.pages.get() {
        let page = catalog.likes_page(cursor.as_deref())?;
        if let Some(total) = page.total {
            if total > limits.items.get() {
                return Err(Error::LimitReached);
            }
            if expected.is_some_and(|earlier| earlier != total) {
                return Err(Error::InvalidResponse);
            }
            expected = Some(total);
        }
        count = count
            .checked_add(page.tracks.len())
            .filter(|n| *n <= limits.items.get())
            .ok_or(Error::LimitReached)?;
        if expected.is_some_and(|total| total < count)
            || (page.tracks.is_empty() && page.next.is_some())
        {
            return Err(Error::InvalidResponse);
        }
        for track in page.tracks {
            if track.source.service() != Some(connection.service) || !track.is_valid() {
                return Err(Error::InvalidResponse);
            }
            if !identities.insert(track.source.clone()) {
                return Err(Error::InvalidResponse);
            }
            tracks.push(track);
        }
        let Some(next) = page.next else {
            if expected.is_some_and(|total| total != count) {
                return Err(Error::InvalidResponse);
            }
            let after = catalog.connection()?;
            if after.service != connection.service || after.account_id != connection.account_id {
                return Err(Error::AccountChanged);
            }
            if !after.is_valid() {
                return Err(Error::InvalidResponse);
            }
            return Ok(LikeSnapshot {
                connection: after,
                tracks,
            });
        };
        if next.is_empty() || next.len() > 4096 || !seen.insert(next.clone()) {
            return Err(Error::InvalidResponse);
        }
        cursor = Some(next);
    }
    Err(Error::LimitReached)
}
