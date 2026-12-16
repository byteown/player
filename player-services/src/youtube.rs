//! Read-only YouTube Data API catalog. Music category is a subset of
//! YouTube likes and is not a guarantee of Music availability or embedding.
use crate::{
    Catalog, CatalogCapabilities, CredentialStore, Error, LikePage,
    browser::{Api, BrowserClient},
};
use player_library::{ConnectionInfo, Metadata, Service, SourceId, Track};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

pub struct Google;
pub type YouTube = BrowserClient<Google>;
const CHANNEL_QUERY: &[(&str, &str)] = &[
    ("mine", "true"),
    ("part", "snippet,contentDetails"),
    ("maxResults", "2"),
];
const BATCH: usize = 50;
const SNAPSHOT_LIMIT: usize = 5000;

impl Api for Google {
    const BASE: &'static str = "https://www.googleapis.com/youtube/v3";
    const TOKEN: &'static str = "https://oauth2.googleapis.com/token";
    const AUTHORIZE: &'static str =
        "https://accounts.google.com/o/oauth2/v2/auth?access_type=offline&prompt=consent";
    const SERVICE: Service = Service::YouTube;
    const SCOPE: &'static str = "https://www.googleapis.com/auth/youtube.readonly";
    fn profile(client: &YouTube, access: &str) -> Result<ConnectionInfo, Error> {
        let channels: Channels = client.get_with_access("channels", CHANNEL_QUERY, access)?;
        let channel = channels.single()?;
        let info = ConnectionInfo {
            service: Self::SERVICE,
            account_id: channel.id,
            display_name: channel.snippet.title,
            last_sync_at: None,
        };
        info.is_valid()
            .then_some(info)
            .ok_or(Error::InvalidResponse)
    }
}

#[derive(Deserialize)]
struct Channels {
    items: Vec<Channel>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Channel {
    id: String,
    snippet: ChannelName,
    content_details: ChannelDetails,
}
#[derive(Deserialize)]
struct ChannelName {
    title: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChannelDetails {
    related_playlists: Related,
}
#[derive(Deserialize)]
struct Related {
    likes: String,
}
impl Channels {
    fn single(mut self) -> Result<Channel, Error> {
        if self.items.len() != 1 {
            return Err(Error::AccountChanged);
        }
        let channel = self.items.remove(0);
        if !identifier(&channel.id) || !identifier(&channel.content_details.related_playlists.likes)
        {
            return Err(Error::InvalidResponse);
        }
        Ok(channel)
    }
}
fn identifier(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Playlist {
    items: Vec<Entry>,
    page_info: Count,
    next_page_token: Option<String>,
}
#[derive(Deserialize)]
struct Count {
    #[serde(rename = "totalResults")]
    total: usize,
}
#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "contentDetails")]
    content: EntryDetails,
}
#[derive(Deserialize)]
struct EntryDetails {
    #[serde(rename = "videoId")]
    id: String,
}

fn collect_ids(
    mut fetch: impl FnMut(Option<&str>) -> Result<Playlist, Error>,
) -> Result<Vec<String>, Error> {
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    let mut tokens = HashSet::new();
    let mut next = None;
    let mut expected = None;
    loop {
        let page = fetch(next.as_deref())?;
        let total = page.page_info.total;
        if total >= SNAPSHOT_LIMIT {
            return Err(Error::LimitReached);
        }
        if expected.replace(total).is_some_and(|n| n != total)
            || page.items.len() > BATCH
            || ids.len() + page.items.len() > total
            || (page.items.is_empty() && total != 0)
        {
            return Err(Error::InvalidResponse);
        }
        for row in page.items {
            let id = row.content.id;
            if id.len() != 11 || !identifier(&id) || !seen.insert(id.clone()) {
                return Err(Error::InvalidResponse);
            }
            ids.push(id);
        }
        match page.next_page_token {
            None if ids.len() == total => return Ok(ids),
            Some(token)
                if ids.len() < total
                    && (1..=4096).contains(&token.len())
                    && tokens.insert(token.clone()) =>
            {
                next = Some(token)
            }
            _ => return Err(Error::InvalidResponse),
        }
    }
}

#[derive(Deserialize)]
struct SearchPage {
    items: Vec<SearchItem>,
}
#[derive(Deserialize)]
struct SearchItem {
    id: SearchId,
}
#[derive(Deserialize)]
struct SearchId {
    #[serde(rename = "videoId")]
    video_id: String,
}

#[derive(Deserialize)]
struct Videos {
    items: Vec<Video>,
}
#[derive(Deserialize)]
struct Video {
    id: String,
    snippet: Snippet,
    #[serde(rename = "contentDetails")]
    details: Details,
    status: Status,
}
#[derive(Deserialize)]
struct Status {
    embeddable: bool,
}
#[derive(Deserialize)]
struct Details {
    duration: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snippet {
    title: String,
    category_id: String,
    channel_title: String,
    thumbnails: HashMap<String, Image>,
}
#[derive(Deserialize)]
struct Image {
    url: String,
}

fn duration_ms(iso: &str) -> Option<u64> {
    let mut rest = iso.strip_prefix("PT")?;
    if rest.is_empty() {
        return None;
    }
    let mut seconds = 0u64;
    for (suffix, scale) in [('H', 3600), ('M', 60), ('S', 1)] {
        if let Some((n, tail)) = rest.split_once(suffix) {
            if !n.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            seconds = seconds.checked_add(n.parse::<u64>().ok()?.checked_mul(scale)?)?;
            rest = tail;
        }
    }
    if !rest.is_empty() || seconds == 0 {
        return None;
    }
    seconds.checked_mul(1000)
}
impl Videos {
    // Unlike a library snapshot, search results can safely omit unavailable items.
    fn eligible(self, ids: &[String]) -> Vec<Track> {
        self.items
            .into_iter()
            .filter(|v| ids.contains(&v.id) && v.status.embeddable)
            .filter_map(|video| {
                let id = video.id.clone();
                Videos { items: vec![video] }.music(&[id], true).ok()?.pop()
            })
            .filter(|track| track.metadata.duration_ms.is_some())
            .collect()
    }

    fn music(self, ids: &[String], require_embed: bool) -> Result<Vec<Track>, Error> {
        if self.items.len() != ids.len() {
            return Err(Error::TrackUnavailable);
        }
        let mut by_id: HashMap<_, _> = self
            .items
            .into_iter()
            .map(|video| (video.id.clone(), video))
            .collect();
        let mut tracks = Vec::new();
        for id in ids {
            let video = by_id.remove(id).ok_or(Error::InvalidResponse)?;
            let snippet = video.snippet;
            if snippet.category_id.is_empty()
                || !snippet.category_id.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(Error::InvalidResponse);
            }
            if snippet.category_id != "10" {
                continue;
            }
            if require_embed && !video.status.embeddable {
                return Err(Error::TrackUnavailable);
            }
            let mut track = Track {
                source: SourceId::Remote {
                    service: Service::YouTube,
                    track_id: id.clone(),
                },
                metadata: Metadata {
                    title: snippet.title,
                    artists: vec![normalize_channel_artist(&snippet.channel_title)],
                    duration_ms: duration_ms(&video.details.duration)
                        .filter(|ms| *ms <= 604_800_000),
                    ..Default::default()
                },
            };
            if !track.is_valid() {
                return Err(Error::InvalidResponse);
            }
            for key in ["medium", "default", "high"] {
                if let Some(image) = snippet.thumbnails.get(key) {
                    track.metadata.cover_url = Some(image.url.clone());
                    if track.is_valid() {
                        break;
                    }
                    track.metadata.cover_url = None;
                }
            }
            tracks.push(track);
        }
        Ok(tracks)
    }
}

impl YouTube {
    pub fn new(
        client_id: &str,
        secret: String,
        vault: Box<dyn CredentialStore>,
    ) -> Result<Self, Error> {
        if !client_id
            .strip_suffix(".apps.googleusercontent.com")
            .is_some_and(identifier)
            || !(1..=512).contains(&secret.len())
            || !secret.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(Error::InvalidResponse);
        }
        Self::build(client_id, Some(secret), vault)
    }
    fn liked_ids(&mut self) -> Result<Vec<String>, Error> {
        let channels: Channels = self.get("channels", CHANNEL_QUERY)?;
        let channel = channels.single()?;
        if channel.id != self.session()?.connection.account_id {
            return Err(Error::AccountChanged);
        }
        let playlist = channel.content_details.related_playlists.likes;
        collect_ids(|cursor| {
            let mut params = vec![
                ("part", "contentDetails"),
                ("playlistId", playlist.as_str()),
                ("maxResults", "50"),
            ];
            if let Some(cursor) = cursor {
                params.push(("pageToken", cursor))
            }
            self.get("playlistItems", &params)
        })
    }
    fn videos(&mut self, ids: &[String], embed: bool) -> Result<Vec<Track>, Error> {
        let videos: Videos = self.get(
            "videos",
            &[
                ("part", "snippet,contentDetails,status"),
                ("id", &ids.join(",")),
            ],
        )?;
        videos.music(ids, embed)
    }
}
impl Catalog for YouTube {
    fn service(&self) -> Service {
        Service::YouTube
    }
    fn capabilities(&self) -> CatalogCapabilities {
        CatalogCapabilities {
            likes: true,
            metadata: true,
            search: true,
            ..Default::default()
        }
    }
    fn connection(&self) -> Result<ConnectionInfo, Error> {
        Ok(self.session()?.connection.clone())
    }
    fn likes_page(&mut self, cursor: Option<&str>) -> Result<LikePage, Error> {
        if cursor.is_some() {
            return Err(Error::InvalidResponse);
        }
        let ids = self.liked_ids()?;
        let mut tracks = Vec::new();
        for batch in ids.chunks(BATCH) {
            tracks.extend(self.videos(batch, false)?);
        }
        if self.liked_ids()? != ids {
            return Err(Error::InvalidResponse);
        }
        Ok(LikePage {
            total: Some(tracks.len()),
            tracks,
            next: None,
        })
    }
    fn search(&mut self, query: &str, limit: std::num::NonZeroUsize) -> Result<Vec<Track>, Error> {
        if query.trim().is_empty() || query.len() > 512 {
            return Ok(Vec::new());
        }
        let page: SearchPage = self.get(
            "search",
            &[
                ("part", "snippet"),
                ("type", "video"),
                ("videoCategoryId", "10"),
                ("videoEmbeddable", "true"),
                ("videoSyndicated", "true"),
                ("maxResults", &limit.get().min(20).to_string()),
                ("q", query),
            ],
        )?;
        let ids: Vec<_> = page
            .items
            .into_iter()
            .map(|item| item.id.video_id)
            .filter(|id| id.len() == 11 && identifier(id))
            .take(limit.get().min(20))
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let videos: Videos = self.get(
            "videos",
            &[
                ("part", "snippet,contentDetails,status"),
                ("id", &ids.join(",")),
            ],
        )?;
        Ok(videos.eligible(&ids))
    }
    fn track(&mut self, source: &SourceId) -> Result<Track, Error> {
        let SourceId::Remote {
            service: Service::YouTube,
            track_id,
        } = source
        else {
            return Err(Error::TrackUnavailable);
        };
        if track_id.len() != 11 || !identifier(track_id) {
            return Err(Error::TrackUnavailable);
        }
        self.videos(std::slice::from_ref(track_id), true)?
            .pop()
            .ok_or(Error::TrackUnavailable)
    }
}

fn normalize_channel_artist(raw: &str) -> String {
    let trimmed = raw.trim();
    for suffix in [" - topic", " — тема", " - тема"] {
        let suffix_len = suffix.len();
        if trimmed.len() > suffix_len
            && let Some(idx) = trimmed.len().checked_sub(suffix_len)
            && trimmed.is_char_boundary(idx)
            && trimmed[idx..].to_lowercase() == suffix
        {
            let head = trimmed[..idx].trim();
            if !head.is_empty() {
                return head.to_owned();
            }
        }
    }
    raw.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Accounts, Authorization};
    use serde_json::{Value, json};

    const FIRST: &str = "0123456789A";
    const SECOND: &str = "0123456789B";
    fn page(id: &str, total: usize, next: Option<&str>) -> Playlist {
        serde_json::from_value(json!({"items":[{"contentDetails":{"videoId":id}}],"pageInfo":{"totalResults":total},"nextPageToken":next})).unwrap()
    }
    #[test]
    fn rejects_partial_repeated_capped_and_changing_raw_lists() {
        let read = |last: fn() -> Playlist| {
            collect_ids(|cursor| {
                Ok(if cursor.is_none() {
                    page(FIRST, 2, Some("next"))
                } else {
                    last()
                })
            })
        };
        assert_eq!(read(|| page(SECOND, 2, None)).unwrap(), [FIRST, SECOND]);
        assert_eq!(read(|| page(FIRST, 2, None)), Err(Error::InvalidResponse));
        assert_eq!(read(|| page(SECOND, 3, None)), Err(Error::InvalidResponse));
        assert_eq!(
            read(|| page(SECOND, 2, Some("next"))),
            Err(Error::InvalidResponse)
        );
        assert_eq!(
            collect_ids(|_| Ok(page(FIRST, 2, None))),
            Err(Error::InvalidResponse)
        );
        assert_eq!(
            collect_ids(|_| Ok(page(FIRST, 5000, None))),
            Err(Error::LimitReached)
        );
    }
    fn video(id: &str, cat: &str, embed: bool) -> Value {
        json!({"id":id,"snippet":{"title":"Song","channelTitle":"Artist","categoryId":cat,
"thumbnails":{"medium":{"url":"https://i.ytimg.com/vi/0123456789A/mqdefault.jpg"}}},
"contentDetails":{"duration":"PT1H2M3S"},"status":{"embeddable":embed}})
    }
    fn videos(items: Vec<Value>) -> Videos {
        serde_json::from_value(json!({"items":items})).unwrap()
    }
    #[test]
    fn filters_after_reconciling_ids_and_keeps_restricted_likes() {
        let ids = [FIRST.to_owned(), SECOND.to_owned()];
        let tracks = videos(vec![video(SECOND, "22", true), video(FIRST, "10", false)])
            .music(&ids, false)
            .unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].metadata.duration_ms, Some(3723000));
        assert!(tracks[0].metadata.cover_url.is_some());
        assert_eq!(tracks[0].source.service(), Some(Service::YouTube));
        assert!(matches!(
            videos(vec![video(FIRST, "10", false)]).music(&ids[..1], true),
            Err(Error::TrackUnavailable)
        ));
        assert!(
            videos(vec![video(FIRST, "10", true)])
                .music(&ids, false)
                .is_err()
        );
        assert!(
            videos(vec![video(FIRST, "10", true), video(FIRST, "10", true)])
                .music(&ids, false)
                .is_err()
        );
        for value in ["PT", "PT0S", "PT1S2M", "PT999999999999999999999H", "PT2D"] {
            assert_eq!(duration_ms(value), None);
        }
    }
    #[test]
    fn search_excludes_restricted_or_unrequested_results() {
        let ids = [FIRST.to_owned(), SECOND.to_owned()];
        let tracks = videos(vec![
            video(SECOND, "10", false),
            video(FIRST, "10", true),
            video("0123456789X", "10", true),
        ])
        .eligible(&ids);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].source.storage_key(), ("youtube", FIRST));
    }
    struct EmptyVault;
    impl CredentialStore for EmptyVault {
        fn load(&self) -> std::io::Result<Option<Vec<u8>>> {
            Ok(None)
        }
        fn store(&self, _: &mut [u8]) -> std::io::Result<()> {
            unreachable!()
        }
        fn clear(&self) -> std::io::Result<()> {
            Ok(())
        }
    }
    #[test]
    fn asks_for_readonly_access_without_exposing_credentials() {
        let mut client = YouTube::new(
            "test.apps.googleusercontent.com",
            "fixture-only".into(),
            Box::new(EmptyVault),
        )
        .unwrap();
        let Authorization::Browser { url } = client.begin_connect().unwrap() else {
            panic!()
        };
        assert_eq!(url.host_str(), Some("accounts.google.com"));
        assert!(!url.as_str().contains("fixture-only"));
        let params: HashMap<_, _> = url.query_pairs().collect();
        assert_eq!(
            params["scope"],
            "https://www.googleapis.com/auth/youtube.readonly"
        );
        assert_eq!(params["access_type"], "offline");
        assert_eq!(params["code_challenge_method"], "S256");
        client.cancel_connect();
        assert_eq!(
            client.finish_connect(std::time::Duration::ZERO),
            Err(Error::AuthorizationRequired)
        );
    }

    #[test]
    fn normalizes_youtube_music_topic_channels() {
        assert_eq!(normalize_channel_artist("Daft Punk - Topic"), "Daft Punk");
        assert_eq!(normalize_channel_artist("Artist - topic"), "Artist");
        assert_eq!(normalize_channel_artist("Кино — тема"), "Кино");
        assert_eq!(normalize_channel_artist("Кино - Тема"), "Кино");
        assert_eq!(normalize_channel_artist("- Topic"), "- Topic");
        assert_eq!(
            normalize_channel_artist("Regular Channel"),
            "Regular Channel"
        );
    }
}
