use url::Url;

use crate::client::{ClientError, Service, Track};

pub fn from_link(link: &str, title: &str, artist: &str) -> Result<Track, ClientError> {
    let url = Url::parse(link.trim()).map_err(|_| ClientError::InvalidTrack)?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || title.trim().is_empty()
    {
        return Err(ClientError::InvalidTrack);
    }

    let segments: Vec<_> = url
        .path_segments()
        .ok_or(ClientError::InvalidTrack)?
        .filter(|segment| !segment.is_empty())
        .collect();
    let (service, track_id) = match (url.host_str(), segments.as_slice()) {
        (Some("open.spotify.com"), ["track", id] | [_, "track", id]) => {
            (Service::Spotify, (*id).into())
        }
        (
            Some("music.yandex.ru" | "music.yandex.com"),
            ["track", id] | ["album", _, "track", id],
        ) => (Service::YandexMusic, (*id).into()),
        (Some("youtu.be"), [id]) => (Service::YouTube, (*id).into()),
        (
            Some("youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com"),
            ["watch"],
        ) => {
            let id = url.query_pairs().find(|(key, _)| key == "v");
            let (_, id) = id.ok_or(ClientError::InvalidTrack)?;
            (Service::YouTube, id.into_owned())
        }
        _ => return Err(ClientError::InvalidTrack),
    };
    if !valid_link_id(&service, &track_id) {
        return Err(ClientError::InvalidTrack);
    }

    Ok(Track {
        service,
        track_id,
        title: title.trim().to_owned(),
        artist: artist.trim().to_owned(),
    })
}

pub fn source_url(service: Service, track_id: &str) -> Result<String, ClientError> {
    if !valid_link_id(&service, track_id) {
        return Err(ClientError::InvalidTrack);
    }

    let base = match service {
        Service::Spotify => "https://open.spotify.com/track/",
        Service::YandexMusic => "https://music.yandex.ru/track/",
        Service::YouTube => "https://www.youtube.com/watch?v=",
    };
    Ok(format!("{base}{track_id}"))
}

fn valid_link_id(service: &Service, id: &str) -> bool {
    match service {
        Service::Spotify => id.len() == 22 && id.bytes().all(|byte| byte.is_ascii_alphanumeric()),
        Service::YandexMusic => {
            (1..=16).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit())
        }
        Service::YouTube => {
            id.len() == 11
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_public_source_urls_from_share_links() {
        for (link, canonical) in [
            (
                "https://open.spotify.com/intl-de/track/1LLXZFeAHK9R4xUramtUKw?si=share",
                "https://open.spotify.com/track/1LLXZFeAHK9R4xUramtUKw",
            ),
            (
                "https://music.yandex.ru/album/419460/track/71263",
                "https://music.yandex.ru/track/71263",
            ),
            (
                "https://youtu.be/oCRQj_zyPjk?t=42",
                "https://www.youtube.com/watch?v=oCRQj_zyPjk",
            ),
            (
                "https://music.youtube.com/watch?v=oCRQj_zyPjk&list=RDAMVM",
                "https://www.youtube.com/watch?v=oCRQj_zyPjk",
            ),
        ] {
            let track = from_link(link, " Title ", " Artist ").unwrap();
            assert_eq!(track.title, "Title");
            assert_eq!(
                source_url(track.service, &track.track_id).unwrap(),
                canonical
            );
        }
    }

    #[test]
    fn rejects_other_origins_and_invalid_ids() {
        for link in [
            "https://youtu.be.example.com/oCRQj_zyPjk",
            "https://www.youtube.com/watch?v=%2Fredirect",
            "http://music.yandex.ru/track/71263",
        ] {
            assert!(from_link(link, "Title", "").is_err(), "{link}");
        }
    }
}
