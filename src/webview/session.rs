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
pub const TIMER_PROBE_TIMEOUT: usize = titlebar::TIMER_ID_BASE + 9;
pub const TIMER_AUDIO_SUSTAINED: usize = titlebar::TIMER_ID_BASE + 10;

const CALL_REPROBE_MS: u32 = 15_000;
const CRASH_DEBOUNCE_MS: u32 = 500;
const RESUME_SETTLE_MS: u32 = 1_500;
const REPLY_SLEEP_MS: u32 = 650;
const REPLY_TIMEOUT_MS: u32 = 5_000;
/// Hidden sessions wait this long (then confirm idle) before `MemoryUsageLevel::Low`
/// is applied, so rapid hide/show cycles never churn V8/Blink caches. Once
/// applied it is HELD until wake / media-warm / quick reply, because a single
/// pulse lets the renderer grow right back while still hidden.
const LOW_MEMORY_DELAY_MS: u32 = 15_000;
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
    /// Gate before holding `MemoryUsageLevel::Low`.
    LowMemory,
}

/// Whether `MemoryUsageLevel::Low` is currently held on a hidden renderer.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct MemoryHold {
    low: bool,
}

impl MemoryHold {
    fn is_low(self) -> bool {
        self.low
    }

    /// Marks `Low` as held; true when the level must actually be set now.
    fn engage(&mut self) -> bool {
        !std::mem::replace(&mut self.low, true)
    }

    /// Marks `Low` as released; true when the level must be restored now.
    fn release(&mut self) -> bool {
        std::mem::replace(&mut self.low, false)
    }
}

/// Hidden, idle, and not mid quick-reply/call/audio: safe to hold `Low`.
fn low_memory_eligible(
    asleep: bool,
    warm_for_media: bool,
    reply_pending: bool,
    playing_audio: bool,
) -> bool {
    asleep && !warm_for_media && !reply_pending && !playing_audio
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
    /// `MemoryUsageLevel::Low` hold state while asleep.
    memory: MemoryHold,
    /// Low Windows memory priority on the sleeping renderer process.
    renderer_priority: env::RendererPriority,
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
        memory: MemoryHold::default(),
        renderer_priority: env::RendererPriority::default(),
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

/// Smallest V8 old-space cap accepted from `max_js_heap_mb` (MiB); smaller
/// non-zero values would starve WhatsApp Web and are ignored.
pub const MIN_JS_HEAP_MB: u32 = 256;

/// One `--disable-features=` list (Chromium honours only the last such switch).
/// Timer/EcoQoS entries keep a hidden renderer's WebSocket and WebRTC timers
/// unclamped. Spellcheck, WebRTC, Canvas2D, IndexedDB/ServiceWorker,
/// notifications and clipboard are intentionally NOT listed.
const DISABLED_FEATURES: &[&str] = &[
    // Timer clamping / Efficiency Mode: must stay off for sockets and calls.
    "IntensiveWakeUpThrottling",
    "UseEcoQoSForBackgroundProcess",
    // Process / GPU bloat for a 2D chat app.
    "SpareRendererForSitePerProcess",
    "SkiaGraphite",
    "UseSkiaGraphite",
    "WebGPU",
    // Telemetry, experiments, diagnostics.
    "MetricsReporting",
    "StructuredMetrics",
    "Ukm",
    "CrashReporting",
    "msEdgeFavoritesDiagnostic",
    "msEdgeSettingsDiagnostic",
    "msEdgeFeedback",
    "msEdgePerformanceDetector",
    "msEdgeNurturingFramework",
    "msEdgeAccountConsistency",
    // Edge / browser bloat.
    "DIPS",
    "AutofillAi",
    "AutofillServerCommunication",
    "AutofillEnableAccountWalletStorage",
    "OptimizationHints",
    "OptimizationGuideModelDownloading",
    "OptimizationTargetPrediction",
    "msEdgeShopping",
    "msEdgeSidebarV2",
    "msEdgeCopilot",
    "msEdgeDiscover",
    "msEdgeWorkspaces",
    "msEdgeReadAloud",
    "msEdgeSplitScreen",
    "msEdgeCollections",
    "msEdgeMiniMenu",
    "msWebOOUI",
    "msPdfOOUI",
    "msSmartScreenProtection",
    "msEnhancedTrackingPreventionEnabled",
    // Unused web APIs, ads, casting.
    "MediaRouter",
    "DialMediaRouteProvider",
    "CastMediaRouteProvider",
    "GlobalMediaControls",
    "LiveCaption",
    "Translate",
    "BackForwardCache",
    "HeavyAdIntervention",
    "PrivacySandboxAdsAPIs",
    "BrowsingTopics",
    "AttributionReportingCrossAppWeb",
    "Fledge",
    "InterestFeedContentSuggestions",
    "WebBluetooth",
    "WebUSB",
    "WebHID",
    "WebSerial",
    "WebNFC",
    "WebXR",
];

/// Plain switches. NOTE: `--disable-renderer-backgrounding` is deliberately
/// absent: it blocks Chromium's hidden-renderer Blink/V8/PartitionAlloc purgers.
/// Timers stay safe via `--disable-background-timer-throttling` plus the two
/// disabled features above.
const BROWSER_SWITCHES: &[&str] = &[
    "--disable-background-timer-throttling",
    "--autoplay-policy=no-user-gesture-required",
    "--process-per-site",
    // Telemetry / crash / experiments.
    "--disable-breakpad",
    "--disable-crash-reporter",
    "--disable-component-update",
    "--disable-domain-reliability",
    "--disable-metrics",
    "--disable-metrics-reporting",
    "--disable-sync",
    "--no-pings",
    "--disable-background-networking",
    "--disable-field-trial-config",
    "--disable-logging",
    "--log-level=3",
    "--disable-client-side-phishing-detection",
    // Unneeded browser subsystems.
    "--disable-default-apps",
    "--disable-extensions",
    "--disable-print-preview",
    "--disable-speech-api",
    "--disable-speech-synthesis-api",
    "--no-first-run",
    "--no-default-browser-check",
    // Memory. Raster threads are left at Chromium's default on purpose: they
    // also decode images, and a single one stalls the UI on attached photos.
    "--disk-cache-size=33554432",
    "--media-cache-size=33554432",
];

/// Renderers Chromium may keep: one per account plus a service/utility spare.
fn renderer_process_limit(account_count: usize) -> usize {
    account_count.saturating_add(1).max(2)
}

/// `--js-flags` value (quoted, space-separated V8 flags).
fn js_flags(max_js_heap_mb: u32) -> String {
    let mut flags = String::from("--memory-reducer");
    if max_js_heap_mb >= MIN_JS_HEAP_MB {
        flags.push_str(&format!(" --max-old-space-size={max_js_heap_mb}"));
    }
    flags
}

pub fn browser_args(
    proxy: &Option<ParsedProxy>,
    max_js_heap_mb: u32,
    account_count: usize,
) -> String {
    // TrySuspend is intentionally not used: it freezes scripts and the socket.
    // MemoryUsageTargetLevel::Low triggers Chromium's MemoryPressureListener
    // (V8::LowMemoryNotification across main + Workers, Blink cache purge, and
    // PartitionAlloc MEM_DECOMMIT) while keeping WebSockets alive; it is held
    // for the whole sleep. UseEcoQoSForBackgroundProcess and the
    // --disable-*-throttling flags keep a hidden renderer out of Windows 11
    // Efficiency Mode and keep WebRTC/signaling timers unclamped during calls.
    let mut args = format!("--disable-features={}", DISABLED_FEATURES.join(","));
    for switch in BROWSER_SWITCHES {
        args.push(' ');
        args.push_str(switch);
    }
    args.push_str(&format!(
        " --renderer-process-limit={}",
        renderer_process_limit(account_count)
    ));
    args.push_str(&format!(" --js-flags=\"{}\"", js_flags(max_js_heap_mb)));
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
    if session.memory.is_low() {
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
        TIMER_PROBE_TIMEOUT,
        TIMER_AUDIO_SUSTAINED,
    ] {
        windows::kill_timer(&session.window, timer);
    }
}

/// Restores `MemoryUsageLevel::Normal` and the default Windows memory priority.
fn restore_memory_normal(session: &mut Session) {
    session.memory.release();
    let _ = session
        .webview
        .set_memory_usage_level(MemoryUsageLevel::Normal);
    session.renderer_priority.restore();
}

/// Holds `MemoryUsageLevel::Low` (V8 GC + JIT eviction, Blink cache purge,
/// PartitionAlloc decommit) and a low Windows memory priority on the hidden
/// renderer until `restore_memory_normal`. WebSockets and timers keep running.
fn hold_low_memory(session: &mut Session) {
    if !session.memory.engage() {
        return;
    }
    let _ = session
        .webview
        .set_memory_usage_level(MemoryUsageLevel::Low);
    session
        .renderer_priority
        .lower(&session.webview, session.account_id.clone());
    logging::log(&format!("memory low held {}", session.account_id));
}

/// Drops all sleep/memory/probe/audio state and restores `Normal` memory.
fn reset_sleep_state(session: &mut Session) {
    kill_sleep_timers(session);
    session.probe_pending = None;
    restore_memory_normal(session);
}

fn schedule_low_memory(session: &Session) {
    if !session.memory.is_low() {
        windows::set_timer(&session.window, TIMER_LOW_MEMORY, LOW_MEMORY_DELAY_MS);
    }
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
    for timer in [TIMER_LOW_MEMORY, TIMER_AUDIO_SUSTAINED, TIMER_TRIM] {
        windows::kill_timer(&session.window, timer);
    }
    if session.memory.is_low() {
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
        ProbePurpose::LowMemory => hold_low_memory(session),
        ProbePurpose::Sleep | ProbePurpose::Media => settle_asleep(session, config),
    }
}

/// The hidden session is idle: keep rendering off, schedule trim and the
/// (debounced) held low-memory level.
fn settle_asleep(session: &mut Session, config: &Config) {
    session.warm_for_media = false;
    windows::kill_timer(&session.window, TIMER_CALL_REPROBE);
    set_rendering(&session.webview, false);
    arm_trim(session, config);
    schedule_low_memory(session);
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
        for timer in [TIMER_LOW_MEMORY, TIMER_TRIM, TIMER_CALL_REPROBE] {
            windows::kill_timer(&session.window, timer);
        }
        // Notification chimes last well under a second; leave the held Low
        // memory state intact so incoming messages don't break sleep memory
        // savings. Sustained audio (>= AUDIO_SUSTAINED_MS) promotes to
        // `keep_warm_for_media`, which restores Normal memory.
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
            if !session.memory.is_low()
                && low_memory_eligible(
                    session.asleep,
                    session.warm_for_media,
                    session.reply_generation.is_some(),
                    env::is_playing_audio(&session.webview),
                )
            {
                probe_call(session, proxy, ProbePurpose::LowMemory);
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
            session.memory = MemoryHold::default();
            session.renderer_priority.reset();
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
    fn memory_hold_engages_once_and_releases_once() {
        let mut hold = MemoryHold::default();
        assert!(!hold.is_low());
        // Releasing while never held is a no-op (wake without a prior hold).
        assert!(!hold.release());
        // First engage sets Low; repeats while held never re-trigger it.
        assert!(hold.engage());
        assert!(hold.is_low());
        assert!(!hold.engage());
        assert!(hold.is_low());
        // Wake / media-warm / quick-reply restores Normal exactly once.
        assert!(hold.release());
        assert!(!hold.is_low());
        assert!(!hold.release());
        // A later sleep holds Low again.
        assert!(hold.engage());
    }

    #[test]
    fn low_memory_needs_an_idle_hidden_session() {
        assert!(low_memory_eligible(true, false, false, false));
        // Awake, in a call/media, mid quick-reply, or playing audio: never.
        assert!(!low_memory_eligible(false, false, false, false));
        assert!(!low_memory_eligible(true, true, false, false));
        assert!(!low_memory_eligible(true, false, true, false));
        assert!(!low_memory_eligible(true, false, false, true));
    }

    // Chimes resolve before the low-memory debounce; the probe wait stays bounded,
    // and the debounce is short enough to matter but never instant.
    const _: () = assert!(AUDIO_SUSTAINED_MS < LOW_MEMORY_DELAY_MS);
    const _: () = assert!(PROBE_TIMEOUT_MS <= 2_000);
    const _: () = assert!(LOW_MEMORY_DELAY_MS >= 10_000 && LOW_MEMORY_DELAY_MS <= 30_000);
    #[test]
    fn process_failed_kinds_are_named() {
        assert_eq!(process_failed_kind_name(6), "GPU process exited");
        assert!(process_failed_kind_name(4).contains("audio"));
        assert!(process_failed_kind_name(2).contains("unresponsive"));
        assert_eq!(process_failed_kind_name(99), "unknown process exited");
    }

    #[test]
    fn browser_args_keep_timers_safe_and_strip_telemetry() {
        let args = browser_args(&None, 0, 1);
        // Feature list must stay a single --disable-features argument.
        assert_eq!(args.matches("--disable-features=").count(), 1);
        for feature in [
            "msWebOOUI",
            "msSmartScreenProtection",
            "IntensiveWakeUpThrottling",
            "UseEcoQoSForBackgroundProcess",
            "SpareRendererForSitePerProcess",
            "SkiaGraphite",
            "UseSkiaGraphite",
            "WebGPU",
            "MetricsReporting",
            "Ukm",
            "CrashReporting",
            "msEdgeFavoritesDiagnostic",
            "DIPS",
            "AutofillAi",
            "OptimizationGuideModelDownloading",
            "msEdgeCopilot",
            "CastMediaRouteProvider",
            "LiveCaption",
            "WebBluetooth",
            "WebXR",
        ] {
            assert!(args.contains(feature), "missing {feature}");
        }
        // Timers and sockets must stay unthrottled, but renderer backgrounding
        // (Chromium's hidden-renderer memory purgers) must be allowed.
        assert!(args.contains("--disable-background-timer-throttling"));
        assert!(!args.contains("--disable-renderer-backgrounding"));
        for switch in [
            "--disk-cache-size=33554432",
            "--media-cache-size=33554432",
            "--renderer-process-limit=2",
            "--disable-breakpad",
            "--disable-crash-reporter",
            "--disable-field-trial-config",
            "--disable-logging",
            "--log-level=3",
            "--disable-client-side-phishing-detection",
            "--disable-default-apps",
            "--disable-extensions",
            "--disable-print-preview",
            "--disable-speech-api",
            "--disable-speech-synthesis-api",
            "--no-first-run",
            "--no-default-browser-check",
            "--autoplay-policy=no-user-gesture-required",
            "--process-per-site",
        ] {
            assert!(args.split(' ').any(|a| a == switch), "missing {switch}");
        }
        // Features the app needs must never be disabled.
        let features = args
            .split(' ')
            .find_map(|a| a.strip_prefix("--disable-features="))
            .unwrap();
        for needed in [
            "Spellcheck",
            "WebRTC",
            "Notifications",
            "IndexedDB",
            "Canvas",
        ] {
            assert!(!features.contains(needed), "{needed} must stay enabled");
        }
        assert!(!args.contains("--expose-gc"));
        assert!(!args.contains("proxy-server"));
        // No cap below the minimum; the memory reducer is always on.
        assert!(args.contains("--js-flags=\"--memory-reducer\""));
        assert!(!args.contains("max-old-space-size"));
    }

    #[test]
    fn js_heap_cap_and_process_limit_scale() {
        assert!(browser_args(&None, 255, 1).contains("--js-flags=\"--memory-reducer\""));
        assert!(browser_args(&None, 256, 1)
            .contains("--js-flags=\"--memory-reducer --max-old-space-size=256\""));
        assert!(browser_args(&None, 1024, 1)
            .contains("--js-flags=\"--memory-reducer --max-old-space-size=1024\""));
        assert_eq!(renderer_process_limit(0), 2);
        assert_eq!(renderer_process_limit(1), 2);
        assert_eq!(renderer_process_limit(3), 4);
        assert!(browser_args(&None, 0, 3).contains("--renderer-process-limit=4"));
    }

    #[test]
    fn browser_args_add_proxy() {
        let args = browser_args(
            &Some(ParsedProxy {
                scheme: "socks5".into(),
                host: "127.0.0.1".into(),
                port: "9050".into(),
            }),
            0,
            1,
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
