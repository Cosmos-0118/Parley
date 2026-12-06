use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2Environment, ICoreWebView2_22,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
};
use webview2_com::WebResourceRequestedEventHandler;
use windows::core::{Interface, HSTRING, PWSTR};
use windows::Win32::System::Com::CoTaskMemFree;
use wry::WebViewExtWindows;

use crate::logging;

use super::policy::{self, CompiledPolicy};

const MAX_TRACKED_HOSTS: usize = 64;
const SUMMARY_INTERVAL: Duration = Duration::from_secs(60);

struct HostStat {
    total: u64,
    pending: u64,
    last_logged: Instant,
}

static BLOCK_STATS: Mutex<Option<HashMap<String, HostStat>>> = Mutex::new(None);
static REASON_NO_CONTENT: OnceLock<HSTRING> = OnceLock::new();

pub fn install(webview: &wry::WebView, rules: &[String]) -> Result<(), String> {
    if rules.is_empty() {
        return Ok(());
    }
    let core = webview.webview();
    let env = webview.environment();
    let patterns: Vec<String> = rules
        .iter()
        .flat_map(|rule| policy::filter_patterns(rule))
        .collect();
    let compiled = CompiledPolicy::new(rules);
    unsafe {
        add_filters(&core, &patterns)?;
        let mut token = 0i64;
        let handler = WebResourceRequestedEventHandler::create(Box::new(move |_sender, args| {
            let Some(args) = args else {
                return Ok(());
            };
            if let Err(err) = block_if_needed(&env, &args, &compiled) {
                logging::log(&format!("resource filter: {err}"));
            }
            Ok(())
        }));
        core.add_WebResourceRequested(&handler, &mut token)
            .map_err(|err| err.to_string())?;
    }
    logging::log(&format!(
        "network filter active ({} rules, {} patterns)",
        rules.len(),
        patterns.len()
    ));
    Ok(())
}

unsafe fn add_filters(webview: &ICoreWebView2, patterns: &[String]) -> Result<(), String> {
    for pattern in patterns {
        let filter = HSTRING::from(pattern);
        let result = if let Ok(newer) = webview.cast::<ICoreWebView2_22>() {
            unsafe {
                newer.AddWebResourceRequestedFilterWithRequestSourceKinds(
                    &filter,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
                )
            }
        } else {
            unsafe {
                webview
                    .AddWebResourceRequestedFilter(&filter, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)
            }
        };
        if let Err(err) = result {
            logging::log(&format!("skipping filter {pattern}: {err}"));
        }
    }
    Ok(())
}

fn block_if_needed(
    env: &ICoreWebView2Environment,
    args: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2WebResourceRequestedEventArgs,
    compiled: &CompiledPolicy,
) -> windows::core::Result<()> {
    let request = unsafe { args.Request()? };
    let mut raw = PWSTR::null();
    unsafe { request.Uri(&mut raw)? };
    let uri = take_pwstr(raw);
    if !compiled.is_blocked(&uri) {
        return Ok(());
    }
    note_blocked(&uri);
    let origin = request_origin(&request);
    let reason = REASON_NO_CONTENT.get_or_init(|| HSTRING::from("No Content"));
    let headers = HSTRING::from(blocked_response_headers(origin.as_deref()));
    let response = unsafe { env.CreateWebResourceResponse(None, 204, reason, &headers)? };
    unsafe { args.SetResponse(&response)? };
    Ok(())
}

fn request_origin(
    request: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2WebResourceRequest,
) -> Option<String> {
    let headers = unsafe { request.Headers().ok()? };
    let mut raw = PWSTR::null();
    unsafe { headers.GetHeader(&HSTRING::from("Origin"), &mut raw).ok()? };
    let origin = take_pwstr(raw);
    (!origin.is_empty()).then_some(origin)
}

/// True for `https://web.whatsapp.com` and any `*.whatsapp.com` / `*.whatsapp.net`
/// origin (optional port). Rejects anything with a path, userinfo or odd characters
/// so the value can be echoed into a response header safely.
fn is_allowed_origin(origin: &str) -> bool {
    let Some(rest) = origin.strip_prefix("https://") else {
        return false;
    };
    let (host, port) = match rest.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (rest, None),
    };
    if let Some(port) = port {
        if port.is_empty() || port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return false;
    }
    let host = host.to_ascii_lowercase();
    host == "whatsapp.com"
        || host.ends_with(".whatsapp.com")
        || host == "whatsapp.net"
        || host.ends_with(".whatsapp.net")
}

/// Headers for the synthesized `204`. WhatsApp Web's cross-origin `fetch`/XHR to
/// blocked telemetry hosts (e.g. crashlogs.whatsapp.net) must see a CORS-valid
/// success, otherwise it throws `Failed to fetch` and retries from IndexedDB forever.
fn blocked_response_headers(origin: Option<&str>) -> String {
    match origin.filter(|origin| is_allowed_origin(origin)) {
        Some(origin) => format!(
            "Access-Control-Allow-Origin: {origin}\r\nAccess-Control-Allow-Credentials: true\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: *\r\nVary: Origin\r\nContent-Length: 0"
        ),
        None => String::from(
            "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: *\r\nContent-Length: 0",
        ),
    }
}

/// Records a blocked request. Returns a log line for the first hit on a host and
/// then at most one summary per `SUMMARY_INTERVAL` while new hits keep arriving.
fn record_hit(stats: &mut HashMap<String, HostStat>, host: &str, now: Instant) -> Option<String> {
    if let Some(stat) = stats.get_mut(host) {
        stat.total += 1;
        stat.pending += 1;
        if now.duration_since(stat.last_logged) >= SUMMARY_INTERVAL {
            let line = format!(
                "blocked {host}: {} more requests ({} total)",
                stat.pending, stat.total
            );
            stat.pending = 0;
            stat.last_logged = now;
            return Some(line);
        }
        return None;
    }
    if stats.len() >= MAX_TRACKED_HOSTS {
        return None;
    }
    stats.insert(
        host.to_string(),
        HostStat {
            total: 1,
            pending: 0,
            last_logged: now,
        },
    );
    Some(format!("blocked {host}"))
}

fn note_blocked(uri: &str) {
    let host = policy::host_slice(uri);
    let line = {
        let Ok(mut guard) = BLOCK_STATS.lock() else {
            return;
        };
        record_hit(guard.get_or_insert_with(HashMap::new), host, Instant::now())
    };
    if let Some(line) = line {
        logging::log(&line);
    }
}

fn take_pwstr(ptr: PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let text = unsafe { ptr.to_string().unwrap_or_default() };
    unsafe { CoTaskMemFree(Some(ptr.0 as _)) };
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_only_whatsapp_https_origins() {
        assert!(is_allowed_origin("https://web.whatsapp.com"));
        assert!(is_allowed_origin("https://static.whatsapp.net"));
        assert!(is_allowed_origin("https://WEB.whatsapp.com:443"));
        assert!(!is_allowed_origin("http://web.whatsapp.com"));
        assert!(!is_allowed_origin("https://evil.com"));
        assert!(!is_allowed_origin("https://.whatsapp.com"));
        assert!(!is_allowed_origin("https://whatsapp.com.evil.com"));
        assert!(!is_allowed_origin("https://web.whatsapp.com/path"));
        assert!(!is_allowed_origin("https://a@web.whatsapp.com"));
        assert!(!is_allowed_origin("https://web.whatsapp.com:x"));
        assert!(!is_allowed_origin("https://web.whatsapp.com\r\nX: y"));
        assert!(!is_allowed_origin("null"));
    }

    #[test]
    fn cors_headers_echo_allowed_origin_else_wildcard() {
        let h = blocked_response_headers(Some("https://web.whatsapp.com"));
        assert!(h.contains("Access-Control-Allow-Origin: https://web.whatsapp.com\r\n"));
        assert!(h.contains("Access-Control-Allow-Credentials: true\r\n"));
        assert!(h.contains("Vary: Origin\r\n"));
        assert!(h.ends_with("Content-Length: 0"));

        for origin in [None, Some("https://evil.com"), Some("null")] {
            let h = blocked_response_headers(origin);
            assert!(h.contains("Access-Control-Allow-Origin: *\r\n"));
            assert!(!h.contains("Credentials"));
            assert!(h.contains("Access-Control-Allow-Methods: GET, POST, OPTIONS"));
            assert!(h.ends_with("Content-Length: 0"));
        }
    }

    #[test]
    fn block_logging_logs_first_hit_then_throttled_summaries() {
        let mut stats = HashMap::new();
        let t0 = Instant::now();
        assert_eq!(
            record_hit(&mut stats, "crashlogs.whatsapp.net", t0).as_deref(),
            Some("blocked crashlogs.whatsapp.net")
        );
        assert!(record_hit(&mut stats, "crashlogs.whatsapp.net", t0).is_none());
        assert!(record_hit(
            &mut stats,
            "crashlogs.whatsapp.net",
            t0 + Duration::from_secs(30)
        )
        .is_none());
        let line = record_hit(
            &mut stats,
            "crashlogs.whatsapp.net",
            t0 + Duration::from_secs(61),
        )
        .expect("summary after interval");
        assert!(line.contains("3 more requests (4 total)"), "{line}");
        assert!(record_hit(
            &mut stats,
            "crashlogs.whatsapp.net",
            t0 + Duration::from_secs(62)
        )
        .is_none());
    }
}
