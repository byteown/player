use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};

use player_services::yandex::parse_oauth_fragment;
use player_services::youtube_music::validate_cookie_header;
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindowBuilder, WindowEvent};

use crate::client::ClientError;

const YANDEX_WINDOW_LABEL: &str = "auth-yandex";
const YOUTUBE_WINDOW_LABEL: &str = "auth-youtube";
const YOUTUBE_MUSIC_URL: &str = "https://music.youtube.com";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum YandexAuthOutcome {
    Pending,
    Token {
        access_token: String,
        expires_in: Option<u64>,
    },
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum YoutubeAuthOutcome {
    Pending,
    Cookies(String),
    Cancelled,
}

#[derive(Default)]
pub struct AuthWindowManager {
    yandex: Arc<Mutex<Option<YandexAuthOutcome>>>,
    youtube: Arc<Mutex<Option<YoutubeAuthOutcome>>>,
}

impl AuthWindowManager {
    pub fn open_yandex_login(&self, app: &AppHandle, url: Url) -> Result<(), ClientError> {
        close_window_if_open(app, YANDEX_WINDOW_LABEL);
        *self.yandex.lock().map_err(|_| ClientError::Unexpected)? =
            Some(YandexAuthOutcome::Pending);

        let slot = Arc::clone(&self.yandex);
        let close_handle = app.clone();
        let window = WebviewWindowBuilder::new(app, YANDEX_WINDOW_LABEL, WebviewUrl::External(url))
            .title("Вход в Яндекс Музыку")
            .inner_size(480.0, 680.0)
            .center()
            .resizable(true)
            .incognito(true)
            .on_navigation(move |nav_url| {
                if nav_url.scheme() != "https" {
                    return false;
                }
                if let Some(outcome) = inspect_yandex_url(nav_url) {
                    if let Ok(mut guard) = slot.lock() {
                        *guard = Some(outcome);
                    }
                    close_window_async(&close_handle, YANDEX_WINDOW_LABEL);
                    return false;
                }
                true
            })
            .build()
            .map_err(|_| ClientError::YandexUnavailable)?;

        let slot_close = Arc::clone(&self.yandex);
        window.on_window_event(move |event| {
            if matches!(event, WindowEvent::Destroyed)
                && let Ok(mut guard) = slot_close.lock()
                && matches!(guard.as_ref(), Some(YandexAuthOutcome::Pending))
            {
                *guard = Some(YandexAuthOutcome::Cancelled);
            }
        });
        Ok(())
    }

    pub fn poll_yandex(&self, app: &AppHandle) -> Option<YandexAuthOutcome> {
        let current = self.yandex.lock().ok().and_then(|g| g.clone())?;
        if !matches!(current, YandexAuthOutcome::Pending) {
            if matches!(
                current,
                YandexAuthOutcome::Token { .. } | YandexAuthOutcome::Cancelled
            ) && let Ok(mut guard) = self.yandex.lock()
            {
                *guard = None;
            }
            return Some(current);
        }

        let Some(window) = app.get_webview_window(YANDEX_WINDOW_LABEL) else {
            if let Ok(mut guard) = self.yandex.lock() {
                *guard = None;
            }
            return Some(YandexAuthOutcome::Cancelled);
        };
        if let Ok(url) = window.url()
            && let Some(outcome) = inspect_yandex_url(&url)
        {
            if let Ok(mut guard) = self.yandex.lock() {
                *guard = None;
            }
            close_window_async(app, YANDEX_WINDOW_LABEL);
            return Some(outcome);
        }
        Some(YandexAuthOutcome::Pending)
    }

    pub fn cancel_yandex(&self, app: &AppHandle) {
        if let Ok(mut guard) = self.yandex.lock() {
            *guard = None;
        }
        close_window_if_open(app, YANDEX_WINDOW_LABEL);
    }

    pub fn open_youtube_login(&self, app: &AppHandle) -> Result<(), ClientError> {
        close_window_if_open(app, YOUTUBE_WINDOW_LABEL);
        *self.youtube.lock().map_err(|_| ClientError::Unexpected)? =
            Some(YoutubeAuthOutcome::Pending);

        let url = Url::parse(YOUTUBE_MUSIC_URL).expect("fixed YouTube Music URL");
        let window =
            WebviewWindowBuilder::new(app, YOUTUBE_WINDOW_LABEL, WebviewUrl::External(url))
                .title("Вход в YouTube Music")
                .inner_size(520.0, 720.0)
                .center()
                .resizable(true)
                .incognito(true)
                .user_agent(desktop_user_agent())
                .on_navigation(|nav_url| nav_url.scheme() == "https")
                .build()
                .map_err(|_| ClientError::YoutubeUnavailable)?;

        let slot_close = Arc::clone(&self.youtube);
        window.on_window_event(move |event| {
            if matches!(event, WindowEvent::Destroyed)
                && let Ok(mut guard) = slot_close.lock()
                && matches!(guard.as_ref(), Some(YoutubeAuthOutcome::Pending))
            {
                *guard = Some(YoutubeAuthOutcome::Cancelled);
            }
        });
        Ok(())
    }

    pub fn poll_youtube(&self, app: &AppHandle) -> Option<YoutubeAuthOutcome> {
        let current = self.youtube.lock().ok().and_then(|g| g.clone())?;
        if !matches!(current, YoutubeAuthOutcome::Pending) {
            if let Ok(mut guard) = self.youtube.lock() {
                *guard = None;
            }
            return Some(current);
        }

        let Some(window) = app.get_webview_window(YOUTUBE_WINDOW_LABEL) else {
            if let Ok(mut guard) = self.youtube.lock() {
                *guard = None;
            }
            return Some(YoutubeAuthOutcome::Cancelled);
        };

        let ytm_url = Url::parse(YOUTUBE_MUSIC_URL).expect("fixed YouTube Music URL");
        if let Ok(current_url) = window.url()
            && current_url.host_str() == Some("music.youtube.com")
            && let Ok(cookies) = window.cookies_for_url(ytm_url)
        {
            let pairs: Vec<(String, String)> = cookies
                .into_iter()
                .map(|c| (c.name().to_owned(), c.value().to_owned()))
                .collect();
            if let Some(header) = build_youtube_cookie_header(&pairs) {
                if let Ok(mut guard) = self.youtube.lock() {
                    *guard = None;
                }
                close_window_async(app, YOUTUBE_WINDOW_LABEL);
                return Some(YoutubeAuthOutcome::Cookies(header));
            }
        }
        Some(YoutubeAuthOutcome::Pending)
    }

    pub fn cancel_youtube(&self, app: &AppHandle) {
        if let Ok(mut guard) = self.youtube.lock() {
            *guard = None;
        }
        close_window_if_open(app, YOUTUBE_WINDOW_LABEL);
    }
}

fn close_window_if_open(app: &AppHandle, label: &str) {
    if let Some(window) = app.get_webview_window(label) {
        let _ = window.close();
    }
}

fn close_window_async(app: &AppHandle, label: &'static str) {
    let handle = app.clone();
    std::thread::spawn(move || {
        if let Some(window) = handle.get_webview_window(label) {
            let _ = window.close();
        }
    });
}

fn inspect_yandex_url(url: &Url) -> Option<YandexAuthOutcome> {
    let fragment = url.fragment()?;
    match parse_oauth_fragment(fragment) {
        Ok(Some((access_token, expires_in))) => Some(YandexAuthOutcome::Token {
            access_token,
            expires_in,
        }),
        Ok(None) => None,
        Err(_) => Some(YandexAuthOutcome::Cancelled),
    }
}

pub(crate) fn build_youtube_cookie_header(cookies: &[(String, String)]) -> Option<String> {
    let mut seen = HashSet::new();
    let mut parts = Vec::new();
    for (name, value) in cookies {
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() || value.is_empty() || !seen.insert(name.to_owned()) {
            continue;
        }
        parts.push(format!("{name}={value}"));
    }
    let joined = parts.join("; ");
    validate_cookie_header(&joined).ok()
}

fn desktop_user_agent() -> &'static str {
    #[cfg(windows)]
    {
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
    }
    #[cfg(target_os = "macos")]
    {
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15"
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_youtube_cookie_header_only_when_authenticated() {
        let guest_only = vec![("VISITOR_INFO1_LIVE".into(), "guest".into())];
        assert!(build_youtube_cookie_header(&guest_only).is_none());

        let authed = vec![
            ("SID".into(), "sid123".into()),
            ("__Secure-3PAPISID".into(), "sapi456".into()),
            ("SID".into(), "duplicate".into()),
        ];
        let header = build_youtube_cookie_header(&authed).unwrap();
        assert!(header.contains("SAPISID=sapi456;"));
        assert!(header.contains("SID=sid123"));
        assert!(!header.contains("duplicate"));
    }

    #[test]
    fn inspects_yandex_redirect_fragments() {
        let token_url =
            Url::parse("https://music.yandex.ru/#access_token=y0_abc&expires_in=3600").unwrap();
        assert_eq!(
            inspect_yandex_url(&token_url),
            Some(YandexAuthOutcome::Token {
                access_token: "y0_abc".into(),
                expires_in: Some(3600),
            })
        );

        let deny_url = Url::parse("https://music.yandex.ru/#error=access_denied").unwrap();
        assert_eq!(
            inspect_yandex_url(&deny_url),
            Some(YandexAuthOutcome::Cancelled)
        );

        let unrelated = Url::parse("https://passport.yandex.ru/auth#mode=qr").unwrap();
        assert_eq!(inspect_yandex_url(&unrelated), None);
    }
}
