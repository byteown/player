use anyhow::{Context, Result, bail};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    Spotify,
    YandexMusic,
    YouTube,
}

pub fn parse_url(input: &str) -> Result<(Service, Url)> {
    let url = Url::parse(input).context("Expected a service URL")?;

    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        bail!("Expected an HTTPS URL without credentials or a custom port");
    }

    let service = match url.host_str() {
        Some("open.spotify.com") => Service::Spotify,
        Some("music.yandex.ru" | "music.yandex.com") => Service::YandexMusic,
        Some(
            "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" | "youtu.be",
        ) => Service::YouTube,
        _ => bail!("Expected a Spotify, Yandex Music or YouTube URL"),
    };

    Ok((service, url))
}

pub fn open_url(service: Service, url: &Url) -> Result<()> {
    let name = match service {
        Service::Spotify => "Spotify",
        Service::YandexMusic => "Yandex Music",
        Service::YouTube => "YouTube",
    };

    open::that(url.as_str()).with_context(|| format!("Could not open {name}"))?;
    println!("Opened {name} through the system URL handler");

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_supported_share_links() {
        for (input, service) in [
            ("https://open.spotify.com/track/1?si=2", Service::Spotify),
            (
                "https://music.yandex.ru/album/1/track/2",
                Service::YandexMusic,
            ),
            ("https://youtu.be/1", Service::YouTube),
            (
                "https://music.youtube.com/playlist?list=PL123",
                Service::YouTube,
            ),
        ] {
            let (actual, url) = parse_url(input).unwrap();
            assert_eq!(actual, service);
            assert_eq!(url.as_str(), input);
        }
    }

    #[test]
    fn rejects_urls_outside_supported_origins() {
        for input in [
            "http://open.spotify.com/track/1",
            "https://open.spotify.com.example.com/track/1",
            "https://open.spotify.com@example.com/track/1",
            "https://example.com@open.spotify.com/track/1",
            "https://music.yandex.ru:444/album/1",
            "file:///audio.mp3",
        ] {
            assert!(parse_url(input).is_err(), "{input}");
        }
    }
}
