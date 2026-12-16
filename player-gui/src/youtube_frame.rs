//! Serve only the packaged YouTube host page under an isolated origin.
//! No Tauri capabilities are granted to this origin or the embedded site.
use std::{
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};
use tauri::{Manager, State};

#[cfg(not(windows))]
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    thread,
    time::Duration,
};

#[derive(Default, Clone)]
pub struct Frame(Arc<RwLock<Option<String>>>);

impl Frame {
    pub fn origin(&self) -> Option<String> {
        self.0.read().ok().and_then(|guard| guard.as_ref().cloned())
    }

    fn set_origin(&self, origin: String) {
        if let Ok(mut guard) = self.0.write() {
            *guard = Some(origin);
        }
    }
}

#[tauri::command]
pub fn youtube_embedded_available(frame: State<'_, Frame>) -> bool {
    frame.origin().is_some()
}

#[tauri::command]
pub fn youtube_frame_origin(frame: State<'_, Frame>) -> Option<String> {
    frame.origin()
}

pub fn setup(app: &tauri::App) {
    let frame = Frame::default();
    app.manage(frame.clone());
    let Some(folder) = resolve_folder(app) else {
        return;
    };

    #[cfg(windows)]
    {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_DENY_CORS, ICoreWebView2_3,
        };
        use windows_core::{HSTRING, Interface};
        let Some(main) = app.get_webview_window("main") else {
            return;
        };
        if !["index.html", "frame.js", "frame.css"]
            .iter()
            .all(|asset| folder.join(asset).is_file())
        {
            return;
        }
        let origin = format!("https://{}", app.config().identifier);
        let host = HSTRING::from(app.config().identifier.as_str());
        let path = HSTRING::from(folder.as_os_str());
        let _ = main.with_webview(move |webview| {
            // SAFETY: Tauri runs this closure on the owning WebView2 UI thread.
            // COM objects and both UTF-16 buffers stay alive through the call.
            let result = unsafe {
                webview
                    .controller()
                    .CoreWebView2()
                    .and_then(|view| view.cast::<ICoreWebView2_3>())
                    .and_then(|view| {
                        view.SetVirtualHostNameToFolderMapping(
                            &host,
                            &path,
                            COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_DENY_CORS,
                        )
                    })
            };
            if result.is_ok() {
                frame.set_origin(origin);
            }
        });
    }

    #[cfg(not(windows))]
    {
        let Some(assets) = load_assets(&folder) else {
            return;
        };
        let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) else {
            return;
        };
        let Ok(addr) = listener.local_addr() else {
            return;
        };
        frame.set_origin(format!("http://127.0.0.1:{}", addr.port()));
        let assets = Arc::new(assets);
        let _ = thread::Builder::new()
            .name("youtube-frame-host".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let assets = Arc::clone(&assets);
                    let _ = thread::Builder::new()
                        .name("youtube-frame-req".into())
                        .spawn(move || serve_connection(stream, &assets));
                }
            });
    }
}

fn resolve_folder(app: &tauri::App) -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    {
        let _ = app;
        Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("youtube-frame"))
    }
    #[cfg(not(debug_assertions))]
    {
        app.path()
            .resolve("youtube-frame", tauri::path::BaseDirectory::Resource)
            .ok()
    }
}

#[cfg(any(not(windows), test))]
const MAX_ASSET_BYTES: usize = 256 * 1024;
#[cfg(any(not(windows), test))]
const MAX_REQUEST_BYTES: usize = 4096;
#[cfg(any(not(windows), test))]
const FRAME_CSP: &str = "default-src 'none'; script-src 'self' https://www.youtube.com; frame-src https://www.youtube.com; style-src 'self'; base-uri 'none'; form-action 'none'";

#[cfg(any(not(windows), test))]
struct Assets {
    index: Vec<u8>,
    script: Vec<u8>,
    style: Vec<u8>,
}

#[cfg(not(windows))]
fn load_assets(folder: &Path) -> Option<Assets> {
    Some(Assets {
        index: read_asset(&folder.join("index.html"))?,
        script: read_asset(&folder.join("frame.js"))?,
        style: read_asset(&folder.join("frame.css"))?,
    })
}

#[cfg(not(windows))]
fn read_asset(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_ASSET_BYTES as u64 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    (bytes.len() <= MAX_ASSET_BYTES).then_some(bytes)
}

#[cfg(not(windows))]
fn serve_connection(mut stream: TcpStream, assets: &Assets) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut raw = Vec::with_capacity(1024);
    let mut buf = [0_u8; 1024];
    while raw.len() < MAX_REQUEST_BYTES {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(read) => {
                let remaining = MAX_REQUEST_BYTES - raw.len();
                raw.extend_from_slice(&buf[..read.min(remaining)]);
                if raw.windows(4).any(|w| w == b"\r\n\r\n") || raw.windows(2).any(|w| w == b"\n\n")
                {
                    break;
                }
            }
            Err(_) => return,
        }
    }
    let response = handle_request(&raw, assets);
    let _ = stream.write_all(&response);
}

#[cfg(any(not(windows), test))]
fn handle_request(raw: &[u8], assets: &Assets) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(raw) else {
        return error_response(400, "Bad Request", None);
    };
    let Some(first_line) = text.lines().next() else {
        return error_response(400, "Bad Request", None);
    };
    let mut parts = first_line.trim_end_matches('\r').split_whitespace();
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return error_response(400, "Bad Request", None);
    };
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return error_response(400, "Bad Request", None);
    }

    let head_only = match method {
        "GET" => false,
        "HEAD" => true,
        _ => return error_response(405, "Method Not Allowed", Some("Allow: GET, HEAD\r\n")),
    };

    let path = target.split_once('?').map_or(target, |(p, _)| p);
    let (content_type, body): (&str, &[u8]) = match path {
        "/" | "/index.html" => ("text/html; charset=utf-8", &assets.index),
        "/frame.js" => ("text/javascript; charset=utf-8", &assets.script),
        "/frame.css" => ("text/css; charset=utf-8", &assets.style),
        _ => return error_response(404, "Not Found", None),
    };

    let mut response = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: strict-origin-when-cross-origin\r\n\
         Content-Security-Policy: {FRAME_CSP}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    if !head_only {
        response.extend_from_slice(body);
    }
    response
}

#[cfg(any(not(windows), test))]
fn error_response(status: u16, reason: &str, extra_header: Option<&str>) -> Vec<u8> {
    let extra = extra_header.unwrap_or("");
    format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Length: 0\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         {extra}\
         Connection: close\r\n\r\n"
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_assets() -> Assets {
        Assets {
            index: b"<html>index</html>".to_vec(),
            script: b"console.log('frame');".to_vec(),
            style: b"body{margin:0}".to_vec(),
        }
    }

    #[test]
    fn serves_only_packaged_assets_with_security_headers() {
        let assets = fixture_assets();

        let index = String::from_utf8(handle_request(
            b"GET /index.html?parent=tauri%3A%2F%2Flocalhost HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            &assets,
        ))
        .unwrap();
        assert!(index.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(index.contains("Content-Type: text/html; charset=utf-8\r\n"));
        assert!(index.contains("Referrer-Policy: strict-origin-when-cross-origin\r\n"));
        assert!(index.contains(&format!("Content-Security-Policy: {FRAME_CSP}\r\n")));
        assert!(index.ends_with("\r\n\r\n<html>index</html>"));

        let root = String::from_utf8(handle_request(b"GET / HTTP/1.1\r\n\r\n", &assets)).unwrap();
        assert!(root.ends_with("<html>index</html>"));

        let js =
            String::from_utf8(handle_request(b"GET /frame.js HTTP/1.1\r\n\r\n", &assets)).unwrap();
        assert!(js.contains("Content-Type: text/javascript; charset=utf-8\r\n"));
        assert!(js.ends_with("console.log('frame');"));

        let css =
            String::from_utf8(handle_request(b"GET /frame.css HTTP/1.1\r\n\r\n", &assets)).unwrap();
        assert!(css.contains("Content-Type: text/css; charset=utf-8\r\n"));
        assert!(css.ends_with("body{margin:0}"));

        let head =
            String::from_utf8(handle_request(b"HEAD /frame.js HTTP/1.1\r\n\r\n", &assets)).unwrap();
        assert!(head.contains(&format!("Content-Length: {}\r\n", assets.script.len())));
        assert!(head.ends_with("\r\n\r\n"));
    }

    #[test]
    fn rejects_unknown_paths_methods_and_malformed_requests() {
        let assets = fixture_assets();

        for path in [
            "/../ui/app.js",
            "/%2e%2e/Cargo.toml",
            "/unknown.txt",
            "/favicon.ico",
        ] {
            let req = format!("GET {path} HTTP/1.1\r\n\r\n");
            let res = String::from_utf8(handle_request(req.as_bytes(), &assets)).unwrap();
            assert!(res.starts_with("HTTP/1.1 404 Not Found\r\n"), "{path}");
        }

        let post = String::from_utf8(handle_request(
            b"POST /index.html HTTP/1.1\r\n\r\n",
            &assets,
        ))
        .unwrap();
        assert!(post.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"));
        assert!(post.contains("Allow: GET, HEAD\r\n"));

        let bad = String::from_utf8(handle_request(b"GARBAGE", &assets)).unwrap();
        assert!(bad.starts_with("HTTP/1.1 400 Bad Request\r\n"));
    }
}
