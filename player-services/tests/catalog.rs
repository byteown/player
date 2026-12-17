use std::{collections::VecDeque, num::NonZeroUsize, time::Duration};

use player_library::{ConnectionInfo, Metadata, Service, SourceId, Track};
use player_services::{Catalog, CatalogCapabilities, Error, LikePage, SyncLimits, read_all_likes};

struct Fixture {
    pages: VecDeque<Result<LikePage, Error>>,
    initial: ConnectionInfo,
    replacement: Option<ConnectionInfo>,
    cursors: Vec<Option<String>>,
    fallback: bool,
}

impl Fixture {
    fn new(pages: impl IntoIterator<Item = Result<LikePage, Error>>) -> Self {
        Self {
            pages: pages.into_iter().collect(),
            initial: ConnectionInfo {
                service: Service::Spotify,
                account_id: "one".into(),
                display_name: "Test listener".into(),
                last_sync_at: None,
            },
            replacement: None,
            cursors: vec![],
            fallback: false,
        }
    }
}

impl Catalog for Fixture {
    fn service(&self) -> Service {
        Service::Spotify
    }
    fn capabilities(&self) -> CatalogCapabilities {
        CatalogCapabilities {
            likes: true,
            ..Default::default()
        }
    }
    fn connection(&self) -> Result<ConnectionInfo, Error> {
        Ok(if self.cursors.is_empty() {
            &self.initial
        } else {
            self.replacement.as_ref().unwrap_or(&self.initial)
        }
        .clone())
    }
    fn likes_fallback_cursor(&self, error: Error) -> Option<&'static str> {
        (self.fallback && error == Error::Unavailable).then_some("web:start")
    }
    fn likes_page(&mut self, cursor: Option<&str>) -> Result<LikePage, Error> {
        self.cursors.push(cursor.map(str::to_owned));
        self.pages
            .pop_front()
            .unwrap_or(Err(Error::InvalidResponse))
    }
}

fn page(ids: &[&str], next: Option<&str>, total: Option<usize>) -> LikePage {
    LikePage {
        tracks: ids
            .iter()
            .map(|id| Track {
                source: SourceId::Remote {
                    service: Service::Spotify,
                    track_id: (*id).into(),
                },
                metadata: Metadata {
                    title: (*id).into(),
                    ..Default::default()
                },
            })
            .collect(),
        next: next.map(str::to_owned),
        total,
    }
}

#[test]
fn emits_only_complete_consistent_snapshots() {
    let mut provider = Fixture::new([
        Ok(page(&["a"], Some("second"), Some(2))),
        Ok(page(&["b"], None, Some(2))),
    ]);
    let snapshot = read_all_likes(&mut provider, SyncLimits::default()).unwrap();
    assert_eq!(snapshot.connection.account_id, "one");
    assert_eq!(
        snapshot
            .tracks
            .iter()
            .map(|t| t.metadata.title.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(provider.cursors, [None, Some("second".into())]);
    assert!(matches!(
        provider.recommendations(&[], NonZeroUsize::MIN),
        Err(Error::Unsupported)
    ));
}

#[test]
fn interrupted_pagination_and_account_switch_return_errors() {
    for fault in [
        Error::Unavailable,
        Error::AuthorizationRequired,
        Error::RateLimited {
            retry_after: Some(Duration::from_secs(10)),
        },
    ] {
        let mut provider = Fixture::new([Ok(page(&["a"], Some("second"), Some(2))), Err(fault)]);
        assert!(
            matches!(read_all_likes(&mut provider, SyncLimits::default()), Err(error) if error == fault)
        );
    }
    let mut provider = Fixture::new([Ok(page(&["a"], None, Some(1)))]);
    provider.replacement = Some(ConnectionInfo {
        account_id: "two".into(),
        ..provider.initial.clone()
    });
    assert!(matches!(
        read_all_likes(&mut provider, SyncLimits::default()),
        Err(Error::AccountChanged)
    ));
}

#[test]
fn rejects_short_repeated_and_inconsistent_pages() {
    for pages in [
        vec![page(&["a"], None, Some(2))],
        vec![
            page(&["a"], Some("next"), None),
            page(&["b"], Some("next"), None),
        ],
        vec![
            page(&["a"], Some("next"), Some(2)),
            page(&["b"], None, Some(3)),
        ],
        vec![page(&["a"], Some("next"), None), page(&["a"], None, None)],
        vec![page(&[], Some("next"), None)],
    ] {
        let mut provider = Fixture::new(pages.into_iter().map(Ok));
        assert!(matches!(
            read_all_likes(&mut provider, SyncLimits::default()),
            Err(Error::InvalidResponse)
        ));
    }
    let mut provider = Fixture::new([Ok(page(&["a"], Some("next"), None))]);
    assert!(matches!(
        read_all_likes(
            &mut provider,
            SyncLimits {
                pages: NonZeroUsize::MIN,
                ..SyncLimits::default()
            }
        ),
        Err(Error::LimitReached)
    ));
}

#[test]
fn fallback_restarts_without_mixing_pages_or_accounts() {
    for switched in [false, true] {
        let mut provider = Fixture::new([
            Ok(page(&["stale"], Some("second"), None)),
            Err(Error::Unavailable),
            Ok(page(&["new"], None, Some(1))),
        ]);
        provider.fallback = true;
        if switched {
            provider.replacement = Some(ConnectionInfo {
                account_id: "two".into(),
                ..provider.initial.clone()
            });
        }
        let result = read_all_likes(&mut provider, SyncLimits::default());
        assert_eq!(
            provider.cursors,
            [None, Some("second".into()), Some("web:start".into())]
        );
        if switched {
            assert!(matches!(result, Err(Error::AccountChanged)));
        } else {
            let tracks = result.unwrap().tracks;
            assert_eq!(tracks.len(), 1);
            assert_eq!(tracks[0].metadata.title, "new");
        }
    }
}
