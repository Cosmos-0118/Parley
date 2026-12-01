use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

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

static LOGGED_HOSTS: Mutex<Option<HashSet<String>>> = Mutex::new(None);
static REASON_NO_CONTENT: OnceLock<HSTRING> = OnceLock::new();
static HEADERS_EMPTY: OnceLock<HSTRING> = OnceLock::new();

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
    let reason = REASON_NO_CONTENT.get_or_init(|| HSTRING::from("No Content"));
    let headers = HEADERS_EMPTY.get_or_init(|| HSTRING::from("Content-Length: 0"));
    let response = unsafe { env.CreateWebResourceResponse(None, 204, reason, headers)? };
    unsafe { args.SetResponse(&response)? };
    Ok(())
}

fn note_blocked(uri: &str) {
    let host = policy::host_slice(uri);
    let mut guard = match LOGGED_HOSTS.lock() {
        Ok(guard) => guard,
        Err(_) => return,
    };
    let seen = guard.get_or_insert_with(HashSet::new);
    if seen.len() < 64 && !seen.contains(host) {
        seen.insert(host.to_string());
        logging::log(&format!("blocked {host}"));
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
