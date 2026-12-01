//! Parley is a Win32 host around WhatsApp Web.
//!
//! `app` runs the window loop. `platform` talks to Win32. `ui` is the tray
//! mark and the stylesheet injected into the page. `webview` owns the
//! WebView2 session, the request filter, and which URLs are allowed to load.

mod app;
pub(crate) mod config;
mod logging;
mod paths;
mod platform;
mod state;
mod ui;
mod webview;

pub(crate) const WEBVIEW2_BOOTSTRAP: &str = "https://go.microsoft.com/fwlink/p/?LinkId=2124703";

pub fn run() -> Result<(), String> {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        logging::log(&info.to_string());
        previous(info);
    }));

    if let Err(err) = app::run() {
        logging::log(&err);
        let body = if err.contains(WEBVIEW2_BOOTSTRAP) || !looks_like_webview_error(&err) {
            err.clone()
        } else {
            format!("{err}\n\nWebView2 runtime: {WEBVIEW2_BOOTSTRAP}")
        };
        platform::windows::error_box(&body);
        Err(err)
    } else {
        Ok(())
    }
}

fn looks_like_webview_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("webview") || lower.contains("edge") || lower.contains("0x800")
}
