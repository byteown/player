use std::{env, io, time::Duration};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use url::Url;

const PLAYLIST_ITEMS_URL: &str = "https://youtube.googleapis.com/youtube/v3/playlistItems";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlaylistPage {
    items: Vec<PlaylistItem>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct PlaylistItem {
    snippet: Snippet,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snippet {
    title: String,
    resource_id: ResourceId,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResourceId {
    video_id: Option<String>,
}

pub fn print_playlist(url: &Url) -> Result<()> {
    let playlist_id = playlist_id(url)?;
    let api_key = env::var("YOUTUBE_API_KEY")
        .ok()
        .filter(|key| !key.trim().is_empty())
        .context("Set YOUTUBE_API_KEY to a YouTube Data API v3 key")?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .max_redirects(0)
        .build()
        .into();
    write_playlist(
        &agent,
        PLAYLIST_ITEMS_URL,
        api_key.trim(),
        &playlist_id,
        io::stdout().lock(),
    )
}

fn write_playlist(
    agent: &ureq::Agent,
    endpoint: &str,
    api_key: &str,
    playlist_id: &str,
    mut output: impl io::Write,
) -> Result<()> {
    let mut page_token = None;

    loop {
        let mut request = agent
            .get(endpoint)
            .header("X-Goog-Api-Key", api_key)
            .query("part", "snippet")
            .query("playlistId", playlist_id)
            .query("maxResults", "50");

        if let Some(token) = &page_token {
            request = request.query("pageToken", token);
        }

        let mut response = request
            .call()
            .context("Could not retrieve YouTube playlist items")?;

        if !response.status().is_success() {
            bail!(
                "YouTube playlist request returned HTTP {}",
                response.status()
            );
        }

        let page: PlaylistPage = response
            .body_mut()
            .read_json()
            .context("Could not read the YouTube playlist response")?;

        write_items(&mut output, page.items)?;

        page_token = page.next_page_token;
        if page_token.is_none() {
            return Ok(());
        }
    }
}

fn playlist_id(url: &Url) -> Result<String> {
    let mut ids = url.query_pairs().filter(|(key, _)| key == "list");
    let Some((_, id)) = ids.next() else {
        bail!("Expected a YouTube URL with a playlist ID in the list parameter");
    };

    if ids.next().is_some() || !is_youtube_id(&id) {
        bail!("Invalid YouTube playlist ID");
    }

    Ok(id.into_owned())
}

fn is_youtube_id(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn write_items(mut output: impl io::Write, items: Vec<PlaylistItem>) -> io::Result<()> {
    for item in items {
        let Snippet { title, resource_id } = item.snippet;
        if let Some(id) = resource_id.video_id.filter(|id| is_youtube_id(id)) {
            let title = title.replace(char::is_control, " ");
            writeln!(output, "{title}  https://www.youtube.com/watch?v={id}")?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
    };

    use super::*;

    #[test]
    fn reads_playlist_id_from_a_watch_url() {
        let url = Url::parse("https://www.youtube.com/watch?v=abc&list=PL1-_2").unwrap();
        assert_eq!(playlist_id(&url).unwrap(), "PL1-_2");
    }

    #[test]
    fn rejects_missing_invalid_and_ambiguous_playlist_ids() {
        for query in ["v=abc", "list=", "list=PL%26abc", "list=PL1&list=PL2"] {
            let url = Url::parse(&format!("https://www.youtube.com/playlist?{query}")).unwrap();
            assert!(playlist_id(&url).is_err(), "{query}");
        }
    }

    #[test]
    fn reads_all_pages_and_prints_video_links() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/playlistItems", server.local_addr().unwrap());
        let server = thread::spawn(move || {
            let first_page = r#"{
                "items": [
                    {"snippet": {"title": "First\nvideo", "resourceId": {"videoId": "clip-1"}}},
                    {"snippet": {"title": "Unavailable", "resourceId": {}}}
                ],
                "nextPageToken": "next"
            }"#;
            let second_page = r#"{
                "items": [{"snippet": {"title": "Second video", "resourceId": {"videoId": "clip-2"}}}]
            }"#;

            for (query, body) in [("", first_page), ("&pageToken=next", second_page)] {
                let (mut stream, _) = server.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut lines = BufReader::new(&stream).lines();
                assert_eq!(
                    lines.next().unwrap().unwrap(),
                    format!(
                        "GET /playlistItems?part=snippet&playlistId=PL123&maxResults=50{query} HTTP/1.1"
                    )
                );
                assert!(
                    lines
                        .map(|line| line.unwrap())
                        .take_while(|line| !line.is_empty())
                        .any(|line| line.eq_ignore_ascii_case("x-goog-api-key: test-key"))
                );
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(5)))
            .build()
            .into();
        let mut output = Vec::new();

        write_playlist(&agent, &endpoint, "test-key", "PL123", &mut output).unwrap();

        assert_eq!(
            String::from_utf8(output).unwrap(),
            "First video  https://www.youtube.com/watch?v=clip-1\n\
             Second video  https://www.youtube.com/watch?v=clip-2\n"
        );
        server.join().unwrap();
    }
}
