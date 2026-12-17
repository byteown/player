use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    thread,
    time::Duration,
};

use http::{
    HeaderMap, Method,
    header::{ACCEPT, CONTENT_TYPE, HeaderValue},
};
use librespot_core::{SpotifyId, SpotifyUri, error::ErrorKind};
use librespot_protocol::{
    extended_metadata::{BatchedEntityRequest, EntityRequest, ExtensionQuery},
    extension_kind::ExtensionKind,
    metadata::{Image, Track as ProtoTrack},
};
use player_library::{Metadata, Service, SourceId, Track};
use protobuf::{CodedInputStream, CodedOutputStream, EnumOrUnknown, Message, rt::WireType};

use super::{
    playback::{connect_session, ensure_crypto_provider, map_session_error},
    valid_id,
};
use crate::{Error, LikePage};

const COLLECTION_PAGE_LIMIT: i32 = 300;
const METADATA_BATCH_SIZE: usize = 50;
const MAX_COLLECTION_PAGES: usize = 4_000;
const MAX_COLLECTION_ITEMS: usize = 100_000;

#[derive(Clone, Copy)]
enum CollectionMediaType {
    VndCollectionV2,
    Protobuf,
}

impl CollectionMediaType {
    fn header_value(self) -> HeaderValue {
        match self {
            Self::VndCollectionV2 => {
                HeaderValue::from_static("application/vnd.collection-v2.spotify.proto")
            }
            Self::Protobuf => HeaderValue::from_static("application/x-protobuf"),
        }
    }
}

#[derive(serde::Deserialize)]
struct ContextTrackJson {
    uri: Option<String>,
}

#[derive(serde::Deserialize)]
struct ContextPageJson {
    #[serde(default)]
    tracks: Vec<ContextTrackJson>,
    next_page_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CollectionItem {
    uri: String,
    is_removed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CollectionPage {
    items: Vec<CollectionItem>,
    next_page_token: String,
}

pub(super) fn encode_page_request(
    username: &str,
    set: &str,
    pagination_token: &str,
    limit: i32,
) -> Result<Vec<u8>, Error> {
    let mut buf = Vec::new();
    {
        let mut os = CodedOutputStream::vec(&mut buf);
        if !username.is_empty() {
            os.write_string(1, username)
                .map_err(|_| Error::InvalidResponse)?;
        }
        if !set.is_empty() {
            os.write_string(2, set)
                .map_err(|_| Error::InvalidResponse)?;
        }
        if !pagination_token.is_empty() {
            os.write_string(3, pagination_token)
                .map_err(|_| Error::InvalidResponse)?;
        }
        if limit != 0 {
            os.write_int32(4, limit)
                .map_err(|_| Error::InvalidResponse)?;
        }
        os.flush().map_err(|_| Error::InvalidResponse)?;
    }
    Ok(buf)
}

pub(super) fn decode_collection_item(bytes: &[u8]) -> Result<CollectionItem, Error> {
    let mut is = CodedInputStream::from_bytes(bytes);
    let mut uri = String::new();
    let mut is_removed = false;
    while let Some(tag) = is
        .read_raw_tag_or_eof()
        .map_err(|_| Error::InvalidResponse)?
    {
        let field_number = tag >> 3;
        let wire_type = WireType::new(tag & 7).ok_or(Error::InvalidResponse)?;
        match (field_number, wire_type) {
            (1, WireType::LengthDelimited) => {
                uri = is.read_string().map_err(|_| Error::InvalidResponse)?;
            }
            (3, WireType::Varint) => {
                is_removed = is.read_bool().map_err(|_| Error::InvalidResponse)?;
            }
            (_, wire_type) => {
                is.skip_field(wire_type)
                    .map_err(|_| Error::InvalidResponse)?;
            }
        }
    }
    Ok(CollectionItem { uri, is_removed })
}

pub(super) fn decode_page_response(bytes: &[u8]) -> Result<CollectionPage, Error> {
    let mut is = CodedInputStream::from_bytes(bytes);
    let mut items = Vec::new();
    let mut next_page_token = String::new();
    while let Some(tag) = is
        .read_raw_tag_or_eof()
        .map_err(|_| Error::InvalidResponse)?
    {
        let field_number = tag >> 3;
        let wire_type = WireType::new(tag & 7).ok_or(Error::InvalidResponse)?;
        match (field_number, wire_type) {
            (1, WireType::LengthDelimited) => {
                let raw = is.read_bytes().map_err(|_| Error::InvalidResponse)?;
                items.push(decode_collection_item(&raw)?);
            }
            (2, WireType::LengthDelimited) => {
                next_page_token = is.read_string().map_err(|_| Error::InvalidResponse)?;
            }
            (3, WireType::LengthDelimited) => {
                let _ = is.read_bytes().map_err(|_| Error::InvalidResponse)?;
            }
            (_, wire_type) => {
                is.skip_field(wire_type)
                    .map_err(|_| Error::InvalidResponse)?;
            }
        }
    }
    if items.iter().any(|item| item.uri.is_empty()) {
        return Err(Error::InvalidResponse);
    }
    Ok(CollectionPage {
        items,
        next_page_token,
    })
}

fn push_track_uri(
    raw_uri: &str,
    seen: &mut HashSet<String>,
    tracks: &mut Vec<(String, SpotifyUri)>,
) -> Result<(), Error> {
    if !raw_uri.starts_with("spotify:track:") {
        return Ok(());
    }
    let uri = SpotifyUri::from_uri(raw_uri).map_err(|_| Error::InvalidResponse)?;
    let SpotifyUri::Track { id } = &uri else {
        return Err(Error::InvalidResponse);
    };
    let track_id = id.to_base62().map_err(|_| Error::InvalidResponse)?;
    if !valid_id(&track_id) {
        return Err(Error::InvalidResponse);
    }
    if seen.insert(track_id.clone()) {
        if tracks.len() >= MAX_COLLECTION_ITEMS {
            return Err(Error::LimitReached);
        }
        tracks.push((track_id, uri));
    }
    Ok(())
}

fn extract_collection_track_uris_into(
    items: &[CollectionItem],
    seen: &mut HashSet<String>,
    tracks: &mut Vec<(String, SpotifyUri)>,
) -> Result<(), Error> {
    for item in items {
        if item.is_removed {
            continue;
        }
        push_track_uri(&item.uri, seen, tracks)?;
    }
    Ok(())
}

#[cfg(test)]
fn extract_collection_track_uris(
    items: &[CollectionItem],
) -> Result<Vec<(String, SpotifyUri)>, Error> {
    let mut seen = HashSet::new();
    let mut tracks = Vec::new();
    extract_collection_track_uris_into(items, &mut seen, &mut tracks)?;
    Ok(tracks)
}

pub(super) fn proto_track_to_library(proto: &ProtoTrack) -> Option<Track> {
    let id = SpotifyId::from_raw(proto.gid()).ok()?.to_base62().ok()?;
    if !valid_id(&id) {
        return None;
    }
    let album_ref = proto.album.as_ref();
    let mut result = Track {
        source: SourceId::Remote {
            service: Service::Spotify,
            track_id: id,
        },
        metadata: Metadata {
            title: proto.name().to_owned(),
            artists: proto
                .artist
                .iter()
                .map(|a| a.name().to_owned())
                .filter(|name| !name.is_empty())
                .collect(),
            album: album_ref
                .map(|album| album.name().to_owned())
                .filter(|name| !name.is_empty()),
            duration_ms: u64::try_from(proto.duration()).ok().filter(|&ms| ms > 0),
            isrc: proto
                .external_id
                .iter()
                .find(|ext| ext.type_().eq_ignore_ascii_case("isrc"))
                .map(|ext| ext.id().to_owned())
                .filter(|s| !s.is_empty()),
            ..Metadata::default()
        },
    };
    super::normalize_metadata(&mut result).ok()?;
    if let Some(album) = album_ref {
        let images = if !album.cover_group.image.is_empty() {
            album.cover_group.image.as_slice()
        } else {
            album.cover.as_slice()
        };
        if let Some(url) = pick_cover_url(images) {
            result.metadata.cover_url = Some(url);
            if !result.is_valid() {
                result.metadata.cover_url = None;
            }
        }
    }
    Some(result)
}

fn pick_cover_url(images: &[Image]) -> Option<String> {
    let image = images
        .iter()
        .filter(|img| !img.file_id().is_empty() && (img.width() == 0 || img.width() >= 64))
        .min_by_key(|img| {
            if img.width() > 0 {
                img.width() as u32
            } else {
                u32::MAX
            }
        })?;
    let mut hex = String::with_capacity(image.file_id().len() * 2);
    for byte in image.file_id() {
        let _ = write!(hex, "{byte:02x}");
    }
    Some(format!("https://i.scdn.co/image/{hex}"))
}

pub(super) fn fetch_all_likes(client_id: &str, access: &str) -> Result<LikePage, Error> {
    ensure_crypto_provider();
    let client_id = client_id.to_owned();
    let access = access.to_owned();
    thread::Builder::new()
        .name("spotify-likes".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| Error::Unavailable)?;
            runtime.block_on(async move {
                let session = connect_session(&client_id, &access).await?;
                let outcome = fetch_all_likes_async(&session).await;
                session.shutdown();
                outcome
            })
        })
        .map_err(|_| Error::Unavailable)?
        .join()
        .map_err(|_| Error::Unavailable)?
}

fn collection_headers_for(media: CollectionMediaType) -> HeaderMap {
    let value = media.header_value();
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, value.clone());
    headers.insert(ACCEPT, value);
    headers
}

#[cfg(test)]
fn collection_headers() -> HeaderMap {
    collection_headers_for(CollectionMediaType::VndCollectionV2)
}

async fn collection_page(
    session: &librespot_core::Session,
    page_token: &str,
    media: CollectionMediaType,
) -> Result<CollectionPage, Error> {
    let body = encode_page_request(
        &session.username(),
        "collection",
        page_token,
        COLLECTION_PAGE_LIMIT,
    )?;
    let raw = tokio::time::timeout(
        Duration::from_secs(20),
        session.spclient().request(
            &Method::POST,
            "/collection/v2/paging",
            Some(collection_headers_for(media)),
            Some(&body),
        ),
    )
    .await
    .map_err(|_| Error::Unavailable)?
    .map_err(|err| map_session_error(&err))?;

    decode_page_response(&raw)
}

async fn fetch_collection_uris_via_paging(
    session: &librespot_core::Session,
) -> Result<Vec<(String, SpotifyUri)>, Error> {
    let mut media = CollectionMediaType::VndCollectionV2;
    let mut token = String::new();
    let mut seen_tokens = HashSet::new();
    let mut seen_ids = HashSet::new();
    let mut ordered = Vec::new();

    for _ in 0..MAX_COLLECTION_PAGES {
        if token.len() > 4093 || !seen_tokens.insert(token.clone()) {
            return Err(Error::InvalidResponse);
        }
        let page = match collection_page(session, &token, media).await {
            Ok(page) => page,
            Err(Error::Unavailable | Error::InvalidResponse)
                if token.is_empty() && matches!(media, CollectionMediaType::VndCollectionV2) =>
            {
                media = CollectionMediaType::Protobuf;
                collection_page(session, &token, media).await?
            }
            Err(err) => return Err(err),
        };
        extract_collection_track_uris_into(&page.items, &mut seen_ids, &mut ordered)?;
        if page.next_page_token.is_empty() {
            return Ok(ordered);
        }
        token = page.next_page_token;
    }
    Err(Error::LimitReached)
}

fn normalize_next_page_endpoint(raw: &str) -> String {
    let trimmed = raw.trim_start_matches("hm:/").trim_start_matches('/');
    format!("/{trimmed}")
}

fn parse_context_page_json(
    bytes: &[u8],
    seen_ids: &mut HashSet<String>,
    ordered: &mut Vec<(String, SpotifyUri)>,
) -> Result<Option<String>, Error> {
    let page: ContextPageJson =
        serde_json::from_slice(bytes).map_err(|_| Error::InvalidResponse)?;
    for track in &page.tracks {
        if let Some(uri) = track.uri.as_deref() {
            push_track_uri(uri, seen_ids, ordered)?;
        }
    }
    Ok(page.next_page_url.filter(|url| !url.is_empty()))
}

async fn fetch_context_next_page(
    session: &librespot_core::Session,
    url: &str,
    seen_urls: &mut HashSet<String>,
    page_count: &mut usize,
    seen_ids: &mut HashSet<String>,
    ordered: &mut Vec<(String, SpotifyUri)>,
) -> Result<Option<String>, Error> {
    let endpoint = normalize_next_page_endpoint(url);
    if *page_count >= MAX_COLLECTION_PAGES {
        return Err(Error::LimitReached);
    }
    if endpoint.len() > 4096 || !seen_urls.insert(endpoint.clone()) {
        return Err(Error::InvalidResponse);
    }
    *page_count += 1;
    let bytes = tokio::time::timeout(
        Duration::from_secs(20),
        session.spclient().get_next_page(&endpoint),
    )
    .await
    .map_err(|_| Error::Unavailable)?
    .map_err(|err| map_session_error(&err))?;
    parse_context_page_json(&bytes, seen_ids, ordered)
}

async fn fetch_collection_uris_via_context(
    session: &librespot_core::Session,
) -> Result<Vec<(String, SpotifyUri)>, Error> {
    let context_uri = format!("spotify:user:{}:collection", session.username());
    let context = tokio::time::timeout(
        Duration::from_secs(20),
        session.spclient().get_context(&context_uri),
    )
    .await
    .map_err(|_| Error::Unavailable)?
    .map_err(|err| map_session_error(&err))?;

    let mut seen_urls = HashSet::new();
    let mut page_count = 0_usize;
    let mut seen_ids = HashSet::new();
    let mut ordered = Vec::new();

    for page in &context.pages {
        let mut next_url = if !page.tracks.is_empty() {
            for track in &page.tracks {
                if track.has_uri() {
                    push_track_uri(track.uri(), &mut seen_ids, &mut ordered)?;
                }
            }
            page.has_next_page_url()
                .then(|| page.next_page_url().to_owned())
                .filter(|url| !url.is_empty())
        } else if page.has_page_url() && !page.page_url().is_empty() {
            Some(page.page_url().to_owned())
        } else {
            None
        };

        while let Some(url) = next_url {
            next_url = fetch_context_next_page(
                session,
                &url,
                &mut seen_urls,
                &mut page_count,
                &mut seen_ids,
                &mut ordered,
            )
            .await?;
        }
    }

    Ok(ordered)
}

async fn fetch_all_likes_async(session: &librespot_core::Session) -> Result<LikePage, Error> {
    let ordered = match fetch_collection_uris_via_paging(session).await {
        Ok(uris) => uris,
        Err(Error::RateLimited { retry_after }) => return Err(Error::RateLimited { retry_after }),
        Err(err) => {
            eprintln!("spotify spclient collection/v2 failed: {err:?}; trying context-resolve");
            fetch_collection_uris_via_context(session).await?
        }
    };

    let total_uris = ordered.len();
    let mut resolved = HashMap::with_capacity(total_uris);
    let mut skipped = 0_usize;

    for chunk in ordered.chunks(METADATA_BATCH_SIZE) {
        let mut entity_request = Vec::with_capacity(chunk.len());
        for (_, uri) in chunk {
            let entity_uri = uri.to_uri().map_err(|_| Error::InvalidResponse)?;
            entity_request.push(EntityRequest {
                entity_uri,
                query: vec![ExtensionQuery {
                    extension_kind: EnumOrUnknown::new(ExtensionKind::TRACK_V4),
                    ..Default::default()
                }],
                ..Default::default()
            });
        }
        let request = BatchedEntityRequest {
            entity_request,
            ..Default::default()
        };
        let response = tokio::time::timeout(
            Duration::from_secs(20),
            session.spclient().get_extended_metadata(request),
        )
        .await
        .map_err(|_| Error::Unavailable)?
        .map_err(|err| map_session_error(&err))?;

        for array in response.extended_metadata {
            if let Some(header) = array.header.as_ref() {
                if header.provider_error_status == 429 {
                    return Err(Error::RateLimited { retry_after: None });
                }
                if header.provider_error_status >= 500 {
                    return Err(Error::Unavailable);
                }
            }
            for item in array.extension_data {
                if let Some(header) = item.header.as_ref() {
                    if header.status_code == 429 {
                        return Err(Error::RateLimited { retry_after: None });
                    }
                    if header.status_code >= 500 {
                        return Err(Error::Unavailable);
                    }
                }
                let Some(any) = item.extension_data.as_ref() else {
                    skipped += 1;
                    continue;
                };
                if any.value.is_empty() {
                    skipped += 1;
                    continue;
                }
                let Ok(proto) = ProtoTrack::parse_from_bytes(&any.value) else {
                    skipped += 1;
                    continue;
                };
                let Some(mut track) = proto_track_to_library(&proto) else {
                    skipped += 1;
                    continue;
                };
                if let SourceId::Remote { track_id, .. } = &mut track.source {
                    // A region-specific playable replacement may have a different GID.
                    // Preserve the saved URI for identity, deduplication and future sync.
                    if let Some(original) = item.entity_uri.strip_prefix("spotify:track:")
                        && valid_id(original)
                    {
                        *track_id = original.to_owned();
                    }
                    resolved.insert(track_id.clone(), track);
                }
            }
        }
    }

    let tracks = assemble_tracks(ordered, resolved)?;
    if skipped > 0 {
        eprintln!(
            "spotify spclient import: resolved {}/{total_uris} tracks (skipped {skipped} unavailable)",
            tracks.len()
        );
    }

    Ok(LikePage {
        tracks,
        next: None,
        total: None,
    })
}

fn assemble_tracks(
    ordered: Vec<(String, SpotifyUri)>,
    mut resolved: HashMap<String, Track>,
) -> Result<Vec<Track>, Error> {
    let total = ordered.len();
    let tracks: Vec<Track> = ordered
        .into_iter()
        .filter_map(|(id, _)| resolved.remove(&id))
        .collect();
    if total > 0 && tracks.is_empty() {
        return Err(Error::InvalidResponse);
    }
    Ok(tracks)
}

pub(super) fn fetch_track(client_id: &str, access: &str, track_id: &str) -> Result<Track, Error> {
    if !valid_id(track_id) {
        return Err(Error::TrackUnavailable);
    }
    ensure_crypto_provider();
    let client_id = client_id.to_owned();
    let access = access.to_owned();
    let track_id = track_id.to_owned();
    thread::Builder::new()
        .name("spotify-track".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| Error::Unavailable)?;
            runtime.block_on(async move {
                let uri = SpotifyUri::from_uri(&format!("spotify:track:{track_id}"))
                    .map_err(|_| Error::TrackUnavailable)?;
                let session = connect_session(&client_id, &access).await?;
                let outcome = async {
                    let bytes = tokio::time::timeout(
                        Duration::from_secs(15),
                        session.spclient().get_track_metadata(&uri),
                    )
                    .await
                    .map_err(|_| Error::Unavailable)?
                    .map_err(|err| match err.kind {
                        ErrorKind::NotFound => Error::TrackUnavailable,
                        _ => map_session_error(&err),
                    })?;
                    let proto =
                        ProtoTrack::parse_from_bytes(&bytes).map_err(|_| Error::InvalidResponse)?;
                    proto_track_to_library(&proto).ok_or(Error::TrackUnavailable)
                }
                .await;
                session.shutdown();
                outcome
            })
        })
        .map_err(|_| Error::Unavailable)?
        .join()
        .map_err(|_| Error::Unavailable)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use librespot_protocol::metadata::{Album, Artist, ExternalId, ImageGroup};

    #[test]
    fn collection_negotiates_its_own_protobuf_media_type() {
        let headers = collection_headers();
        assert_eq!(
            headers[CONTENT_TYPE],
            "application/vnd.collection-v2.spotify.proto"
        );
        assert_eq!(headers[ACCEPT], headers[CONTENT_TYPE]);
    }

    #[test]
    fn encodes_page_request_and_decodes_page_response_with_unknown_fields() {
        let req_bytes = encode_page_request("user123", "collection", "tok-1", 300).unwrap();
        let mut is = CodedInputStream::from_bytes(&req_bytes);
        let mut username = String::new();
        let mut set = String::new();
        let mut token = String::new();
        let mut limit = 0;
        while let Some(tag) = is.read_raw_tag_or_eof().unwrap() {
            match tag >> 3 {
                1 => username = is.read_string().unwrap(),
                2 => set = is.read_string().unwrap(),
                3 => token = is.read_string().unwrap(),
                4 => limit = is.read_int32().unwrap(),
                _ => panic!("unexpected field"),
            }
        }
        assert_eq!(username, "user123");
        assert_eq!(set, "collection");
        assert_eq!(token, "tok-1");
        assert_eq!(limit, 300);

        let mut item_removed = Vec::new();
        {
            let mut os = CodedOutputStream::vec(&mut item_removed);
            os.write_string(1, "spotify:track:1234567890123456789012")
                .unwrap();
            os.write_int32(2, 1700000000).unwrap();
            os.write_bool(3, true).unwrap();
            os.write_string(4, "spotify:album:abc").unwrap();
            os.flush().unwrap();
        }
        let mut item_active = Vec::new();
        {
            let mut os = CodedOutputStream::vec(&mut item_active);
            os.write_string(1, "spotify:track:1234567890123456789012")
                .unwrap();
            os.write_int32(2, 1700000100).unwrap();
            os.flush().unwrap();
        }
        let mut resp_bytes = Vec::new();
        {
            let mut os = CodedOutputStream::vec(&mut resp_bytes);
            os.write_bytes(1, &item_removed).unwrap();
            os.write_bytes(1, &item_active).unwrap();
            os.write_string(2, "next-cursor").unwrap();
            os.write_string(3, "sync-token-ignored").unwrap();
            os.flush().unwrap();
        }

        let decoded = decode_page_response(&resp_bytes).unwrap();
        assert_eq!(decoded.next_page_token, "next-cursor");
        assert_eq!(decoded.items.len(), 2);
        assert!(decoded.items[0].is_removed);
        assert!(!decoded.items[1].is_removed);
        assert_eq!(decoded.items[1].uri, "spotify:track:1234567890123456789012");
    }

    #[test]
    fn extract_collection_track_uris_filters_removed_episodes_and_duplicates() {
        let items = vec![
            CollectionItem {
                uri: "spotify:track:1234567890123456789012".into(),
                is_removed: true,
            },
            CollectionItem {
                uri: "spotify:episode:1234567890123456789012".into(),
                is_removed: false,
            },
            CollectionItem {
                uri: "spotify:local:artist:album:song:120".into(),
                is_removed: false,
            },
            CollectionItem {
                uri: "spotify:track:4uLU6hMCjMI75M1A2tKUQC".into(),
                is_removed: false,
            },
            CollectionItem {
                uri: "spotify:track:4uLU6hMCjMI75M1A2tKUQC".into(),
                is_removed: false,
            },
        ];
        let uris = extract_collection_track_uris(&items).unwrap();
        assert_eq!(uris.len(), 1);
        assert_eq!(uris[0].0, "4uLU6hMCjMI75M1A2tKUQC");
    }

    #[test]
    fn missing_metadata_or_unrecognized_page_cannot_clear_likes() {
        let empty = decode_page_response(&[]).unwrap();
        assert!(empty.items.is_empty());
        assert!(empty.next_page_token.is_empty());
        assert_eq!(decode_page_response(&[26, 1, b's']).unwrap().items.len(), 0);
        // An item with an empty URI is always malformed.
        assert_eq!(decode_page_response(&[10, 0]), Err(Error::InvalidResponse));

        let id1 = "4uLU6hMCjMI75M1A2tKUQC";
        let id2 = "1234567890123456789012";
        let uri1 = SpotifyUri::from_uri(&format!("spotify:track:{id1}")).unwrap();
        let uri2 = SpotifyUri::from_uri(&format!("spotify:track:{id2}")).unwrap();
        assert_eq!(
            assemble_tracks(vec![(id1.into(), uri1.clone())], HashMap::new()),
            Err(Error::InvalidResponse)
        );
        let mut resolved = HashMap::new();
        resolved.insert(
            id2.to_owned(),
            Track {
                source: SourceId::Remote {
                    service: Service::Spotify,
                    track_id: id2.into(),
                },
                metadata: Metadata {
                    title: "Available".into(),
                    ..Metadata::default()
                },
            },
        );
        let kept = assemble_tracks(vec![(id1.into(), uri1), (id2.into(), uri2)], resolved).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].metadata.title, "Available");
    }

    #[test]
    fn context_page_json_extracts_and_deduplicates_tracks() {
        let json = br#"{
            "tracks": [
                {"uri": "spotify:track:4uLU6hMCjMI75M1A2tKUQC"},
                {"uri": "spotify:episode:1234567890123456789012"},
                {"uri": "spotify:track:4uLU6hMCjMI75M1A2tKUQC"},
                {"uri": "spotify:local:a:b:c:10"}
            ],
            "next_page_url": "hm://collection-view/v1/next"
        }"#;
        let mut seen = HashSet::new();
        let mut ordered = Vec::new();
        let next = parse_context_page_json(json, &mut seen, &mut ordered).unwrap();
        assert_eq!(ordered.len(), 1);
        assert_eq!(ordered[0].0, "4uLU6hMCjMI75M1A2tKUQC");
        assert_eq!(next.as_deref(), Some("hm://collection-view/v1/next"));
        assert_eq!(
            normalize_next_page_endpoint("hm://collection-view/v1/next"),
            "/collection-view/v1/next"
        );
        assert_eq!(
            normalize_next_page_endpoint("hm:/collection-view/v1/next"),
            "/collection-view/v1/next"
        );
    }

    #[test]
    fn proto_track_to_library_maps_fields_and_cover_url() {
        let id = SpotifyId::from_base62("4uLU6hMCjMI75M1A2tKUQC").unwrap();
        let mut proto = ProtoTrack::new();
        proto.set_gid(id.to_raw().to_vec());
        proto.set_name("Never Gonna Give You Up".into());
        proto.set_duration(213_573);

        let mut artist = Artist::new();
        artist.set_name("Rick Astley".into());
        proto.artist.push(artist);

        let mut ext = ExternalId::new();
        ext.set_type("isrc".into());
        ext.set_id("GBARL9300135".into());
        proto.external_id.push(ext);

        let mut small_img = Image::new();
        small_img.set_file_id(vec![0xab, 0xcd, 0x01, 0xef]);
        small_img.set_width(300);
        let mut large_img = Image::new();
        large_img.set_file_id(vec![0xff; 4]);
        large_img.set_width(640);
        let mut group = ImageGroup::new();
        group.image.push(large_img);
        group.image.push(small_img);

        let mut album = Album::new();
        album.set_name("Whenever You Need Somebody".into());
        album.cover_group = protobuf::MessageField::some(group);
        proto.album = protobuf::MessageField::some(album);

        let track = proto_track_to_library(&proto).unwrap();
        assert_eq!(
            track.source,
            SourceId::Remote {
                service: Service::Spotify,
                track_id: "4uLU6hMCjMI75M1A2tKUQC".into(),
            }
        );
        assert_eq!(track.metadata.title, "Never Gonna Give You Up");
        assert_eq!(track.metadata.artists, vec!["Rick Astley"]);
        assert_eq!(
            track.metadata.album.as_deref(),
            Some("Whenever You Need Somebody")
        );
        assert_eq!(track.metadata.duration_ms, Some(213_573));
        assert_eq!(track.metadata.isrc.as_deref(), Some("GBARL9300135"));
        assert_eq!(
            track.metadata.cover_url.as_deref(),
            Some("https://i.scdn.co/image/abcd01ef")
        );

        let empty = ProtoTrack::new();
        assert!(proto_track_to_library(&empty).is_none());
    }
}
