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
    let mut has_sync_token = false;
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
                has_sync_token = !is
                    .read_bytes()
                    .map_err(|_| Error::InvalidResponse)?
                    .is_empty();
            }
            (_, wire_type) => {
                is.skip_field(wire_type)
                    .map_err(|_| Error::InvalidResponse)?;
            }
        }
    }
    if items.iter().any(|item| item.uri.is_empty())
        || (items.is_empty() && !has_sync_token && next_page_token.is_empty())
    {
        return Err(Error::InvalidResponse);
    }
    Ok(CollectionPage {
        items,
        next_page_token,
    })
}

fn extract_collection_track_uris(
    items: &[CollectionItem],
) -> Result<Vec<(String, SpotifyUri)>, Error> {
    let mut seen = HashSet::new();
    let mut tracks = Vec::new();
    for item in items {
        if item.is_removed || !item.uri.starts_with("spotify:track:") {
            continue;
        }
        let uri = SpotifyUri::from_uri(&item.uri).map_err(|_| Error::InvalidResponse)?;
        let SpotifyUri::Track { id } = &uri else {
            return Err(Error::InvalidResponse);
        };
        let track_id = id.to_base62().map_err(|_| Error::InvalidResponse)?;
        if !valid_id(&track_id) {
            return Err(Error::InvalidResponse);
        }
        if seen.insert(track_id.clone()) {
            tracks.push((track_id, uri));
        }
    }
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

pub(super) fn fetch_likes_page(
    client_id: &str,
    access: &str,
    page_token: Option<&str>,
) -> Result<LikePage, Error> {
    ensure_crypto_provider();
    let client_id = client_id.to_owned();
    let access = access.to_owned();
    let page_token = page_token.map(str::to_owned);
    thread::Builder::new()
        .name("spotify-likes".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| Error::Unavailable)?;
            runtime.block_on(async move {
                let session = connect_session(&client_id, &access).await?;
                let outcome =
                    fetch_likes_page_async(&session, page_token.as_deref().unwrap_or("")).await;
                session.shutdown();
                outcome
            })
        })
        .map_err(|_| Error::Unavailable)?
        .join()
        .map_err(|_| Error::Unavailable)?
}

fn collection_headers() -> HeaderMap {
    let media = HeaderValue::from_static("application/vnd.collection-v2.spotify.proto");
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, media.clone());
    headers.insert(ACCEPT, media);
    headers
}

async fn collection_page(
    session: &librespot_core::Session,
    page_token: &str,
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
            Some(collection_headers()),
            Some(&body),
        ),
    )
    .await
    .map_err(|_| Error::Unavailable)?
    .map_err(|err| map_session_error(&err))?;

    decode_page_response(&raw)
}

async fn fetch_likes_page_async(
    session: &librespot_core::Session,
    page_token: &str,
) -> Result<LikePage, Error> {
    // The collection also contains episodes and tombstones. A page of those
    // alone is not the end of the music library. Follow only fresh cursors.
    let mut token = page_token.to_owned();
    let mut seen = HashSet::new();
    let (ordered, next_token) = loop {
        if token.len() > 4093 || !seen.insert(token.clone()) {
            return Err(Error::InvalidResponse);
        }
        let page = collection_page(session, &token).await?;
        let ordered = extract_collection_track_uris(&page.items)?;
        if !ordered.is_empty() || page.next_page_token.is_empty() {
            break (ordered, page.next_page_token);
        }
        if page.items.is_empty() || seen.len() >= 16 {
            return Err(Error::InvalidResponse);
        }
        token = page.next_page_token;
    };
    let mut resolved = HashMap::with_capacity(ordered.len());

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
            for item in array.extension_data {
                let Some(any) = item.extension_data.as_ref() else {
                    continue;
                };
                if any.value.is_empty() {
                    continue;
                }
                let Ok(proto) = ProtoTrack::parse_from_bytes(&any.value) else {
                    continue;
                };
                if let Some(mut track) = proto_track_to_library(&proto)
                    && let SourceId::Remote { track_id, .. } = &mut track.source
                {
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

    let tracks = complete_tracks(ordered, resolved)?;
    let next = (!next_token.is_empty()).then(|| format!("sp:{next_token}"));

    Ok(LikePage {
        tracks,
        next,
        total: None,
    })
}

fn complete_tracks(
    ordered: Vec<(String, SpotifyUri)>,
    mut resolved: HashMap<String, Track>,
) -> Result<Vec<Track>, Error> {
    ordered
        .into_iter()
        .map(|(id, _)| resolved.remove(&id).ok_or(Error::InvalidResponse))
        .collect()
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
        assert_eq!(decode_page_response(&[]), Err(Error::InvalidResponse));
        assert_eq!(decode_page_response(&[26, 1, b's']).unwrap().items.len(), 0);
        let id = "4uLU6hMCjMI75M1A2tKUQC";
        let uri = SpotifyUri::from_uri(&format!("spotify:track:{id}")).unwrap();
        assert_eq!(
            complete_tracks(vec![(id.into(), uri)], HashMap::new()),
            Err(Error::InvalidResponse)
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
