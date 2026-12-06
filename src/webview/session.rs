use std::time::{Duration, Instant};

use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event_loop::EventLoopWindowTarget;
use tao::window::{Window, WindowBuilder, WindowId};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
};
use wry::dpi::{PhysicalPosition as ChildPosition, PhysicalSize as ChildSize};
use wry::{
    MemoryUsageLevel, PageLoadEvent, PermissionKind, PermissionResponse, Rect, ScrollBarStyle,
    WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows,
};

use crate::app::event::UserEvent;
use crate::config::{Account, Config, ParsedProxy, WHATSAPP_URL};
use crate::logging;
use crate::platform::{titlebar, windows};
use crate::state::{AccountState, AppState};
use crate::ui::inject;

use super::env::{self, EnvPool};
use super::{filter, policy};

pub const TIMER_TRIM: usize = titlebar::TIMER_ID_BASE + 1;
pub const TIMER_CALL_REPROBE: usize = titlebar::TIMER_ID_BASE + 2;
pub const TIMER_CRASH_RECOVER: usize = titlebar::TIMER_ID_BASE + 3;
pub const TIMER_RESUME_NUDGE: usize = titlebar::TIMER_ID_BASE + 4;
pub const TIMER_REPLY_SLEEP: usize = titlebar::TIMER_ID_BASE + 5;
pub const TIMER_REPLY_TIMEOUT: usize = titlebar::TIMER_ID_BASE + 6;
pub const TIMER_LOW_MEMORY: usize = titlebar::TIMER_ID_BASE + 7;
pub const TIMER_MEMORY_RELAX: usize = titlebar::TIMER_ID_BASE + 8;
pub const TIMER_PROBE_TIMEOUT: usize = titlebar::TIMER_ID_BASE + 9;
pub const TIMER_AUDIO_SUSTAINED: usize = titlebar::TIMER_ID_BASE + 10;

const CALL_REPROBE_MS: u32 = 15_000;
const CRASH_DEBOUNCE_MS: u32 = 500;
const RESUME_SETTLE_MS: u32 = 1_500;
const REPLY_SLEEP_MS: u32 = 650;
const REPLY_TIMEOUT_MS: u32 = 5_000;
/// Hidden sessions wait this long before the first low-memory pulse so brief
/// hide/show cycles never touch V8/Blink caches.
const LOW_MEMORY_DELAY_MS: u32 = 45_000;
/// How long the renderer is held at `MemoryUsageLevel::Low` per pulse.
const MEMORY_RELAX_MS: u32 = 3_000;
/// Minimum gap between pulses so repeated sleep/wake or audio events never
/// thrash `LowMemoryNotification` GC / JIT eviction.
const MEMORY_PULSE_COOLDOWN: Duration = Duration::from_secs(15 * 60);
/// Upper bound on a renderer liveness probe; a hung renderer never calls back.
const PROBE_TIMEOUT_MS: u32 = 2_000;
/// Notification chimes last well under this; only longer audio counts as media.
const AUDIO_SUSTAINED_MS: u32 = 3_500;
const CRASH_WINDOW: Duration = Duration::from_secs(60);
const MAX_CRASH_RELOADS: usize = 3;

/// Why a call probe was started; decides what a negative result means.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ProbePurpose {
    /// Right after hiding: decide whether the page is in a call.
    Sleep,
    /// Warm-for-media re-check (audio stopped, or periodic): clears warmth if idle.
    Media,
    /// Gate before pulsing `MemoryUsageLevel::Low`.
    Pulse,
}

pub struct Session {
    pub webview: WebView,
    pub window: Window,
    pub account_id: String,
    pub label: String,
    pub proxy: Option<ParsedProxy>,
    pub env_key: String,
    pub profile_dir: std::path::PathBuf,
    pub asleep: bool,
    pub warm_for_media: bool,
    pub user_shown: bool,
    pub initial_sleep_done: bool,
    pub needs_place: bool,
    pub dark: bool,
    pub generation: u64,
    pub reply_generation: Option<u64>,
    pub pending_reply_notif_id: Option<u64>,
    pub title: String,
    /// Declined call whose headless DOM action has not reported completion yet.
    pending_call_action: Option<u64>,
    /// `MemoryUsageLevel::Low` is currently applied (mid-pulse).
    memory_low: bool,
    last_memory_pulse: Option<Instant>,
    probe_token: u64,
    probe_pending: Option<ProbePurpose>,
    crash_times: Vec<Instant>,
    unresponsive_times: Vec<Instant>,
    pending_crash_kind: Option<i32>,
}

#[allow(clippy::too_many_arguments)]
pub fn open(
    target: &EventLoopWindowTarget<UserEvent>,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
    config: &Config,
    account: &Account,
    app_state: &AppState,
    env_pool: &mut EnvPool,
    watch_power: bool,
    start_hidden: bool,
) -> Result<Session, String> {
    let initial_dark = app_state.is_dark(&account.id);
    let saved = app_state.accounts.get(&account.id).copied();

    let (rgba, width, height) = crate::ui::icon::rgba(64);
    let icon = tao::window::Icon::from_rgba(rgba, width, height)
        .map_err(|err| format!("window icon: {err}"))?;

    let mut builder = WindowBuilder::new()
        .with_title(format!("Parley — {}", account.label))
        .with_min_inner_size(LogicalSize::new(420.0, 560.0))
        .with_window_icon(Some(icon))
        .with_visible(false);

    if let Some(saved) = saved {
        let (x, y, w, h) = windows::clamp_window_rect(saved.x, saved.y, saved.width, saved.height);
        builder = builder.with_inner_size(PhysicalSize::new(w, h));
        if !start_hidden {
            builder = builder.with_position(PhysicalPosition::new(x, y));
        } else {
            builder = builder.with_position(PhysicalPosition::new(-16_000, -16_000));
        }
    } else {
        builder = builder.with_inner_size(LogicalSize::new(1100.0, 760.0));
        if start_hidden {
            builder = builder.with_position(PhysicalPosition::new(-16_000, -16_000));
        }
    }

    let window = builder.build(target).map_err(|err| err.to_string())?;
    let window_id = window.id();
    titlebar::install(&window, initial_dark, watch_power, proxy.clone());

    let needs_place = start_hidden;
    if !needs_place && saved.is_none() {
        place_centered(&window);
    }

    let parsed_proxy = account
        .proxy
        .as_deref()
        .map(crate::config::parse_proxy)
        .transpose()?;

    let (webview, env_key, profile_dir) = attach_webview(
        &window,
        window_id,
        &account.id,
        &parsed_proxy,
        config,
        initial_dark,
        env_pool,
        proxy,
    )?;

    // Reveal the window only AFTER WebView2 is attached and configured with the
    // matching dark/light background color (eliminating the startup flash).
    if needs_place {
        window.set_visible(false);
    } else {
        if saved.is_some_and(|s| s.maximized) {
            window.set_maximized(true);
        }
        window.set_visible(true);
    }

    logging::log(&format!(
        "account '{}' ready ({}, env={})",
        account.id,
        profile_dir.display(),
        env_key
    ));

    Ok(Session {
        webview,
        window,
        account_id: account.id.clone(),
        label: account.label.clone(),
        proxy: parsed_proxy,
        env_key,
        profile_dir,
        asleep: false,
        warm_for_media: false,
        user_shown: !start_hidden,
        initial_sleep_done: false,
        needs_place,
        dark: initial_dark,
        generation: 0,
        reply_generation: None,
        pending_reply_notif_id: None,
        title: format!("Parley — {}", account.label),
        pending_call_action: None,
        memory_low: false,
        last_memory_pulse: None,
        probe_token: 0,
        probe_pending: None,
        crash_times: Vec::new(),
        unresponsive_times: Vec::new(),
        pending_crash_kind: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn attach_webview(
    window: &Window,
    window_id: WindowId,
    account_id: &str,
    parsed_proxy: &Option<ParsedProxy>,
    config: &Config,
    initial_dark: bool,
    env_pool: &mut EnvPool,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
) -> Result<(WebView, String, std::path::PathBuf), String> {
    let resolved = env_pool.resolve(
        account_id,
        parsed_proxy,
        config,
        config.account.len(),
        proxy.clone(),
    )?;
    let webview = build_webview(
        window,
        resolved.environment,
        resolved.profile_name.as_deref(),
        config,
        initial_dark,
        proxy.clone(),
        window_id,
    )?;

    // Configure native COM settings, Job Object, ProcessFailed, AudioChanged,
    // and network filters BEFORE navigating so zero boot requests can race past.
    env::configure_webview(&webview, window_id, initial_dark, env_pool.job(), proxy);
    if let Err(err) = filter::install(&webview, &config.block_urls) {
        logging::log(&format!("filter for {account_id}: {err}"));
    }
    webview
        .load_url(WHATSAPP_URL)
        .map_err(|err| format!("navigate {account_id}: {err}"))?;

    Ok((webview, resolved.env_key, resolved.profile_dir))
}

fn build_webview(
    window: &Window,
    environment: webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment,
    profile_name: Option<&str>,
    config: &Config,
    initial_dark: bool,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
    window_id: WindowId,
) -> Result<WebView, String> {
    let title_proxy = proxy.clone();
    let theme_proxy = proxy.clone();
    let load_proxy = proxy;
    let script = inject::initialization_script(config);
    let bg = if initial_dark {
        (0x11, 0x1B, 0x21, 0xFF)
    } else {
        (0xF0, 0xF2, 0xF5, 0xFF)
    };

    let mut builder = WebViewBuilder::new()
        .with_environment(environment)
        .with_bounds(content_bounds(window))
        .with_autoplay(true)
        .with_clipboard(true)
        .with_devtools(cfg!(debug_assertions))
        .with_browser_accelerator_keys(false)
        .with_general_autofill_enabled(false)
        .with_browser_extensions_enabled(false)
        .with_scroll_bar_style(ScrollBarStyle::FluentOverlay)
        .with_background_color(bg)
        .with_initialization_script(script)
        .with_ipc_handler(move |request| {
            if let Some(ev) = parse_page_ipc(window_id, request.body()) {
                let _ = theme_proxy.send_event(ev);
            }
        })
        .with_permission_handler(decide_permission)
        .with_navigation_handler(|url| {
            let allowed = policy::navigation_allowed(&url);
            if !allowed {
                logging::log(&format!("blocked navigation {url}"));
            }
            allowed
        })
        .with_new_window_req_handler(|url, _features| {
            if policy::is_http(&url) && !url.to_ascii_lowercase().starts_with(WHATSAPP_URL) {
                windows::open_url(&url);
            }
            wry::NewWindowResponse::Deny
        })
        .with_document_title_changed_handler(move |title| {
            let _ = title_proxy.send_event(UserEvent::Title {
                id: window_id,
                title,
            });
        })
        .with_on_page_load_handler(move |event, _url| {
            if matches!(event, PageLoadEvent::Finished) {
                let _ = load_proxy.send_event(UserEvent::Loaded(window_id));
            }
        });

    if let Some(name) = profile_name {
        builder = builder.with_profile_name(name);
    }

    builder
        .build_as_child(window)
        .map_err(|err| format!("{err}\n\nWebView2 runtime: {}", crate::WEBVIEW2_BOOTSTRAP))
}

fn parse_page_ipc(window_id: WindowId, body: &str) -> Option<UserEvent> {
    if body == "theme:dark" {
        return Some(UserEvent::Theme {
            id: window_id,
            dark: true,
        });
    }
    if body == "theme:light" {
        return Some(UserEvent::Theme {
            id: window_id,
            dark: false,
        });
    }
    if let Some(rest) = body.strip_prefix("notif:") {
        let mut parts = rest.splitn(5, '|');
        let notif_id = parts.next()?.parse::<u64>().ok()?;
        let tag = inject::decode_uri_component(parts.next()?);
        let title = inject::decode_uri_component(parts.next()?);
        let msg = inject::decode_uri_component(parts.next()?);
        // The icon is optional: it is posted separately (`notif_icon:`) once resolved.
        let icon = inject::decode_uri_component(parts.next().unwrap_or(""));
        return Some(UserEvent::Notification {
            id: window_id,
            notif_id,
            tag,
            title,
            body: msg,
            icon,
        });
    }
    if let Some(rest) = body.strip_prefix("notif_icon:") {
        let (notif_id, icon) = rest.split_once('|')?;
        let icon = inject::decode_uri_component(icon);
        if icon.is_empty() {
            return None;
        }
        return Some(UserEvent::NotificationIcon {
            id: window_id,
            notif_id: notif_id.parse::<u64>().ok()?,
            icon,
        });
    }
    if let Some(rest) = body.strip_prefix("notif_close:") {
        let notif_id = rest.parse::<u64>().ok()?;
        return Some(UserEvent::NotificationClosed {
            id: window_id,
            notif_id,
        });
    }
    if let Some(rest) = body.strip_prefix("reply_result:") {
        let mut parts = rest.splitn(3, '|');
        let notif_id = parts.next()?.parse::<u64>().ok()?;
        let ok = parts.next()? == "1";
        let reason = inject::decode_uri_component(parts.next().unwrap_or(""));
        return Some(UserEvent::ReplyResult {
            id: window_id,
            notif_id,
            ok,
            reason,
        });
    }
    if let Some(rest) = body.strip_prefix("call_action_done:") {
        return Some(UserEvent::CallActionDone {
            id: window_id,
            notif_id: rest.parse::<u64>().ok()?,
        });
    }
    None
}

fn decide_permission(kind: PermissionKind) -> PermissionResponse {
    match kind {
        PermissionKind::Microphone
        | PermissionKind::Camera
        | PermissionKind::Notifications
        | PermissionKind::ClipboardRead
        | PermissionKind::Autoplay
        | PermissionKind::WindowManagement => PermissionResponse::Allow,
        PermissionKind::Geolocation | PermissionKind::Sensors | PermissionKind::Midi => {
            PermissionResponse::Deny
        }
        _ => PermissionResponse::Default,
    }
}

pub fn browser_args(proxy: &Option<ParsedProxy>, max_js_heap_mb: u32) -> String {
    // TrySuspend is intentionally not used: it freezes scripts and the socket.
    // MemoryUsageTargetLevel::Low triggers Chromium's MemoryPressureListener
    // (V8::LowMemoryNotification across main + Workers, Blink cache purge, and
    // PartitionAlloc MEM_DECOMMIT) while keeping WebSockets alive; it is only
    // pulsed briefly, never held. UseEcoQoSForBackgroundProcess and the two
    // --disable-*-throttling flags keep a hidden renderer out of Windows 11
    // Efficiency Mode and keep WebRTC/signaling timers unclamped during calls.
    let mut args = String::from(
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,BackForwardCache,Translate,AutofillServerCommunication,OptimizationHints,MediaRouter,DialMediaRouteProvider,GlobalMediaControls,PrivacySandboxAdsAPIs,BrowsingTopics,AttributionReportingCrossAppWeb,InterestFeedContentSuggestions,HeavyAdIntervention,IntensiveWakeUpThrottling,UseEcoQoSForBackgroundProcess,msEdgeCollections,msEdgeMiniMenu --disable-renderer-backgrounding --disable-background-timer-throttling --autoplay-policy=no-user-gesture-required --process-per-site --disable-breakpad --disable-component-update --disable-domain-reliability --disable-metrics --disable-metrics-reporting --disable-sync --no-pings --disable-background-networking --disk-cache-size=134217728",
    );
    if max_js_heap_mb >= 512 {
        args.push_str(&format!(
            " --js-flags=--max-old-space-size={max_js_heap_mb}"
        ));
    }
    if let Some(proxy) = proxy {
        args.push_str(" --proxy-server=");
        args.push_str(&proxy.scheme);
        args.push_str("://");
        args.push_str(&proxy.host);
        args.push(':');
        args.push_str(&proxy.port);
    }
    args
}

pub fn place_centered(window: &Window) {
    let Some(monitor) = window
        .current_monitor()
        .or_else(|| window.primary_monitor())
    else {
        return;
    };
    let screen = monitor.size();
    let outer = window.outer_size();
    let origin = monitor.position();
    window.set_outer_position(PhysicalPosition::new(
        origin.x + (screen.width.saturating_sub(outer.width) / 2) as i32,
        origin.y + (screen.height.saturating_sub(outer.height) / 2) as i32,
    ));
}

/// The webview fills the client area below the title bar.
fn content_bounds(window: &Window) -> Rect {
    let size = window.inner_size();
    let bar = (titlebar::height(window).max(0) as u32).min(size.height);
    Rect {
        position: ChildPosition::new(0, bar as i32).into(),
        size: ChildSize::new(size.width, size.height - bar).into(),
    }
}

/// Re-fits the webview after the window size or DPI changed.
pub fn layout(session: &Session) {
    let size = session.window.inner_size();
    if size.width == 0 || size.height == 0 {
        return;
    }
    let _ = session.webview.set_bounds(content_bounds(&session.window));
}

pub fn notify_moved(session: &Session) {
    env::notify_parent_moved(&session.webview);
}

pub fn apply_theme(session: &mut Session, dark: bool) {
    session.dark = dark;
    titlebar::set_theme(&session.window, dark);
    env::apply_theme_colors(&session.webview, dark);
}

pub fn capture_state(session: &Session) -> Option<AccountState> {
    if session.needs_place || session.window.is_minimized() || !session.window.is_visible() {
        return None;
    }
    let size = session.window.inner_size();
    if size.width < 200 || size.height < 200 {
        return None;
    }
    let pos = session.window.outer_position().ok()?;
    Some(AccountState {
        x: pos.x,
        y: pos.y,
        width: size.width,
        height: size.height,
        maximized: session.window.is_maximized(),
        dark: session.dark,
    })
}

pub fn begin_sleep(session: &mut Session, proxy: tao::event_loop::EventLoopProxy<UserEvent>) {
    begin_sleep_inner(session, proxy, true);
}

/// Drops WebView2 into low-memory sleep when minimized to the taskbar without
/// hiding the window into the system tray.
pub fn begin_minimized_sleep(
    session: &mut Session,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
) {
    begin_sleep_inner(session, proxy, false);
}

fn begin_sleep_inner(
    session: &mut Session,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
    hide_window: bool,
) {
    if session.asleep {
        if hide_window {
            session.window.set_visible(false);
        }
        return;
    }
    session.asleep = true;
    session.generation = session.generation.wrapping_add(1);
    session.reply_generation = None;
    session.pending_call_action = None;
    kill_sleep_timers(session);
    windows::kill_timer(&session.window, TIMER_REPLY_TIMEOUT);
    session.probe_pending = None;
    if session.memory_low {
        restore_memory_normal(session);
    }
    // A blurred chat list must not outlive the window it was blurred for.
    let _ = session.webview.evaluate_script(inject::focus_script(false));
    if hide_window {
        session.window.set_visible(false);
        logging::log(&format!("sleep {}", session.account_id));
    } else {
        logging::log(&format!("minimized sleep {}", session.account_id));
    }

    // Hide immediately and never gate on the renderer: with `IsVisible == false`
    // Chromium keeps the WebSocket, notifications and WebRTC audio running, and a
    // hung renderer must not be able to keep the page "visible" forever.
    set_rendering(&session.webview, false);

    // Fast native check: if WebView2 is actively outputting audio (call or voice
    // note), keep the media pipeline warm and rely on `IsDocumentPlayingAudioChanged`.
    if env::is_playing_audio(&session.webview) {
        keep_warm_for_media(session, false);
        return;
    }

    // Secondary check catches muted or ringing calls with live WebRTC streams.
    probe_call(session, proxy, ProbePurpose::Sleep);
}

pub fn resume_from_minimize(session: &mut Session) {
    if !session.asleep {
        return;
    }
    session.generation = session.generation.wrapping_add(1);
    session.reply_generation = None;
    session.pending_call_action = None;
    session.asleep = false;
    session.warm_for_media = false;
    session.user_shown = true;
    // Restore the memory level before the page becomes visible again.
    reset_sleep_state(session);
    set_rendering(&session.webview, true);
    layout(session);
    if windows::is_foreground(&session.window) {
        let _ = session.webview.evaluate_script(inject::focus_script(false));
        env::move_focus(&session.webview);
    }
    logging::log(&format!("resume {}", session.account_id));
}

/// Cancels every sleep-side timer (memory pulse, probe, audio, trim, reprobe).
fn kill_sleep_timers(session: &Session) {
    for timer in [
        TIMER_TRIM,
        TIMER_CALL_REPROBE,
        TIMER_REPLY_SLEEP,
        TIMER_LOW_MEMORY,
        TIMER_MEMORY_RELAX,
        TIMER_PROBE_TIMEOUT,
        TIMER_AUDIO_SUSTAINED,
    ] {
        windows::kill_timer(&session.window, timer);
    }
}

fn restore_memory_normal(session: &mut Session) {
    session.memory_low = false;
    let _ = session
        .webview
        .set_memory_usage_level(MemoryUsageLevel::Normal);
}

/// Drops all sleep/memory/probe/audio state and restores `Normal` memory.
fn reset_sleep_state(session: &mut Session) {
    kill_sleep_timers(session);
    session.probe_pending = None;
    restore_memory_normal(session);
}

/// Delay before the next low-memory pulse attempt: the debounce, extended to
/// whatever is left of the cooldown after the previous pulse.
fn low_memory_delay_ms(last_pulse: Option<Instant>, now: Instant) -> u32 {
    let remaining = match last_pulse {
        Some(last) => MEMORY_PULSE_COOLDOWN.saturating_sub(now.saturating_duration_since(last)),
        None => Duration::ZERO,
    };
    let ms = remaining.as_millis().min(u32::MAX as u128) as u32;
    ms.max(LOW_MEMORY_DELAY_MS)
}

fn pulse_allowed(last_pulse: Option<Instant>, now: Instant) -> bool {
    match last_pulse {
        Some(last) => now.saturating_duration_since(last) >= MEMORY_PULSE_COOLDOWN,
        None => true,
    }
}

fn schedule_low_memory(session: &Session) {
    let ms = low_memory_delay_ms(session.last_memory_pulse, Instant::now());
    windows::set_timer(&session.window, TIMER_LOW_MEMORY, ms);
}

fn arm_trim(session: &Session, config: &Config) {
    if config.trim_working_set_secs > 0 {
        let ms = config
            .trim_working_set_secs
            .saturating_mul(1000)
            .min(u32::MAX as u64) as u32;
        windows::set_timer(&session.window, TIMER_TRIM, ms);
    }
}

fn probe_call(
    session: &mut Session,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
    purpose: ProbePurpose,
) {
    session.probe_token = session.probe_token.wrapping_add(1);
    session.probe_pending = Some(purpose);
    let token = session.probe_token;
    let generation = session.generation;
    let id = session.window.id();
    // A wedged renderer never invokes the callback; the timer resolves it.
    windows::set_timer(&session.window, TIMER_PROBE_TIMEOUT, PROBE_TIMEOUT_MS);
    let callback_proxy = proxy.clone();
    let started = session
        .webview
        .evaluate_script_with_callback(inject::CALL_PROBE, move |value| {
            let calling = value.trim().trim_matches('"') == "true";
            let _ = callback_proxy.send_event(UserEvent::Probe {
                id,
                generation,
                token,
                calling,
            });
        });
    if started.is_err() {
        let _ = proxy.send_event(UserEvent::Probe {
            id,
            generation,
            token,
            calling: false,
        });
    }
}

/// Marks the hidden session as media-active and cancels all memory-reduction
/// timers. Never touches visibility: only `wake*`/`resume_from_minimize` may
/// show the page, so a chime can't un-hide a minimized window's renderer.
fn keep_warm_for_media(session: &mut Session, schedule_reprobe: bool) {
    let newly_warm = !session.warm_for_media;
    session.warm_for_media = true;
    for timer in [
        TIMER_LOW_MEMORY,
        TIMER_MEMORY_RELAX,
        TIMER_AUDIO_SUSTAINED,
        TIMER_TRIM,
    ] {
        windows::kill_timer(&session.window, timer);
    }
    if session.memory_low {
        restore_memory_normal(session);
    }
    if schedule_reprobe {
        windows::set_timer(&session.window, TIMER_CALL_REPROBE, CALL_REPROBE_MS);
    } else {
        windows::kill_timer(&session.window, TIMER_CALL_REPROBE);
    }
    if newly_warm {
        logging::log(&format!(
            "{} hidden during active audio/call; media pipeline left warm",
            session.account_id
        ));
    }
}

pub fn apply_probe(
    session: &mut Session,
    calling: bool,
    generation: u64,
    token: u64,
    config: &Config,
) {
    if windows::is_shutting_down() {
        return;
    }
    if !session.asleep || session.generation != generation || session.probe_token != token {
        return;
    }
    // Already resolved (e.g. by the timeout): a late callback is ignored.
    let Some(purpose) = session.probe_pending.take() else {
        return;
    };
    windows::kill_timer(&session.window, TIMER_PROBE_TIMEOUT);
    resolve_probe(session, purpose, calling, config);
}

fn resolve_probe(session: &mut Session, purpose: ProbePurpose, calling: bool, config: &Config) {
    let playing = env::is_playing_audio(&session.webview);
    if calling || playing {
        keep_warm_for_media(session, !playing);
        return;
    }
    match purpose {
        ProbePurpose::Pulse => pulse_memory(session),
        ProbePurpose::Sleep | ProbePurpose::Media => settle_asleep(session, config),
    }
}

/// The hidden session is idle: keep rendering off, schedule trim and the
/// (debounced, cooldown-limited) low-memory pulse.
fn settle_asleep(session: &mut Session, config: &Config) {
    session.warm_for_media = false;
    windows::kill_timer(&session.window, TIMER_CALL_REPROBE);
    set_rendering(&session.webview, false);
    arm_trim(session, config);
    schedule_low_memory(session);
}

/// Briefly applies `MemoryUsageLevel::Low` (GC, JIT eviction, cache purge) and
/// relaxes back to `Normal` shortly after, keeping the page hidden throughout.
fn pulse_memory(session: &mut Session) {
    let now = Instant::now();
    if !pulse_allowed(session.last_memory_pulse, now) {
        schedule_low_memory(session);
        return;
    }
    session.last_memory_pulse = Some(now);
    session.memory_low = true;
    let _ = session
        .webview
        .set_memory_usage_level(MemoryUsageLevel::Low);
    windows::set_timer(&session.window, TIMER_MEMORY_RELAX, MEMORY_RELAX_MS);
    logging::log(&format!("memory pulse {}", session.account_id));
}

pub fn on_audio_changed(
    session: &mut Session,
    playing: bool,
    config: &Config,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
) {
    if windows::is_shutting_down() || !session.asleep {
        return;
    }
    if playing {
        for timer in [
            TIMER_LOW_MEMORY,
            TIMER_MEMORY_RELAX,
            TIMER_TRIM,
            TIMER_CALL_REPROBE,
        ] {
            windows::kill_timer(&session.window, timer);
        }
        if session.memory_low {
            restore_memory_normal(session);
        }
        // Notification chimes last well under a second; only audio that is
        // still playing when this fires is treated as a call or voice note.
        if !session.warm_for_media {
            windows::set_timer(&session.window, TIMER_AUDIO_SUSTAINED, AUDIO_SUSTAINED_MS);
        }
    } else {
        windows::kill_timer(&session.window, TIMER_AUDIO_SUSTAINED);
        if session.warm_for_media {
            // Audio stopped while still hidden: double-check for a muted WebRTC
            // call before dropping back to idle sleep.
            probe_call(session, proxy, ProbePurpose::Media);
        } else if session.reply_generation.is_none() {
            arm_trim(session, config);
            schedule_low_memory(session);
        }
    }
}

pub fn on_timer(
    session: &mut Session,
    timer_id: usize,
    config: &Config,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
) {
    if windows::is_shutting_down() {
        return;
    }
    match timer_id {
        TIMER_TRIM => {
            if session.asleep && !session.warm_for_media && !env::is_playing_audio(&session.webview)
            {
                env::trim_session_renderer(&session.webview, session.account_id.clone());
            }
        }
        TIMER_CALL_REPROBE => {
            if session.asleep && session.warm_for_media {
                probe_call(session, proxy, ProbePurpose::Media);
            }
        }
        TIMER_LOW_MEMORY => {
            if session.asleep
                && !session.warm_for_media
                && session.reply_generation.is_none()
                && !env::is_playing_audio(&session.webview)
            {
                if pulse_allowed(session.last_memory_pulse, Instant::now()) {
                    probe_call(session, proxy, ProbePurpose::Pulse);
                } else {
                    schedule_low_memory(session);
                }
            }
        }
        TIMER_PROBE_TIMEOUT => {
            if let Some(purpose) = session.probe_pending.take() {
                logging::log(&format!(
                    "renderer probe timed out ({})",
                    session.account_id
                ));
                if session.asleep {
                    resolve_probe(session, purpose, false, config);
                }
            }
        }
        TIMER_MEMORY_RELAX => {
            if session.memory_low {
                restore_memory_normal(session);
                if session.asleep && !session.warm_for_media {
                    arm_trim(session, config);
                    schedule_low_memory(session);
                }
            }
        }
        TIMER_AUDIO_SUSTAINED => {
            if session.asleep && !session.warm_for_media && env::is_playing_audio(&session.webview)
            {
                keep_warm_for_media(session, false);
            }
        }
        TIMER_CRASH_RECOVER => {
            if let Some(kind) = session.pending_crash_kind.take() {
                recover_from_process_failed(session, kind);
            }
        }
        TIMER_RESUME_NUDGE => {
            let _ = session.webview.evaluate_script(inject::RESUME_NUDGE);
            if !session.asleep && session.window.is_visible() {
                layout(session);
            }
        }
        TIMER_REPLY_SLEEP => {
            let matches_gen = session.reply_generation == Some(session.generation);
            session.reply_generation = None;
            let not_shown = !session.window.is_visible() || session.window.is_minimized();
            if matches_gen && session.asleep && not_shown {
                // Always drop headless rendering back off, even if a short chime
                // is playing right now; audio continues with `IsVisible == false`.
                set_rendering(&session.webview, false);
                if !session.warm_for_media && !env::is_playing_audio(&session.webview) {
                    settle_asleep(session, config);
                }
            }
        }
        TIMER_REPLY_TIMEOUT => {
            let had_reply = session.pending_reply_notif_id.is_some();
            if let Some(notif_id) = session.pending_reply_notif_id.take() {
                let _ = proxy.send_event(UserEvent::ReplyResult {
                    id: session.window.id(),
                    notif_id,
                    ok: false,
                    reason: "Reply timed out".into(),
                });
            }
            // The decline's DOM action never reported back (hung/failed JS):
            // re-sleep anyway so the session can't stay headless-awake.
            if session.pending_call_action.take().is_some() && !had_reply {
                finish_quick_reply(session);
            }
        }
        _ => {}
    }
}

pub fn open_notification(session: &mut Session, app_state: &AppState, notif_id: u64, title: &str) {
    wake(session, app_state);
    let script = inject::open_notification_script(notif_id, title);
    let _ = session.webview.evaluate_script(&script);
}

pub fn begin_quick_reply(session: &mut Session, notif_id: u64, title: &str, text: &str) {
    session.pending_reply_notif_id = Some(notif_id);
    wake_headless(session);
    windows::set_timer(&session.window, TIMER_REPLY_TIMEOUT, REPLY_TIMEOUT_MS);
    let script = inject::quick_reply_script(notif_id, title, text);
    let _ = session.webview.evaluate_script(&script);
}

/// Wakes a sleeping WebView2 renderer while keeping the Win32 HWND hidden, so
/// React can mount and act on the page. `finish_quick_reply` re-sleeps it.
fn wake_headless(session: &mut Session) {
    if !session.asleep {
        return;
    }
    session.generation = session.generation.wrapping_add(1);
    session.reply_generation = Some(session.generation);
    // Restore the memory level first, then let the renderer paint headlessly.
    reset_sleep_state(session);
    set_rendering(&session.webview, true);
}

/// Accepts or declines the ringing call shown in the toast. Accepting brings
/// Parley forward (the call UI lives in the page); declining stays headless.
pub fn answer_call(
    session: &mut Session,
    app_state: &AppState,
    notif_id: u64,
    title: &str,
    accept: bool,
) {
    let was_asleep = session.asleep;
    if accept {
        wake(session, app_state);
    } else {
        wake_headless(session);
    }
    let script = inject::call_action_script(notif_id, title, accept);
    let _ = session.webview.evaluate_script(&script);
    if !accept && was_asleep {
        // Re-sleep when the page reports the button press (`call_action_done`),
        // not on a fixed delay that races the script's own polling. The shared
        // reply timeout is the fallback if the script never reports back.
        session.pending_call_action = Some(notif_id);
        windows::set_timer(&session.window, TIMER_REPLY_TIMEOUT, REPLY_TIMEOUT_MS);
    }
}

/// The page finished (or gave up) pressing Accept/Decline for `notif_id`.
pub fn on_call_action_done(session: &mut Session, notif_id: u64) {
    if session.pending_call_action == Some(notif_id) {
        session.pending_call_action = None;
        if session.pending_reply_notif_id.is_none() {
            finish_quick_reply(session);
        }
    }
}

pub fn finish_quick_reply(session: &mut Session) {
    session.pending_reply_notif_id = None;
    windows::kill_timer(&session.window, TIMER_REPLY_TIMEOUT);
    if session.asleep
        && session.reply_generation == Some(session.generation)
        && (!session.window.is_visible() || session.window.is_minimized())
    {
        windows::set_timer(&session.window, TIMER_REPLY_SLEEP, REPLY_SLEEP_MS);
    }
}

pub fn on_power_resume(session: &Session) {
    windows::set_timer(&session.window, TIMER_RESUME_NUDGE, RESUME_SETTLE_MS);
}

pub fn on_process_failed(session: &mut Session, kind: i32) {
    if windows::is_shutting_down() {
        return;
    }
    if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED.0 {
        // Handled once at the EnvironmentGroup level via BrowserExited.
        logging::log(&format!(
            "process failed ({}): browser process exited",
            session.account_id
        ));
        return;
    }
    if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED.0 {
        logging::log(&format!(
            "process failed ({}): subframe renderer exited",
            session.account_id
        ));
        return;
    }
    // Debounce briefly so an OS shutdown killing msedgewebview2.exe ahead of
    // WM_QUERYENDSESSION never triggers a spurious reload.
    session.pending_crash_kind = Some(kind);
    windows::set_timer(&session.window, TIMER_CRASH_RECOVER, CRASH_DEBOUNCE_MS);
}

fn recover_from_process_failed(session: &mut Session, kind: i32) {
    if windows::is_shutting_down() {
        return;
    }
    let should_reload = if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED.0 {
        true
    } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE.0 {
        if !session.asleep {
            // Tolerate a one-off hang so an initial sync isn't interrupted, but a
            // second report inside the window means the renderer is truly wedged.
            let now = Instant::now();
            session
                .unresponsive_times
                .retain(|t| now.duration_since(*t) < CRASH_WINDOW);
            let repeated = !session.unresponsive_times.is_empty();
            session.unresponsive_times.push(now);
            if repeated {
                logging::log(&format!(
                    "renderer still unresponsive while visible ({}); reloading",
                    session.account_id
                ));
            } else {
                logging::log(&format!(
                    "renderer unresponsive while visible ({}); leaving sync uninterrupted",
                    session.account_id
                ));
            }
            repeated
        } else {
            true
        }
    } else {
        logging::log(&format!(
            "process failed ({}): {} (kind={kind})",
            session.account_id,
            process_failed_kind_name(kind)
        ));
        false
    };

    if !should_reload {
        return;
    }

    let now = Instant::now();
    session
        .crash_times
        .retain(|t| now.duration_since(*t) < CRASH_WINDOW);
    if session.crash_times.len() >= MAX_CRASH_RELOADS {
        logging::log(&format!(
            "crash circuit breaker tripped for {} ({} failures in {}s); skipping auto-reload",
            session.account_id,
            session.crash_times.len(),
            CRASH_WINDOW.as_secs()
        ));
        return;
    }
    session.crash_times.push(now);
    logging::log(&format!(
        "auto-reloading {} after renderer failure (kind={kind}, attempt={}/{})",
        session.account_id,
        session.crash_times.len(),
        MAX_CRASH_RELOADS
    ));
    let _ = env::reload_core(&session.webview);
}

pub fn rebuild_after_browser_exit(
    session: &mut Session,
    config: &Config,
    env_pool: &mut EnvPool,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
) {
    if windows::is_shutting_down() {
        return;
    }
    let now = Instant::now();
    session
        .crash_times
        .retain(|t| now.duration_since(*t) < CRASH_WINDOW);
    if session.crash_times.len() >= MAX_CRASH_RELOADS {
        logging::log(&format!(
            "browser rebuild circuit breaker tripped for {}",
            session.account_id
        ));
        return;
    }
    session.crash_times.push(now);

    logging::log(&format!(
        "rebuilding WebView2 after browser exit ({})",
        session.account_id
    ));
    env::close_controller(&session.webview);
    match attach_webview(
        &session.window,
        session.window.id(),
        &session.account_id,
        &session.proxy,
        config,
        session.dark,
        env_pool,
        proxy,
    ) {
        Ok((webview, env_key, profile_dir)) => {
            session.webview = webview;
            session.env_key = env_key;
            session.profile_dir = profile_dir;
            session.probe_pending = None;
            session.memory_low = false;
            if session.asleep {
                kill_sleep_timers(session);
                settle_asleep(session, config);
            }
        }
        Err(err) => {
            logging::log(&format!(
                "failed to rebuild WebView2 for {}: {err}",
                session.account_id
            ));
        }
    }
}

pub fn wake(session: &mut Session, app_state: &AppState) {
    session.generation = session.generation.wrapping_add(1);
    session.reply_generation = None;
    session.asleep = false;
    session.warm_for_media = false;
    session.user_shown = true;
    session.pending_call_action = None;
    // Restore the memory level before the page becomes visible again.
    reset_sleep_state(session);
    set_rendering(&session.webview, true);
    let _ = session.webview.evaluate_script(inject::focus_script(false));
    if session.needs_place {
        if let Some(saved) = app_state.accounts.get(&session.account_id) {
            let (x, y, w, h) =
                windows::clamp_window_rect(saved.x, saved.y, saved.width, saved.height);
            session.window.set_inner_size(PhysicalSize::new(w, h));
            session
                .window
                .set_outer_position(PhysicalPosition::new(x, y));
            if saved.maximized {
                session.window.set_maximized(true);
            }
        } else {
            place_centered(&session.window);
        }
        session.needs_place = false;
    }
    session.window.set_minimized(false);
    session.window.set_visible(true);
    layout(session);
    windows::foreground(&session.window);
    env::move_focus(&session.webview);
    logging::log(&format!("wake {}", session.account_id));
}

pub fn toggle(
    session: &mut Session,
    app_state: &AppState,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
) {
    if session.asleep
        || !session.window.is_visible()
        || session.window.is_minimized()
        || !windows::is_foreground(&session.window)
    {
        wake(session, app_state);
    } else {
        begin_sleep(session, proxy);
    }
}

pub fn reload(session: &mut Session, app_state: &AppState) {
    if session.asleep {
        wake(session, app_state);
    }
    if !env::reload_core(&session.webview) {
        let _ = session.webview.evaluate_script("location.reload()");
    }
}

pub fn shutdown(session: &Session) {
    kill_sleep_timers(session);
    windows::kill_timer(&session.window, TIMER_CRASH_RECOVER);
    windows::kill_timer(&session.window, TIMER_RESUME_NUDGE);
    windows::kill_timer(&session.window, TIMER_REPLY_TIMEOUT);
    env::close_controller(&session.webview);
}

/// Human-readable `COREWEBVIEW2_PROCESS_FAILED_KIND` (values are ABI-stable).
fn process_failed_kind_name(kind: i32) -> &'static str {
    match kind {
        0 => "browser process exited",
        1 => "renderer exited",
        2 => "renderer unresponsive",
        3 => "subframe renderer exited",
        4 => "utility process exited (network/audio service)",
        5 => "sandbox helper exited",
        6 => "GPU process exited",
        7 => "plugin process exited",
        8 => "plugin broker exited",
        _ => "unknown process exited",
    }
}

fn set_rendering(webview: &WebView, visible: bool) {
    let controller = webview.controller();
    if let Err(err) = unsafe { controller.SetIsVisible(visible) } {
        logging::log(&format!("SetIsVisible({visible}): {err}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_pulse_is_debounced_and_cooldown_limited() {
        let now = Instant::now();
        // First pulse waits only the debounce.
        assert_eq!(low_memory_delay_ms(None, now), LOW_MEMORY_DELAY_MS);
        assert!(pulse_allowed(None, now));

        // Right after a pulse, the next attempt waits out (almost) the whole cooldown.
        let just_pulsed = now;
        let soon = now + Duration::from_secs(10);
        assert!(!pulse_allowed(Some(just_pulsed), soon));
        let delay = low_memory_delay_ms(Some(just_pulsed), soon);
        assert_eq!(
            delay as u64,
            (MEMORY_PULSE_COOLDOWN - Duration::from_secs(10)).as_millis() as u64
        );

        // Near the end of the cooldown the debounce is the floor.
        let almost = now + MEMORY_PULSE_COOLDOWN - Duration::from_secs(1);
        assert_eq!(
            low_memory_delay_ms(Some(just_pulsed), almost),
            LOW_MEMORY_DELAY_MS
        );
        assert!(!pulse_allowed(Some(just_pulsed), almost));
        assert!(pulse_allowed(
            Some(just_pulsed),
            now + MEMORY_PULSE_COOLDOWN
        ));
    }

    // Chimes resolve before the pulse debounce; the probe wait stays bounded.
    const _: () = assert!(AUDIO_SUSTAINED_MS < LOW_MEMORY_DELAY_MS);
    const _: () = assert!(PROBE_TIMEOUT_MS <= 2_000);
    const _: () = assert!(MEMORY_RELAX_MS < LOW_MEMORY_DELAY_MS);

    #[test]
    fn process_failed_kinds_are_named() {
        assert_eq!(process_failed_kind_name(6), "GPU process exited");
        assert!(process_failed_kind_name(4).contains("audio"));
        assert!(process_failed_kind_name(2).contains("unresponsive"));
        assert_eq!(process_failed_kind_name(99), "unknown process exited");
    }

    #[test]
    fn browser_args_keep_wry_defaults_and_proxy() {
        let args = browser_args(&None, 0);
        assert!(args.contains("msWebOOUI"));
        assert!(args.contains("msSmartScreenProtection"));
        assert!(args.contains("IntensiveWakeUpThrottling"));
        assert!(args.contains("UseEcoQoSForBackgroundProcess"));
        assert!(args.contains("--disable-renderer-backgrounding"));
        assert!(args.contains("--disable-background-timer-throttling"));
        assert!(args.contains("--disk-cache-size=134217728"));
        // Feature list must stay a single --disable-features argument.
        assert_eq!(args.matches("--disable-features=").count(), 1);
        assert!(args.contains("--autoplay-policy=no-user-gesture-required"));
        assert!(args.contains("--process-per-site"));
        assert!(!args.contains("--expose-gc"));
        assert!(!args.contains("max-old-space-size"));
        assert!(!args.contains("proxy-server"));

        let capped = browser_args(&None, 1024);
        assert!(capped.contains("--js-flags=--max-old-space-size=1024"));

        let args = browser_args(
            &Some(ParsedProxy {
                scheme: "socks5".into(),
                host: "127.0.0.1".into(),
                port: "9050".into(),
            }),
            0,
        );
        assert!(args.contains("--proxy-server=socks5://127.0.0.1:9050"));
    }

    #[test]
    fn parses_page_notification_and_reply_ipc() {
        let id = unsafe { std::mem::transmute::<u64, WindowId>(42) };
        match parse_page_ipc(
            id,
            "notif:7|120363%40g.us|Not-so-a-ssure|Julian%20Class%3A%20Photo|data%3Aimage%2Fwebp%3Bbase64%2CAA",
        ) {
            Some(UserEvent::Notification {
                notif_id,
                tag,
                title,
                body,
                icon,
                ..
            }) => {
                assert_eq!(notif_id, 7);
                assert_eq!(tag, "120363@g.us");
                assert_eq!(title, "Not-so-a-ssure");
                assert_eq!(body, "Julian Class: Photo");
                assert_eq!(icon, "data:image/webp;base64,AA");
            }
            _ => panic!("expected Notification event"),
        }

        // Icon is posted separately, so `notif:` must parse with an empty or absent icon.
        match parse_page_ipc(id, "notif:8|t%401|Alice|Hi|") {
            Some(UserEvent::Notification {
                notif_id,
                title,
                icon,
                ..
            }) => {
                assert_eq!(notif_id, 8);
                assert_eq!(title, "Alice");
                assert!(icon.is_empty());
            }
            _ => panic!("expected Notification event with empty icon"),
        }
        assert!(matches!(
            parse_page_ipc(id, "notif:9|t|Bob|Hey"),
            Some(UserEvent::Notification { notif_id: 9, .. })
        ));

        match parse_page_ipc(id, "notif_icon:7|data%3Aimage%2Fwebp%3Bbase64%2CAA") {
            Some(UserEvent::NotificationIcon { notif_id, icon, .. }) => {
                assert_eq!(notif_id, 7);
                assert_eq!(icon, "data:image/webp;base64,AA");
            }
            _ => panic!("expected NotificationIcon event"),
        }
        assert!(parse_page_ipc(id, "notif_icon:7|").is_none());
        assert!(parse_page_ipc(id, "notif_icon:x|abc").is_none());

        assert!(matches!(
            parse_page_ipc(id, "call_action_done:12"),
            Some(UserEvent::CallActionDone { notif_id: 12, .. })
        ));
        assert!(parse_page_ipc(id, "call_action_done:x").is_none());

        match parse_page_ipc(id, "reply_result:7|0|Unsent%20draft%20in%20chat") {
            Some(UserEvent::ReplyResult {
                notif_id,
                ok,
                reason,
                ..
            }) => {
                assert_eq!(notif_id, 7);
                assert!(!ok);
                assert_eq!(reason, "Unsent draft in chat");
            }
            _ => panic!("expected ReplyResult event"),
        }
    }
}
