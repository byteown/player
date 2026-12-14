//! Serve only the packaged YouTube host page under an isolated WebView2 origin.
//! No Tauri capabilities are granted to this origin or the embedded site.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tauri::{Manager, State};

#[derive(Default, Clone)]
pub struct Frame(Arc<AtomicBool>);

#[tauri::command]
pub fn youtube_embedded_available(frame: State<'_, Frame>) -> bool {
    frame.0.load(Ordering::Acquire)
}

pub fn setup(app: &tauri::App) {
    let frame = Frame::default();
    app.manage(frame.clone());
    #[cfg(windows)]
    {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_DENY_CORS, ICoreWebView2_3,
        };
        use windows_core::{HSTRING, Interface};
        let Some(main) = app.get_webview_window("main") else {
            return;
        };
        #[cfg(debug_assertions)]
        let folder = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("youtube-frame");
        #[cfg(not(debug_assertions))]
        let Ok(folder) = app
            .path()
            .resolve("youtube-frame", tauri::path::BaseDirectory::Resource)
        else {
            return;
        };
        if !["index.html", "frame.js", "frame.css"]
            .iter()
            .all(|asset| folder.join(asset).is_file())
        {
            return;
        }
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
            frame.0.store(result.is_ok(), Ordering::Release);
        });
    }
}
