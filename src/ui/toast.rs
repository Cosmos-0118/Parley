//! Custom interactive side notification pop-up.
//!
//! Renders incoming WhatsApp Web notifications in a compact, non-focus-stealing
//! Win32 `WS_POPUP` window anchored to the bottom-right work area. Hosts a
//! single lazily-created incognito WebView2 controller sharing Parley's existing
//! `ICoreWebView2Environment`, so it adds zero extra browser/GPU processes and
//! stays completely hidden and low-memory when idle.

use std::cell::{Cell, RefCell};
use std::num::NonZeroIsize;
use std::ptr::null_mut;
use std::sync::Once;
use std::time::{Duration, Instant};

use tao::event_loop::EventLoopProxy;
use tao::window::WindowId;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Controller2, ICoreWebView2Controller3, ICoreWebView2Environment,
    ICoreWebView2Settings3, ICoreWebView2Settings4, ICoreWebView2Settings5, ICoreWebView2Settings6,
    COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS, COREWEBVIEW2_COLOR,
    COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC,
};
use webview2_com::ProcessFailedEventHandler;
use windows::core::Interface;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows_sys::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, HDC};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowLongPtrW, IsChild,
    KillTimer, RegisterClassExW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    SystemParametersInfoW, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HWND_TOPMOST, SPI_GETWORKAREA,
    SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, WA_INACTIVE, WM_ACTIVATE, WM_DPICHANGED,
    WM_ERASEBKGND, WM_MOVE, WM_NCDESTROY, WM_SETFOCUS, WM_SIZE, WM_TIMER, WNDCLASSEXW,
    WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle};
use wry::{
    MemoryUsageLevel, Rect, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows,
};

use crate::app::event::UserEvent;
use crate::logging;
use crate::platform::windows as win;
use crate::ui::inject::{decode_uri_component, js_string};
use crate::webview::env;

pub const TIMER_AUTO_DISMISS: usize = 0x6001;
pub const TIMER_SENT_CLOSE: usize = 0x6002;
pub const TIMER_DEACTIVATE_CLOSE: usize = 0x6003;
/// Safety net: reveal the popup if the renderer never reports its height.
pub const TIMER_REVEAL_FALLBACK: usize = 0x6004;
/// Safety net: recover when a freshly created toast renderer never says ready.
pub const TIMER_READY_TIMEOUT: usize = 0x6005;
/// Frees the toast WebView2 renderer once the popup has stayed hidden and idle.
pub const TIMER_IDLE_TEARDOWN: usize = 0x6006;

const POPUP_WIDTH_LOGICAL: i32 = 364;
const POPUP_MIN_HEIGHT_LOGICAL: i32 = 96;
const POPUP_MAX_HEIGHT_LOGICAL: i32 = 420;
const WORKAREA_MARGIN_LOGICAL: i32 = 16;
const AUTO_DISMISS_MS: u32 = 7_500;
/// Incoming calls ring for ~30s, so keep the Accept/Decline popup up that long.
const CALL_AUTO_DISMISS_MS: u32 = 30_000;
const SENT_CLOSE_MS: u32 = 1_050;
const DEACTIVATE_CLOSE_MS: u32 = 350;
const REVEAL_FALLBACK_MS: u32 = 120;
const READY_TIMEOUT_MS: u32 = 3_000;
/// A hidden toast host (and its ~50-90 MB renderer) is torn down after this
/// long without a new notification; the next one recreates it lazily.
const IDLE_TEARDOWN_MS: u32 = 45_000;
/// Circuit breaker: at most this many host rebuilds within `RECOVERY_WINDOW`.
const MAX_HOST_RECOVERIES: usize = 3;
const RECOVERY_WINDOW: Duration = Duration::from_secs(60);
const MAX_VISIBLE_ITEMS: usize = 3;

const DARK_BG_RGB: u32 = rgb(0x18, 0x22, 0x29);
const LIGHT_BG_RGB: u32 = rgb(0xFF, 0xFF, 0xFF);
const DARK_BORDER_RGB: u32 = rgb(0x2A, 0x39, 0x42);
const LIGHT_BORDER_RGB: u32 = rgb(0xD1, 0xD7, 0xDB);

const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyStatus {
    Idle,
    Sending,
    Sent,
    Error(String),
}

#[derive(Debug, Clone)]
pub struct ToastItem {
    pub uid: u64,
    pub window_id: WindowId,
    pub account_id: String,
    pub account_label: String,
    pub show_account: bool,
    pub notif_id: u64,
    pub tag: String,
    pub title: String,
    pub body: String,
    pub icon: String,
    pub count: u32,
    pub status: ReplyStatus,
    /// Incoming (ringing) call: shows Accept/Decline instead of quick reply.
    pub is_call: bool,
}

/// Detects WhatsApp's ringing-call notification (e.g. "Incoming voice call").
/// Missed/ended-call notifications are excluded so they get no call buttons.
fn is_call_notification(tag: &str, body: &str) -> bool {
    let body = body.to_lowercase();
    if body.contains("missed") || body.contains("ended") {
        return false;
    }
    (body.contains("incoming") && body.contains("call"))
        || body.contains("is calling")
        || body.contains("ringing")
        || tag.to_lowercase().starts_with("call")
}

impl ToastItem {
    fn coalesce_key(&self) -> &str {
        if !self.tag.is_empty() {
            &self.tag
        } else {
            &self.title
        }
    }
}

/// Pure notification queue state: handles coalescing, stacking up to 3 items,
/// preserving an active quick-reply draft, and reply status transitions.
#[derive(Default)]
pub struct ToastStore {
    next_uid: u64,
    items: Vec<ToastItem>,
}

impl ToastStore {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn items(&self) -> &[ToastItem] {
        &self.items
    }

    pub fn get(&self, uid: u64) -> Option<&ToastItem> {
        self.items.iter().find(|item| item.uid == uid)
    }

    pub fn active_is_call(&self) -> bool {
        self.items.first().is_some_and(|item| item.is_call)
    }

    pub fn auto_dismiss_ms(&self) -> u32 {
        if self.active_is_call() {
            CALL_AUTO_DISMISS_MS
        } else {
            AUTO_DISMISS_MS
        }
    }

    /// Drops a ringing-call item once the page closes its notification (call ended).
    pub fn dismiss_call(&mut self, window_id: WindowId, notif_id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|item| {
            !(item.is_call && item.window_id == window_id && item.notif_id == notif_id)
        });
        self.items.len() != before
    }

    pub fn active_is_sending(&self) -> bool {
        self.items
            .first()
            .is_some_and(|item| matches!(item.status, ReplyStatus::Sending))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push(
        &mut self,
        window_id: WindowId,
        account_id: String,
        account_label: String,
        show_account: bool,
        notif_id: u64,
        tag: String,
        title: String,
        body: String,
        icon: String,
        preserve_active: bool,
    ) -> u64 {
        let is_call = is_call_notification(&tag, &body);
        let key = if !tag.is_empty() {
            tag.as_str()
        } else {
            title.as_str()
        };

        if let Some(pos) = self.items.iter().position(|item| {
            item.account_id == account_id && !key.is_empty() && item.coalesce_key() == key
        }) {
            let mut existing = self.items.remove(pos);
            existing.window_id = window_id;
            existing.notif_id = notif_id;
            if !title.is_empty() {
                existing.title = title;
            }
            existing.body = body;
            existing.is_call = is_call;
            if !icon.is_empty() {
                existing.icon = icon;
            }
            existing.count = existing.count.saturating_add(1);
            if !matches!(existing.status, ReplyStatus::Sending) {
                existing.status = ReplyStatus::Idle;
            }
            let uid = existing.uid;
            let insert_at = if preserve_active && !is_call && pos != 0 && !self.items.is_empty() {
                1
            } else {
                0
            };
            self.items.insert(insert_at, existing);
            return uid;
        }

        self.next_uid = self.next_uid.wrapping_add(1).max(1);
        let uid = self.next_uid;
        let item = ToastItem {
            uid,
            window_id,
            account_id,
            account_label,
            show_account,
            notif_id,
            tag,
            title,
            body,
            icon,
            count: 1,
            status: ReplyStatus::Idle,
            is_call,
        };

        let insert_at = if preserve_active && !is_call && !self.items.is_empty() {
            1
        } else {
            0
        };
        self.items.insert(insert_at, item);
        self.items.truncate(MAX_VISIBLE_ITEMS);
        uid
    }

    pub fn focus_item(&mut self, uid: u64) -> bool {
        let Some(pos) = self.items.iter().position(|item| item.uid == uid) else {
            return false;
        };
        if pos == 0 {
            return false;
        }
        let item = self.items.remove(pos);
        self.items.insert(0, item);
        true
    }

    pub fn dismiss(&mut self, uid: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|item| item.uid != uid);
        self.items.len() != before
    }

    pub fn dismiss_all(&mut self) {
        self.items.clear();
    }

    /// Fills in an avatar that resolved after the notification was shown.
    /// Leaves count, status and ordering untouched; ignores unknown or
    /// already-dismissed items and empty icons.
    pub fn update_icon(&mut self, window_id: WindowId, notif_id: u64, icon: String) -> Option<u64> {
        if icon.is_empty() {
            return None;
        }
        let item = self
            .items
            .iter_mut()
            .find(|item| item.window_id == window_id && item.notif_id == notif_id)?;
        item.icon = icon;
        Some(item.uid)
    }

    pub fn mark_sending(&mut self, uid: u64) -> Option<ToastItem> {
        let item = self.items.iter_mut().find(|item| item.uid == uid)?;
        item.status = ReplyStatus::Sending;
        Some(item.clone())
    }

    pub fn mark_reply_result(
        &mut self,
        window_id: WindowId,
        notif_id: u64,
        ok: bool,
        reason: String,
    ) -> Option<u64> {
        let item = self
            .items
            .iter_mut()
            .find(|item| item.window_id == window_id && item.notif_id == notif_id)?;
        item.status = if ok {
            ReplyStatus::Sent
        } else {
            ReplyStatus::Error(if reason.trim().is_empty() {
                "Could not send reply".into()
            } else {
                reason
            })
        };
        Some(item.uid)
    }

    pub fn remove_sent_items(&mut self) -> bool {
        let before = self.items.len();
        self.items
            .retain(|item| !matches!(item.status, ReplyStatus::Sent));
        self.items.len() != before
    }
}

struct WindowState {
    host_id: u64,
    dark: Cell<bool>,
    engaged: Cell<bool>,
    proxy: EventLoopProxy<UserEvent>,
    controller:
        RefCell<Option<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller>>,
}

struct RawHwnd(HWND);

impl HasWindowHandle for RawHwnd {
    fn window_handle(&self) -> Result<wry::raw_window_handle::WindowHandle<'_>, HandleError> {
        let nz = NonZeroIsize::new(self.0 as isize).ok_or(HandleError::Unavailable)?;
        let handle = Win32WindowHandle::new(nz);
        Ok(unsafe {
            wry::raw_window_handle::WindowHandle::borrow_raw(RawWindowHandle::Win32(handle))
        })
    }
}

struct ToastHost {
    id: u64,
    hwnd: HWND,
    webview: WebView,
    env_key: String,
    ready: bool,
    visible: bool,
    logical_height: i32,
}

/// What is needed to rebuild the toast host after its renderer dies.
#[derive(Clone)]
struct HostContext {
    environment: ICoreWebView2Environment,
    env_key: String,
    proxy: EventLoopProxy<UserEvent>,
}

/// Whether the idle-teardown timer should destroy the toast host: it exists,
/// is hidden, has nothing queued, and the user is neither hovering nor typing.
fn idle_teardown_due(
    has_host: bool,
    visible: bool,
    queue_empty: bool,
    hovering: bool,
    typing: bool,
) -> bool {
    has_host && !visible && queue_empty && !hovering && !typing
}

/// Manages Parley's side notification pop-up lifecycle, timing, and theme sync.
pub struct ToastManager {
    store: ToastStore,
    host: Option<ToastHost>,
    next_host_id: u64,
    context: Option<HostContext>,
    recoveries: Vec<Instant>,
    dark: bool,
    hovering: bool,
    typing: bool,
}

impl ToastManager {
    pub fn new(initial_dark: bool) -> Self {
        Self {
            store: ToastStore::default(),
            host: None,
            next_host_id: 0,
            context: None,
            recoveries: Vec::new(),
            dark: initial_dark,
            hovering: false,
            typing: false,
        }
    }

    pub fn set_theme(&mut self, dark: bool) {
        if self.dark == dark {
            return;
        }
        self.dark = dark;
        let ready = match &self.host {
            Some(host) => {
                apply_host_theme(host, dark);
                host.ready
            }
            None => false,
        };
        if ready && !self.store.is_empty() {
            self.push_state_to_ui();
        }
    }

    fn host_visible(&self) -> bool {
        self.host.as_ref().is_some_and(|h| h.visible)
    }

    fn is_current_host(&self, host_id: u64) -> bool {
        self.host.as_ref().is_some_and(|h| h.id == host_id)
    }

    fn alloc_host_id(&mut self) -> u64 {
        self.next_host_id = self.next_host_id.wrapping_add(1).max(1);
        self.next_host_id
    }

    #[allow(clippy::too_many_arguments)]
    pub fn notify(
        &mut self,
        environment: &ICoreWebView2Environment,
        env_key: &str,
        proxy: EventLoopProxy<UserEvent>,
        window_id: WindowId,
        account_id: String,
        account_label: String,
        show_account: bool,
        notif_id: u64,
        tag: String,
        title: String,
        body: String,
        icon: String,
    ) {
        // A deactivation close left over from an earlier interaction must not
        // kill a freshly arrived notification, and a pending idle teardown must
        // not pull the host out from under it.
        self.cancel_timer(TIMER_DEACTIVATE_CLOSE);
        self.cancel_timer(TIMER_IDLE_TEARDOWN);
        if !self.host_visible() {
            // Nothing is on screen, so any hover/typing state is stale.
            self.hovering = false;
            self.typing = false;
        }
        let preserve_active = self.typing || self.store.active_is_sending();
        self.store.push(
            window_id,
            account_id,
            account_label,
            show_account,
            notif_id,
            tag,
            title,
            body,
            icon,
            preserve_active,
        );

        self.context = Some(HostContext {
            environment: environment.clone(),
            env_key: env_key.to_string(),
            proxy: proxy.clone(),
        });

        if self.host.is_none() {
            let host_id = self.alloc_host_id();
            match create_host(host_id, environment, env_key, self.dark, proxy) {
                Ok(host) => {
                    self.host = Some(host);
                    self.set_timer(TIMER_READY_TIMEOUT, READY_TIMEOUT_MS);
                }
                Err(err) => {
                    logging::log(&format!("toast host creation failed: {err}"));
                    self.store.dismiss_all();
                    return;
                }
            }
        }

        self.deliver();
    }

    pub fn on_ready(&mut self, host_id: u64) {
        if !self.is_current_host(host_id) {
            return;
        }
        self.cancel_timer(TIMER_READY_TIMEOUT);
        if let Some(host) = &mut self.host {
            host.ready = true;
        }
        if !self.store.is_empty() {
            self.deliver();
        }
    }

    /// Pushes the queue to a ready renderer and makes sure it ends up on screen:
    /// normally via the renderer's `toast:resize`, otherwise via a short fallback timer.
    fn deliver(&mut self) {
        if !self.host.as_ref().is_some_and(|h| h.ready) {
            return;
        }
        self.cancel_timer(TIMER_IDLE_TEARDOWN);
        if let Some(host) = &self.host {
            let _ = host
                .webview
                .set_memory_usage_level(MemoryUsageLevel::Normal);
            unsafe {
                let _ = host.webview.controller().SetIsVisible(true);
            }
        }
        if !self.push_state_to_ui() {
            return;
        }
        if self.host_visible() {
            self.reveal_no_activate();
        } else {
            self.set_timer(TIMER_REVEAL_FALLBACK, REVEAL_FALLBACK_MS);
        }
        self.arm_auto_dismiss();
    }

    /// Updates an avatar that resolved after the toast appeared, in place:
    /// no dismiss timers re-armed, no reveal, no focus change.
    pub fn update_icon(&mut self, window_id: WindowId, notif_id: u64, icon: String) {
        let Some(uid) = self.store.update_icon(window_id, notif_id, icon.clone()) else {
            return;
        };
        let Some(host) = &self.host else {
            return;
        };
        if !host.ready {
            return;
        }
        let script = format!(
            "window.__parleyToastIcon && window.__parleyToastIcon({uid},{});",
            js_string(&icon)
        );
        if let Err(err) = host.webview.evaluate_script(&script) {
            logging::log(&format!("toast icon update failed: {err}"));
        }
    }

    pub fn on_process_failed(&mut self, host_id: u64) {
        if !self.is_current_host(host_id) {
            return;
        }
        logging::log("toast renderer process failed");
        self.recover_host();
    }

    /// Destroys the (possibly dead) host while keeping queued notifications, then
    /// rebuilds it once. A circuit breaker bounds rebuilds so a persistently
    /// failing renderer can never spin; beyond it the queue is dropped and the
    /// next notification starts clean.
    fn recover_host(&mut self) {
        let had_items = !self.store.is_empty();
        self.teardown_host();
        if !had_items {
            return;
        }
        let now = Instant::now();
        self.recoveries
            .retain(|t| now.duration_since(*t) < RECOVERY_WINDOW);
        if self.recoveries.len() >= MAX_HOST_RECOVERIES {
            logging::log("toast recovery limit reached; dropping queued notifications");
            self.store.dismiss_all();
            return;
        }
        self.recoveries.push(now);
        let Some(ctx) = self.context.clone() else {
            self.store.dismiss_all();
            return;
        };
        let host_id = self.alloc_host_id();
        match create_host(
            host_id,
            &ctx.environment,
            &ctx.env_key,
            self.dark,
            ctx.proxy,
        ) {
            Ok(host) => {
                self.host = Some(host);
                self.set_timer(TIMER_READY_TIMEOUT, READY_TIMEOUT_MS);
                logging::log("toast renderer recreated");
            }
            Err(err) => {
                logging::log(&format!("toast host recreation failed: {err}"));
                self.store.dismiss_all();
            }
        }
    }

    pub fn on_resize(&mut self, host_id: u64, logical_height: u32) {
        if !self.is_current_host(host_id) {
            return;
        }
        let clamped =
            (logical_height as i32).clamp(POPUP_MIN_HEIGHT_LOGICAL, POPUP_MAX_HEIGHT_LOGICAL);
        if let Some(host) = &mut self.host {
            host.logical_height = clamped;
        }
        if !self.store.is_empty() {
            self.reveal_no_activate();
        }
    }

    pub fn on_hover(&mut self, hovering: bool) {
        self.hovering = hovering;
        if hovering {
            self.cancel_timer(TIMER_AUTO_DISMISS);
            self.cancel_timer(TIMER_DEACTIVATE_CLOSE);
            self.cancel_timer(TIMER_IDLE_TEARDOWN);
        } else {
            self.arm_auto_dismiss();
        }
    }

    pub fn on_typing(&mut self, typing: bool) {
        self.typing = typing;
        if typing {
            self.cancel_timer(TIMER_AUTO_DISMISS);
            self.cancel_timer(TIMER_DEACTIVATE_CLOSE);
            self.cancel_timer(TIMER_IDLE_TEARDOWN);
        } else {
            self.arm_auto_dismiss();
        }
    }

    pub fn on_deactivated(&mut self, host_id: u64) {
        if !self.is_current_host(host_id) || !self.host_visible() {
            return;
        }
        if self.store.is_empty()
            || self.typing
            || self.store.active_is_sending()
            || self.store.active_is_call()
        {
            return;
        }
        // User clicked outside the popup after engaging with it: dismiss promptly.
        self.set_timer(TIMER_DEACTIVATE_CLOSE, DEACTIVATE_CLOSE_MS);
    }

    pub fn on_focus_item(&mut self, uid: u64) {
        if self.store.focus_item(uid) {
            self.typing = false;
            self.push_state_to_ui();
            self.arm_auto_dismiss();
        }
    }

    pub fn peek_for_open(&self, uid: u64) -> Option<ToastItem> {
        self.store.get(uid).cloned()
    }

    pub fn finish_open(&mut self, uid: u64) {
        self.store.dismiss(uid);
        self.hide();
    }

    pub fn begin_reply(&mut self, uid: u64) -> Option<ToastItem> {
        let item = self.store.mark_sending(uid)?;
        self.cancel_timer(TIMER_AUTO_DISMISS);
        self.cancel_timer(TIMER_DEACTIVATE_CLOSE);
        self.push_state_to_ui();
        Some(item)
    }

    pub fn finish_reply(&mut self, window_id: WindowId, notif_id: u64, ok: bool, reason: String) {
        if self
            .store
            .mark_reply_result(window_id, notif_id, ok, reason)
            .is_none()
        {
            return;
        }
        if ok {
            self.typing = false;
            self.push_state_to_ui();
            self.set_timer(TIMER_SENT_CLOSE, SENT_CLOSE_MS);
        } else {
            self.push_state_to_ui();
            self.cancel_timer(TIMER_AUTO_DISMISS);
        }
    }

    pub fn dismiss(&mut self, uid: u64) {
        if self.store.dismiss(uid) {
            if self.store.is_empty() {
                self.hide();
            } else {
                self.push_state_to_ui();
                self.arm_auto_dismiss();
            }
        }
    }

    pub fn dismiss_all(&mut self) {
        self.store.dismiss_all();
        self.hide();
    }

    pub fn call_closed(&mut self, window_id: WindowId, notif_id: u64) {
        if self.store.dismiss_call(window_id, notif_id) {
            if self.store.is_empty() {
                self.hide();
            } else {
                self.push_state_to_ui();
                self.arm_auto_dismiss();
            }
        }
    }

    pub fn on_timer(&mut self, host_id: u64, timer_id: usize) {
        if !self.is_current_host(host_id) {
            return;
        }
        match timer_id {
            TIMER_AUTO_DISMISS | TIMER_DEACTIVATE_CLOSE
                if !self.hovering && !self.typing && !self.store.active_is_sending() =>
            {
                self.store.dismiss_all();
                self.hide();
            }
            TIMER_REVEAL_FALLBACK => {
                if !self.store.is_empty()
                    && self.host.as_ref().is_some_and(|h| h.ready && !h.visible)
                {
                    logging::log("toast reveal fallback triggered");
                    self.reveal_no_activate();
                }
            }
            TIMER_READY_TIMEOUT => {
                if self.host.as_ref().is_some_and(|h| !h.ready) {
                    logging::log("toast renderer never became ready");
                    self.recover_host();
                }
            }
            TIMER_IDLE_TEARDOWN => {
                if idle_teardown_due(
                    self.host.is_some(),
                    self.host_visible(),
                    self.store.is_empty(),
                    self.hovering,
                    self.typing,
                ) {
                    self.teardown_host();
                    logging::log("toast host torn down after idle");
                }
            }
            TIMER_SENT_CLOSE => {
                self.store.remove_sent_items();
                if self.store.is_empty() {
                    self.hide();
                } else {
                    self.push_state_to_ui();
                    self.arm_auto_dismiss();
                }
            }
            _ => {}
        }
    }

    pub fn on_browser_exited(&mut self, env_key: &str) {
        if self.host.as_ref().is_some_and(|h| h.env_key == env_key) {
            self.shutdown();
        }
    }

    pub fn shutdown(&mut self) {
        self.store.dismiss_all();
        self.context = None;
        self.teardown_host();
    }

    /// Destroys the host window and its WebView without touching the queue.
    fn teardown_host(&mut self) {
        self.hovering = false;
        self.typing = false;
        if let Some(host) = self.host.take() {
            unsafe {
                KillTimer(host.hwnd, TIMER_AUTO_DISMISS);
                KillTimer(host.hwnd, TIMER_SENT_CLOSE);
                KillTimer(host.hwnd, TIMER_DEACTIVATE_CLOSE);
                KillTimer(host.hwnd, TIMER_REVEAL_FALLBACK);
                KillTimer(host.hwnd, TIMER_READY_TIMEOUT);
                KillTimer(host.hwnd, TIMER_IDLE_TEARDOWN);
                if let Some(state) = window_state(host.hwnd) {
                    state.controller.borrow_mut().take();
                }
            }
            env::close_controller(&host.webview);
            drop(host.webview);
            unsafe {
                DestroyWindow(host.hwnd);
            }
        }
    }

    fn hide(&mut self) {
        self.hovering = false;
        self.typing = false;
        self.cancel_timer(TIMER_AUTO_DISMISS);
        self.cancel_timer(TIMER_SENT_CLOSE);
        self.cancel_timer(TIMER_DEACTIVATE_CLOSE);
        self.cancel_timer(TIMER_REVEAL_FALLBACK);
        let mut broken = false;
        if let Some(host) = &mut self.host {
            host.visible = false;
            if let Err(err) = host
                .webview
                .evaluate_script("window.__parleyToastReset && window.__parleyToastReset();")
            {
                logging::log(&format!("toast reset failed: {err}"));
                broken = true;
            }
            unsafe {
                if let Some(state) = window_state(host.hwnd) {
                    state.engaged.set(false);
                }
                ShowWindow(host.hwnd, SW_HIDE);
                let _ = host.webview.controller().SetIsVisible(false);
            }
            let _ = host.webview.set_memory_usage_level(MemoryUsageLevel::Low);
        }
        if broken {
            // The renderer is unreachable; the next notification recreates it.
            self.teardown_host();
        } else {
            self.set_timer(TIMER_IDLE_TEARDOWN, IDLE_TEARDOWN_MS);
        }
    }

    fn reveal_no_activate(&mut self) {
        self.cancel_timer(TIMER_REVEAL_FALLBACK);
        self.cancel_timer(TIMER_IDLE_TEARDOWN);
        let Some(host) = &mut self.host else {
            return;
        };
        let _ = host
            .webview
            .set_memory_usage_level(MemoryUsageLevel::Normal);
        unsafe {
            let _ = host.webview.controller().SetIsVisible(true);
            let dpi = GetDpiForWindow(host.hwnd).max(96);
            let (x, y, w, h) = popup_rect(dpi, host.logical_height);
            SetWindowPos(
                host.hwnd,
                HWND_TOPMOST,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = host.webview.set_bounds(Rect {
                position: PhysicalPosition::new(0, 0).into(),
                size: PhysicalSize::new(w.max(1) as u32, h.max(1) as u32).into(),
            });
            env::notify_parent_moved(&host.webview);
        }
        host.visible = true;
    }

    fn arm_auto_dismiss(&self) {
        if self.store.is_empty() || self.hovering || self.typing || self.store.active_is_sending() {
            self.cancel_timer(TIMER_AUTO_DISMISS);
            return;
        }
        self.set_timer(TIMER_AUTO_DISMISS, self.store.auto_dismiss_ms());
    }

    fn set_timer(&self, timer_id: usize, ms: u32) {
        if let Some(host) = &self.host {
            unsafe {
                SetTimer(host.hwnd, timer_id, ms.max(50), None);
            }
        }
    }

    fn cancel_timer(&self, timer_id: usize) {
        if let Some(host) = &self.host {
            unsafe {
                KillTimer(host.hwnd, timer_id);
            }
        }
    }

    /// Returns false when the renderer was unreachable and had to be recovered.
    fn push_state_to_ui(&mut self) -> bool {
        let Some(host) = &self.host else {
            return true;
        };
        if !host.ready {
            return true;
        }
        let payload = serialize_state(
            self.store.items(),
            self.dark,
            self.store.auto_dismiss_ms(),
            !self.hovering && !self.typing && !self.store.active_is_sending(),
        );
        let script =
            format!("window.__parleyToastRender && window.__parleyToastRender({payload});");
        match host.webview.evaluate_script(&script) {
            Ok(()) => true,
            Err(err) => {
                logging::log(&format!("toast render failed: {err}"));
                self.recover_host();
                false
            }
        }
    }
}

fn serialize_state(items: &[ToastItem], dark: bool, timeout_ms: u32, countdown: bool) -> String {
    let mut out = String::with_capacity(512);
    out.push_str("{\"dark\":");
    out.push_str(if dark { "true" } else { "false" });
    out.push_str(",\"timeoutMs\":");
    out.push_str(&timeout_ms.to_string());
    out.push_str(",\"countdown\":");
    out.push_str(if countdown { "true" } else { "false" });
    out.push_str(",\"items\":[");
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let (status, error) = match &item.status {
            ReplyStatus::Idle => ("idle", ""),
            ReplyStatus::Sending => ("sending", ""),
            ReplyStatus::Sent => ("sent", ""),
            ReplyStatus::Error(msg) => ("error", msg.as_str()),
        };
        out.push_str("{\"uid\":");
        out.push_str(&item.uid.to_string());
        out.push_str(",\"title\":");
        out.push_str(&js_string(&item.title));
        out.push_str(",\"body\":");
        out.push_str(&js_string(&item.body));
        out.push_str(",\"icon\":");
        out.push_str(&js_string(&item.icon));
        out.push_str(",\"account\":");
        out.push_str(&js_string(if item.show_account {
            &item.account_label
        } else {
            ""
        }));
        out.push_str(",\"count\":");
        out.push_str(&item.count.to_string());
        out.push_str(",\"call\":");
        out.push_str(if item.is_call { "true" } else { "false" });
        out.push_str(",\"status\":");
        out.push_str(&js_string(status));
        out.push_str(",\"error\":");
        out.push_str(&js_string(error));
        out.push('}');
    }
    out.push_str("]}");
    out
}

pub fn parse_toast_ipc(body: &str) -> Option<UserEvent> {
    if body == "toast:ready" {
        return Some(UserEvent::ToastReady(0));
    }
    if body == "toast:dismiss_all" {
        return Some(UserEvent::ToastDismissAll);
    }
    if let Some(rest) = body.strip_prefix("toast:resize|") {
        return rest
            .parse::<u32>()
            .ok()
            .map(|height| UserEvent::ToastResize { host_id: 0, height });
    }
    if let Some(rest) = body.strip_prefix("toast:open|") {
        return rest.parse::<u64>().ok().map(UserEvent::ToastOpen);
    }
    if let Some(rest) = body.strip_prefix("toast:call|") {
        let (uid, action) = rest.split_once('|')?;
        let accept = match action {
            "accept" => true,
            "decline" => false,
            _ => return None,
        };
        return Some(UserEvent::ToastCall {
            uid: uid.parse::<u64>().ok()?,
            accept,
        });
    }
    if let Some(rest) = body.strip_prefix("toast:focus|") {
        return rest.parse::<u64>().ok().map(UserEvent::ToastFocusItem);
    }
    if let Some(rest) = body.strip_prefix("toast:dismiss|") {
        return rest.parse::<u64>().ok().map(UserEvent::ToastDismiss);
    }
    if let Some(rest) = body.strip_prefix("toast:hover|") {
        return Some(UserEvent::ToastHover(rest == "1"));
    }
    if let Some(rest) = body.strip_prefix("toast:typing|") {
        return Some(UserEvent::ToastTyping(rest == "1"));
    }
    if let Some(rest) = body.strip_prefix("toast:reply|") {
        let (uid_raw, text_raw) = rest.split_once('|')?;
        let uid = uid_raw.parse::<u64>().ok()?;
        let text = decode_uri_component(text_raw);
        return Some(UserEvent::ToastReply { uid, text });
    }
    None
}

fn create_host(
    host_id: u64,
    environment: &ICoreWebView2Environment,
    env_key: &str,
    dark: bool,
    proxy: EventLoopProxy<UserEvent>,
) -> Result<ToastHost, String> {
    register_class();
    let class = wide("Parley.ToastPopup");
    let title = wide("Parley Notification");

    let state = Box::into_raw(Box::new(WindowState {
        host_id,
        dark: Cell::new(dark),
        engaged: Cell::new(false),
        proxy: proxy.clone(),
        controller: RefCell::new(None),
    }));

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            POPUP_WIDTH_LOGICAL,
            152,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        )
    };
    if hwnd.is_null() {
        unsafe { drop(Box::from_raw(state)) };
        return Err("CreateWindowExW failed for toast popup".into());
    }

    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
        apply_dwm_frame(hwnd, dark);
    }

    let dpi = unsafe { GetDpiForWindow(hwnd).max(96) };
    let (x, y, w, h) = popup_rect(dpi, 152);
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
    }

    let bg = if dark {
        (0x18, 0x22, 0x29, 0xFF)
    } else {
        (0xFF, 0xFF, 0xFF, 0xFF)
    };
    let failed_proxy = proxy.clone();
    let ipc_proxy = proxy;
    let raw = RawHwnd(hwnd);
    let webview = WebViewBuilder::new()
        .with_environment(environment.clone())
        .with_incognito(true)
        .with_focused(false)
        .with_bounds(Rect {
            position: PhysicalPosition::new(0, 0).into(),
            size: PhysicalSize::new(w.max(1) as u32, h.max(1) as u32).into(),
        })
        .with_devtools(cfg!(debug_assertions))
        .with_browser_accelerator_keys(false)
        .with_general_autofill_enabled(false)
        .with_browser_extensions_enabled(false)
        .with_background_color(bg)
        .with_navigation_handler(|url| url == "about:blank" || url.starts_with("data:"))
        .with_ipc_handler(move |request| {
            if let Some(ev) = parse_toast_ipc(request.body()) {
                let ev = match ev {
                    UserEvent::ToastReady(_) => UserEvent::ToastReady(host_id),
                    UserEvent::ToastResize { height, .. } => {
                        UserEvent::ToastResize { host_id, height }
                    }
                    other => other,
                };
                let _ = ipc_proxy.send_event(ev);
            }
        })
        .with_html(TOAST_HTML)
        .build_as_child(&raw)
        .map_err(|err| {
            unsafe { DestroyWindow(hwnd) };
            format!("toast webview: {err}")
        })?;

    configure_toast_webview(&webview, host_id, dark, failed_proxy);
    unsafe {
        if let Some(st) = window_state(hwnd) {
            *st.controller.borrow_mut() = Some(webview.controller().clone());
        }
    }

    Ok(ToastHost {
        id: host_id,
        hwnd,
        webview,
        env_key: env_key.to_string(),
        ready: false,
        visible: false,
        logical_height: 152,
    })
}

fn configure_toast_webview(
    webview: &WebView,
    host_id: u64,
    dark: bool,
    proxy: EventLoopProxy<UserEvent>,
) {
    let core = webview.webview();
    let controller = webview.controller();
    unsafe {
        // A dead or hung toast renderer would otherwise silently swallow every
        // future notification; surface it so the host can be rebuilt.
        let handler = ProcessFailedEventHandler::create(Box::new(move |_sender, args| {
            let relevant = match args {
                Some(args) => {
                    let mut kind = Default::default();
                    // Browser/renderer exit or hang; GPU/utility failures self-heal.
                    args.ProcessFailedKind(&mut kind)
                        .map(|_| matches!(kind.0, 0..=3))
                        .unwrap_or(true)
                }
                None => true,
            };
            if relevant && !win::is_shutting_down() {
                let _ = proxy.send_event(UserEvent::ToastProcessFailed(host_id));
            }
            Ok(())
        }));
        let mut token = 0i64;
        let _ = core.add_ProcessFailed(&handler, &mut token);

        if let Ok(settings) = core.Settings() {
            let _ = settings.SetIsStatusBarEnabled(false);
            let _ = settings.SetAreDefaultScriptDialogsEnabled(false);
            let _ = settings.SetAreDefaultContextMenusEnabled(false);
            let _ = settings.SetAreDevToolsEnabled(cfg!(debug_assertions));
            if let Ok(s3) = settings.cast::<ICoreWebView2Settings3>() {
                let _ = s3.SetAreBrowserAcceleratorKeysEnabled(false);
            }
            if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
                let _ = s4.SetIsGeneralAutofillEnabled(false);
                let _ = s4.SetIsPasswordAutosaveEnabled(false);
                let _ = s4.SetAreHostObjectsAllowed(false);
            }
            if let Ok(s5) = settings.cast::<ICoreWebView2Settings5>() {
                let _ = s5.SetIsPinchZoomEnabled(false);
            }
            if let Ok(s6) = settings.cast::<ICoreWebView2Settings6>() {
                let _ = s6.SetIsSwipeNavigationEnabled(false);
            }
        }
        if let Ok(c3) = controller.cast::<ICoreWebView2Controller3>() {
            let _ = c3.SetBoundsMode(COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS);
        }
        apply_webview_bg(webview, dark);
    }
}

fn apply_host_theme(host: &ToastHost, dark: bool) {
    unsafe {
        if let Some(state) = window_state(host.hwnd) {
            state.dark.set(dark);
        }
        apply_dwm_frame(host.hwnd, dark);
    }
    apply_webview_bg(&host.webview, dark);
}

fn apply_webview_bg(webview: &WebView, dark: bool) {
    let color = if dark {
        COREWEBVIEW2_COLOR {
            A: 0xFF,
            R: 0x18,
            G: 0x22,
            B: 0x29,
        }
    } else {
        COREWEBVIEW2_COLOR {
            A: 0xFF,
            R: 0xFF,
            G: 0xFF,
            B: 0xFF,
        }
    };
    unsafe {
        if let Ok(c2) = webview.controller().cast::<ICoreWebView2Controller2>() {
            let _ = c2.SetDefaultBackgroundColor(color);
        }
    }
}

unsafe fn apply_dwm_frame(hwnd: HWND, dark: bool) {
    let corner = DWMWCP_ROUND as u32;
    let immersive = dark as u32;
    let border = if dark {
        DARK_BORDER_RGB
    } else {
        LIGHT_BORDER_RGB
    };
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as _,
            &corner as *const u32 as *const _,
            4,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as _,
            &immersive as *const u32 as *const _,
            4,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR as _,
            &border as *const u32 as *const _,
            4,
        );
    }
}

fn popup_rect(dpi: u32, logical_height: i32) -> (i32, i32, i32, i32) {
    let mut work = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut _, 0);
    }
    let w = scale_px(POPUP_WIDTH_LOGICAL, dpi);
    let h = scale_px(logical_height, dpi);
    let margin = scale_px(WORKAREA_MARGIN_LOGICAL, dpi);
    let x = (work.right - w - margin).max(work.left + margin);
    let y = (work.bottom - h - margin).max(work.top + margin);
    (x, y, w, h)
}

fn scale_px(logical: i32, dpi: u32) -> i32 {
    (logical * dpi as i32 + 48) / 96
}

fn register_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let name = wide("Parley.ToastPopup");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(toast_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: null_mut(),
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null_mut(),
            lpszClassName: name.as_ptr(),
            hIconSm: null_mut(),
        };
        unsafe {
            RegisterClassExW(&wc);
        }
    });
}

unsafe fn window_state<'a>(hwnd: HWND) -> Option<&'a WindowState> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowState;
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { &*ptr })
    }
}

unsafe extern "system" fn toast_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => {
                let mut rect = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                GetClientRect(hwnd, &mut rect);
                let dark = window_state(hwnd).is_none_or(|st| st.dark.get());
                let brush = CreateSolidBrush(if dark { DARK_BG_RGB } else { LIGHT_BG_RGB });
                FillRect(wparam as HDC, &rect, brush);
                DeleteObject(brush);
                return 1;
            }
            WM_SETFOCUS => {
                if let Some(state) = window_state(hwnd) {
                    let focused = GetFocus();
                    if focused.is_null() || IsChild(hwnd, focused) == 0 {
                        if let Some(ctrl) = state.controller.borrow().as_ref() {
                            let _ = ctrl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                        }
                    }
                }
            }
            WM_ACTIVATE => {
                if let Some(state) = window_state(hwnd) {
                    let active_flag = (wparam & 0xFFFF) as u32;
                    if active_flag == WA_INACTIVE {
                        if state.engaged.replace(false) {
                            let _ = state
                                .proxy
                                .send_event(UserEvent::ToastDeactivated(state.host_id));
                        }
                    } else {
                        state.engaged.set(true);
                    }
                }
            }
            WM_MOVE => {
                if let Some(state) = window_state(hwnd) {
                    if let Some(ctrl) = state.controller.borrow().as_ref() {
                        let _ = ctrl.NotifyParentWindowPositionChanged();
                    }
                }
            }
            WM_SIZE => {
                if let Some(state) = window_state(hwnd) {
                    if let Some(ctrl) = state.controller.borrow().as_ref() {
                        let mut rect = RECT {
                            left: 0,
                            top: 0,
                            right: 0,
                            bottom: 0,
                        };
                        GetClientRect(hwnd, &mut rect);
                        let _ = ctrl.SetBounds(windows::Win32::Foundation::RECT {
                            left: rect.left,
                            top: rect.top,
                            right: rect.right,
                            bottom: rect.bottom,
                        });
                    }
                }
            }
            WM_DPICHANGED => {
                let suggested = lparam as *const RECT;
                if !suggested.is_null() {
                    let r = &*suggested;
                    SetWindowPos(
                        hwnd,
                        null_mut(),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            WM_TIMER => {
                KillTimer(hwnd, wparam);
                if let Some(state) = window_state(hwnd) {
                    let _ = state.proxy.send_event(UserEvent::ToastTimer {
                        host_id: state.host_id,
                        timer_id: wparam,
                    });
                }
                return 0;
            }
            WM_NCDESTROY => {
                let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut WindowState;
                if !ptr.is_null() {
                    drop(Box::from_raw(ptr));
                }
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Self-contained, crisp side notification pop-up UI.
/// Uses inline Parley brand SVG (matching assets/logo.png), native Windows 11
/// typography, WhatsApp dark/light palettes, click-to-open chat, inline quick
/// reply, and clean stacking for up to 3 active notifications.
const TOAST_HTML: &str = r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  :root {
    --bg: #182229;
    --bg-hover: rgba(255, 255, 255, 0.045);
    --bg-input: #111b21;
    --border: rgba(255, 255, 255, 0.08);
    --divider: rgba(255, 255, 255, 0.065);
    --fg: #e9edef;
    --fg-secondary: #aebac1;
    --fg-muted: #8696a0;
    --accent: #00a884;
    --accent-hover: #06cf9c;
    --accent-soft: rgba(0, 168, 132, 0.16);
    --accent-ring: rgba(0, 168, 132, 0.28);
    --btn-disabled: #24323b;
    --btn-disabled-fg: #667781;
    --error: #f15c6d;
    --pill-bg: rgba(255, 255, 255, 0.07);
  }
  html.light {
    --bg: #ffffff;
    --bg-hover: rgba(17, 27, 33, 0.04);
    --bg-input: #f0f2f5;
    --border: rgba(17, 27, 33, 0.10);
    --divider: rgba(17, 27, 33, 0.08);
    --fg: #111b21;
    --fg-secondary: #3b4a54;
    --fg-muted: #667781;
    --accent: #00a884;
    --accent-hover: #008f72;
    --accent-soft: rgba(0, 168, 132, 0.12);
    --accent-ring: rgba(0, 168, 132, 0.22);
    --btn-disabled: #e2e8ec;
    --btn-disabled-fg: #8696a0;
    --error: #d93025;
    --pill-bg: rgba(17, 27, 33, 0.06);
  }
  * {
    box-sizing: border-box;
    margin: 0;
    padding: 0;
    -webkit-user-select: none;
    user-select: none;
  }
  html, body {
    width: 100%;
    overflow: hidden;
    background: var(--bg);
    color: var(--fg);
    font-family: "Segoe UI Variable Text", "Segoe UI", system-ui, -apple-system, sans-serif;
    font-size: 13px;
    line-height: 1.35;
    -webkit-font-smoothing: antialiased;
  }
  .shell {
    position: relative;
    width: 100%;
    border: 1px solid var(--border);
    background: var(--bg);
  }
  .topbar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 9px 10px 6px 13px;
    gap: 8px;
  }
  .brand {
    display: flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
  }
  .brand-logo {
    width: 16px;
    height: 16px;
    flex: none;
    display: block;
    border-radius: 4px;
  }
  .brand-name {
    font-size: 11.5px;
    font-weight: 600;
    letter-spacing: 0.01em;
    color: var(--fg-secondary);
  }
  .brand-sep {
    color: var(--fg-muted);
    font-size: 11px;
  }
  .brand-account {
    font-size: 11px;
    color: var(--fg-muted);
    background: var(--pill-bg);
    padding: 1px 6px;
    border-radius: 999px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 110px;
  }
  .top-actions {
    display: flex;
    align-items: center;
    gap: 4px;
    flex: none;
  }
  .clear-btn {
    border: none;
    background: transparent;
    color: var(--fg-muted);
    font: inherit;
    font-size: 11px;
    padding: 3px 6px;
    border-radius: 6px;
    cursor: pointer;
    transition: background 120ms ease, color 120ms ease;
  }
  .clear-btn:hover {
    background: var(--bg-hover);
    color: var(--fg);
  }
  .icon-btn {
    width: 24px;
    height: 24px;
    border: none;
    border-radius: 6px;
    background: transparent;
    color: var(--fg-muted);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    cursor: pointer;
    transition: background 120ms ease, color 120ms ease;
  }
  .icon-btn:hover {
    background: var(--bg-hover);
    color: var(--fg);
  }

  /* Primary notification card */
  .primary {
    padding: 0 10px 12px 10px;
  }
  .msg-row {
    display: flex;
    align-items: flex-start;
    gap: 11px;
    padding: 7px 6px 8px 6px;
    border-radius: 10px;
    cursor: pointer;
    transition: background 130ms ease;
  }
  .msg-row:hover {
    background: var(--bg-hover);
  }
  .msg-row:hover .open-cue {
    opacity: 1;
    transform: translateX(0);
  }
  .avatar-wrap {
    position: relative;
    width: 40px;
    height: 40px;
    flex: none;
    margin-top: 1px;
  }
  .avatar-img, .avatar-fallback {
    width: 40px;
    height: 40px;
    border-radius: 50%;
    display: flex;
    align-items: center;
    justify-content: center;
    object-fit: cover;
  }
  .avatar-fallback {
    font-size: 14px;
    font-weight: 600;
    color: #ffffff;
    letter-spacing: 0.02em;
  }
  .msg-content {
    flex: 1;
    min-width: 0;
  }
  .msg-head {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 2px;
  }
  .msg-title {
    font-size: 13.5px;
    font-weight: 600;
    color: var(--fg);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    flex: 1;
    min-width: 0;
  }
  .count-pill {
    font-size: 10.5px;
    font-weight: 600;
    color: var(--accent);
    background: var(--accent-soft);
    padding: 0 6px;
    height: 17px;
    line-height: 17px;
    border-radius: 999px;
    flex: none;
  }
  .open-cue {
    color: var(--fg-muted);
    font-size: 11px;
    display: inline-flex;
    align-items: center;
    gap: 2px;
    flex: none;
    opacity: 0;
    transform: translateX(-3px);
    transition: opacity 140ms ease, transform 140ms ease;
  }
  .msg-body {
    font-size: 12.5px;
    color: var(--fg-secondary);
    display: -webkit-box;
    -webkit-line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
    word-break: break-word;
  }
  .msg-sender {
    color: var(--fg);
    font-weight: 500;
  }

  /* Quick reply bar */
  .reply-wrap {
    margin-top: 6px;
    padding: 0 3px;
  }
  .reply-box {
    display: flex;
    align-items: center;
    gap: 6px;
    background: var(--bg-input);
    border: 1px solid var(--border);
    border-radius: 10px;
    padding: 3px 4px 3px 11px;
    transition: border-color 140ms ease, box-shadow 140ms ease;
  }
  .reply-box:focus-within {
    border-color: var(--accent);
    box-shadow: 0 0 0 2px var(--accent-ring);
  }
  .reply-input {
    flex: 1;
    min-width: 0;
    height: 28px;
    border: none;
    outline: none;
    background: transparent;
    color: var(--fg);
    font: inherit;
    font-size: 12.5px;
    -webkit-user-select: text;
    user-select: text;
  }
  .reply-input::placeholder {
    color: var(--fg-muted);
  }
  .send-btn {
    width: 28px;
    height: 28px;
    flex: none;
    border: none;
    border-radius: 8px;
    background: var(--btn-disabled);
    color: var(--btn-disabled-fg);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    cursor: default;
    transition: background 130ms ease, color 130ms ease, transform 90ms ease;
  }
  .send-btn.ready {
    background: var(--accent);
    color: #ffffff;
    cursor: pointer;
  }
  .send-btn.ready:hover {
    background: var(--accent-hover);
  }
  .send-btn.ready:active {
    transform: scale(0.95);
  }
  .spinner {
    width: 13px;
    height: 13px;
    border: 2px solid rgba(255, 255, 255, 0.3);
    border-top-color: #ffffff;
    border-radius: 50%;
    animation: spin 650ms linear infinite;
  }
  @keyframes spin {
    to { transform: rotate(360deg); }
  }
  .call-actions {
    display: flex;
    gap: 8px;
    margin-top: 8px;
    padding: 0 3px;
  }
  .call-btn {
    flex: 1;
    height: 32px;
    border: none;
    border-radius: 10px;
    color: #ffffff;
    font: inherit;
    font-size: 12.5px;
    font-weight: 600;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    cursor: pointer;
    transition: filter 130ms ease, transform 90ms ease;
  }
  .call-btn:hover { filter: brightness(1.1); }
  .call-btn:active { transform: scale(0.97); }
  .call-btn.accept { background: var(--accent); }
  .call-btn.decline { background: #d93a3a; }
  .status-banner {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin-top: 6px;
    padding: 6px 10px;
    border-radius: 9px;
    font-size: 12px;
  }
  .status-sent {
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 500;
    justify-content: flex-start;
  }
  .status-error {
    margin-top: 5px;
    padding: 0 3px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    font-size: 11.5px;
    color: var(--error);
  }
  .open-link {
    border: none;
    background: transparent;
    color: var(--accent);
    font: inherit;
    font-size: 11.5px;
    font-weight: 600;
    cursor: pointer;
    padding: 1px 4px;
    border-radius: 4px;
  }
  .open-link:hover {
    text-decoration: underline;
  }

  /* Compact queued rows */
  .queue {
    border-top: 1px solid var(--divider);
    padding: 5px 8px 7px 8px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .queue-row {
    display: flex;
    align-items: center;
    gap: 9px;
    padding: 6px 6px;
    border-radius: 8px;
    cursor: pointer;
    transition: background 120ms ease;
  }
  .queue-row:hover {
    background: var(--bg-hover);
  }
  .q-avatar-img, .q-avatar-fallback {
    width: 26px;
    height: 26px;
    border-radius: 50%;
    flex: none;
    display: flex;
    align-items: center;
    justify-content: center;
    object-fit: cover;
  }
  .q-avatar-fallback {
    font-size: 10.5px;
    font-weight: 600;
    color: #ffffff;
  }
  .q-text {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: baseline;
    gap: 6px;
  }
  .q-title {
    font-size: 12px;
    font-weight: 600;
    color: var(--fg);
    white-space: nowrap;
    max-width: 120px;
    overflow: hidden;
    text-overflow: ellipsis;
    flex: none;
  }
  .q-body {
    font-size: 11.5px;
    color: var(--fg-muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    flex: 1;
    min-width: 0;
  }
  .q-actions {
    display: flex;
    align-items: center;
    gap: 2px;
    flex: none;
  }

  /* Subtle bottom auto-dismiss progress hairline */
  .progress-track {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    height: 2px;
    background: transparent;
    overflow: hidden;
  }
  .progress-bar {
    height: 100%;
    width: 100%;
    background: var(--accent);
    opacity: 0.65;
    transform-origin: left center;
    transform: scaleX(1);
  }
</style>
</head>
<body>
  <div class="shell" id="shell">
    <div class="topbar">
      <div class="brand">
        <svg class="brand-logo" viewBox="0 0 64 64" aria-hidden="true">
          <defs>
            <linearGradient id="pg" x1="12%" y1="88%" x2="88%" y2="12%">
              <stop offset="0%" stop-color="#0d8a63"/>
              <stop offset="55%" stop-color="#1cb869"/>
              <stop offset="100%" stop-color="#25d366"/>
            </linearGradient>
          </defs>
          <rect width="64" height="64" rx="14" fill="#0d1920"/>
          <path d="M32 12c-10.9 0-19.8 8.6-19.8 19.3 0 3.7 1.1 7.2 2.9 10.2l-2.3 8.9 9.2-2.2c3 1.5 6.4 2.4 10 2.4 10.9 0 19.8-8.6 19.8-19.3S42.9 12 32 12z" fill="url(#pg)"/>
          <path d="M32 21c-6.1 0-11 4.8-11 10.7 0 2.1.6 4 1.6 5.6l-1.3 4.9 5.1-1.2c1.7.8 3.6 1.3 5.6 1.3 6.1 0 11-4.8 11-10.6S38.1 21 32 21z" fill="#ffffff"/>
        </svg>
        <span class="brand-name">Parley</span>
        <span class="brand-account" id="account-pill" style="display:none"></span>
      </div>
      <div class="top-actions">
        <button class="clear-btn" id="clear-all" style="display:none" title="Dismiss all">Clear all</button>
        <button class="icon-btn" id="close-btn" title="Dismiss (Esc)" aria-label="Dismiss">
          <svg width="12" height="12" viewBox="0 0 12 12" fill="none">
            <path d="M2.5 2.5L9.5 9.5M9.5 2.5L2.5 9.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>
          </svg>
        </button>
      </div>
    </div>

    <div class="primary" id="primary"></div>
    <div class="queue" id="queue" style="display:none"></div>

    <div class="progress-track">
      <div class="progress-bar" id="progress-bar"></div>
    </div>
  </div>

<script>
(function () {
  var shell = document.getElementById("shell");
  var primaryEl = document.getElementById("primary");
  var queueEl = document.getElementById("queue");
  var accountPill = document.getElementById("account-pill");
  var clearAllBtn = document.getElementById("clear-all");
  var closeBtn = document.getElementById("close-btn");
  var progressBar = document.getElementById("progress-bar");

  var state = { dark: true, timeoutMs: 7500, countdown: true, items: [] };
  var drafts = Object.create(null);
  var activeUid = null;
  var pendingFocusUid = null;
  var hovering = false;
  var inputFocused = false;
  var lastHeight = 0;
  var resizeRafId = 0;

  var PALETTE = ["#008069", "#128c7e", "#1d6fa5", "#5a54a4", "#9b4f96", "#b85d3b", "#2d7d6f"];

  function post(msg) {
    try { if (window.ipc) window.ipc.postMessage(msg); } catch (e) {}
  }

  // Replaces unpaired UTF-16 surrogates (e.g. a truncated emoji) so
  // encodeURIComponent never throws URIError and blanks the whole field.
  function wellFormed(s) {
    var out = "";
    for (var i = 0; i < s.length; i++) {
      var c = s.charCodeAt(i);
      if (c >= 0xD800 && c <= 0xDBFF) {
        var n = s.charCodeAt(i + 1);
        if (n >= 0xDC00 && n <= 0xDFFF) { out += s.charAt(i) + s.charAt(i + 1); i++; }
        else out += "�";
      } else if (c >= 0xDC00 && c <= 0xDFFF) out += "�";
      else out += s.charAt(i);
    }
    return out;
  }

  function enc(v) {
    var s = String(v == null ? "" : v);
    try { return encodeURIComponent(s); }
    catch (e) {
      try { return encodeURIComponent(wellFormed(s)); } catch (e2) { return ""; }
    }
  }

  function hashColor(name) {
    var h = 0;
    var s = String(name || "P");
    for (var i = 0; i < s.length; i++) h = ((h << 5) - h + s.charCodeAt(i)) | 0;
    return PALETTE[Math.abs(h) % PALETTE.length];
  }

  function initials(name) {
    var parts = String(name || "?").trim().split(/\s+/).filter(Boolean);
    if (!parts.length) return "?";
    if (parts.length === 1) return parts[0].slice(0, 2).toUpperCase();
    return (parts[0][0] + parts[parts.length - 1][0]).toUpperCase();
  }

  function tagAvatar(el, item, compact) {
    el.setAttribute("data-avatar-uid", String(item.uid));
    el.setAttribute("data-compact", compact ? "1" : "0");
    return el;
  }

  function createAvatar(item, compact) {
    var clsImg = compact ? "q-avatar-img" : "avatar-img";
    var clsFb = compact ? "q-avatar-fallback" : "avatar-fallback";
    if (item.icon) {
      var img = document.createElement("img");
      img.className = clsImg;
      img.src = item.icon;
      img.alt = "";
      img.onerror = function () {
        var fb = document.createElement("div");
        fb.className = clsFb;
        fb.style.background = hashColor(item.title);
        fb.textContent = initials(item.title);
        img.replaceWith(tagAvatar(fb, item, compact));
      };
      return tagAvatar(img, item, compact);
    }
    var fb = document.createElement("div");
    fb.className = clsFb;
    fb.style.background = hashColor(item.title);
    fb.textContent = initials(item.title);
    return tagAvatar(fb, item, compact);
  }

  function setBodyText(el, body) {
    el.textContent = "";
    var text = String(body || "New message");
    var colon = text.indexOf(": ");
    if (colon > 0 && colon <= 28) {
      var sender = document.createElement("span");
      sender.className = "msg-sender";
      sender.textContent = text.slice(0, colon);
      el.appendChild(sender);
      el.appendChild(document.createTextNode(text.slice(colon)));
    } else {
      el.textContent = text;
    }
  }

  function updateTypingFlag() {
    var draft = activeUid != null ? (drafts[activeUid] || "") : "";
    var typing = inputFocused || draft.trim().length > 0;
    post("toast:typing|" + (typing ? "1" : "0"));
  }

  function startProgress(running, durationMs) {
    progressBar.style.transition = "none";
    progressBar.style.transform = "scaleX(1)";
    if (!running) {
      progressBar.style.opacity = "0";
      return;
    }
    progressBar.style.opacity = "0.65";
    void progressBar.offsetWidth;
    progressBar.style.transition = "transform " + durationMs + "ms linear";
    progressBar.style.transform = "scaleX(0)";
  }

  function cancelResizeRaf() {
    if (resizeRafId) {
      try { cancelAnimationFrame(resizeRafId); } catch (e) {}
      resizeRafId = 0;
    }
  }

  // `force` posts the measured height even when unchanged: Rust only reveals the
  // hidden popup from this message, so a deduplicated (skipped) post after a
  // hide/show cycle would leave the toast invisible.
  function reportHeight(force) {
    cancelResizeRaf();
    var h = Math.ceil(shell.getBoundingClientRect().height);
    if (h > 0 && (force || h !== lastHeight)) {
      lastHeight = h;
      post("toast:resize|" + h);
    }
    resizeRafId = requestAnimationFrame(function () {
      resizeRafId = 0;
      var h2 = Math.ceil(shell.getBoundingClientRect().height);
      if (h2 > 0 && h2 !== lastHeight) {
        lastHeight = h2;
        post("toast:resize|" + h2);
      }
    });
  }

  function sendReply(uid, inputEl) {
    var text = (inputEl.value || "").trim();
    if (!text) return;
    drafts[uid] = inputEl.value;
    post("toast:reply|" + uid + "|" + enc(text));
  }

  function render() {
    document.documentElement.classList.toggle("light", !state.dark);
    var items = state.items || [];
    if (!items.length) {
      primaryEl.textContent = "";
      queueEl.style.display = "none";
      return;
    }

    var primary = items[0];
    var wasFocused = document.activeElement && document.activeElement.classList.contains("reply-input");
    var prevSelStart = wasFocused ? document.activeElement.selectionStart : null;
    var prevSelEnd = wasFocused ? document.activeElement.selectionEnd : null;
    var samePrimary = activeUid === primary.uid;
    activeUid = primary.uid;

    if (primary.account) {
      accountPill.textContent = primary.account;
      accountPill.style.display = "";
    } else {
      accountPill.style.display = "none";
    }

    clearAllBtn.style.display = items.length > 1 ? "" : "none";

    // Build primary notification
    primaryEl.textContent = "";

    var msgRow = document.createElement("div");
    msgRow.className = "msg-row";
    msgRow.title = "Open chat in Parley";
    msgRow.onclick = function () { post("toast:open|" + primary.uid); };

    var avWrap = document.createElement("div");
    avWrap.className = "avatar-wrap";
    avWrap.appendChild(createAvatar(primary, false));
    msgRow.appendChild(avWrap);

    var content = document.createElement("div");
    content.className = "msg-content";

    var head = document.createElement("div");
    head.className = "msg-head";

    var title = document.createElement("div");
    title.className = "msg-title";
    title.textContent = primary.title || "WhatsApp";
    head.appendChild(title);

    if (primary.count > 1) {
      var pill = document.createElement("span");
      pill.className = "count-pill";
      pill.textContent = "+" + primary.count;
      head.appendChild(pill);
    }

    var cue = document.createElement("span");
    cue.className = "open-cue";
    cue.innerHTML = 'Open <svg width="10" height="10" viewBox="0 0 10 10" fill="none"><path d="M3.5 2L6.5 5L3.5 8" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>';
    head.appendChild(cue);

    var body = document.createElement("div");
    body.className = "msg-body";
    setBodyText(body, primary.body);

    content.appendChild(head);
    content.appendChild(body);
    msgRow.appendChild(content);
    primaryEl.appendChild(msgRow);

    // Quick reply area (or Accept/Decline for a ringing call)
    var replyWrap = document.createElement("div");
    replyWrap.className = "reply-wrap";

    if (primary.call) {
      cue.style.display = "none";
      var acts = document.createElement("div");
      acts.className = "call-actions";
      [["decline", "Decline"], ["accept", "Accept"]].forEach(function (a) {
        var btn = document.createElement("button");
        btn.type = "button";
        btn.className = "call-btn " + a[0];
        btn.textContent = a[1];
        btn.addEventListener("click", function (ev) {
          ev.stopPropagation();
          post("toast:call|" + primary.uid + "|" + a[0]);
        });
        acts.appendChild(btn);
      });
      replyWrap.appendChild(acts);
    } else if (primary.status === "sent") {
      delete drafts[primary.uid];
      var sent = document.createElement("div");
      sent.className = "status-banner status-sent";
      sent.innerHTML = '<svg width="14" height="14" viewBox="0 0 16 16" fill="none"><path d="M3 8.5L6.3 11.8L13 5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg><span>Reply sent</span>';
      replyWrap.appendChild(sent);
    } else {
      var box = document.createElement("div");
      box.className = "reply-box";

      var input = document.createElement("input");
      input.type = "text";
      input.className = "reply-input";
      input.autocomplete = "off";
      input.spellcheck = true;
      var shortName = (primary.title || "chat").slice(0, 22);
      input.placeholder = "Reply to " + shortName + "\u2026";
      input.value = drafts[primary.uid] || "";
      input.disabled = primary.status === "sending";

      var sendBtn = document.createElement("button");
      sendBtn.type = "button";
      sendBtn.className = "send-btn";
      sendBtn.title = "Send reply (Enter)";
      sendBtn.setAttribute("aria-label", "Send reply");

      function syncSendBtn() {
        if (primary.status === "sending") {
          sendBtn.className = "send-btn ready";
          sendBtn.disabled = true;
          sendBtn.innerHTML = '<span class="spinner"></span>';
          return;
        }
        var hasText = input.value.trim().length > 0;
        sendBtn.className = hasText ? "send-btn ready" : "send-btn";
        sendBtn.disabled = !hasText;
        sendBtn.innerHTML = '<svg width="14" height="14" viewBox="0 0 16 16" fill="none"><path d="M2.2 2.8L14.2 8L2.2 13.2L4.2 8.7L9.6 8L4.2 7.3L2.2 2.8Z" fill="currentColor"/></svg>';
      }
      syncSendBtn();

      input.addEventListener("input", function () {
        drafts[primary.uid] = input.value;
        syncSendBtn();
        updateTypingFlag();
      });
      input.addEventListener("focus", function () {
        inputFocused = true;
        updateTypingFlag();
      });
      input.addEventListener("blur", function () {
        inputFocused = false;
        updateTypingFlag();
      });
      input.addEventListener("keydown", function (ev) {
        if (ev.key === "Enter" && !ev.shiftKey) {
          ev.preventDefault();
          sendReply(primary.uid, input);
        } else if (ev.key === "Escape") {
          ev.preventDefault();
          post("toast:dismiss|" + primary.uid);
        }
      });

      sendBtn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        sendReply(primary.uid, input);
      });

      box.appendChild(input);
      box.appendChild(sendBtn);
      replyWrap.appendChild(box);

      if (primary.status === "error" && primary.error) {
        var errRow = document.createElement("div");
        errRow.className = "status-error";
        var errMsg = document.createElement("span");
        errMsg.textContent = primary.error;
        var openLink = document.createElement("button");
        openLink.type = "button";
        openLink.className = "open-link";
        openLink.textContent = "Open chat";
        openLink.onclick = function (ev) {
          ev.stopPropagation();
          post("toast:open|" + primary.uid);
        };
        errRow.appendChild(errMsg);
        errRow.appendChild(openLink);
        replyWrap.appendChild(errRow);
      }

      if ((wasFocused && samePrimary || pendingFocusUid === primary.uid) && !input.disabled) {
        var shouldSelectRange = wasFocused && samePrimary && pendingFocusUid !== primary.uid;
        pendingFocusUid = null;
        requestAnimationFrame(function () {
          input.focus();
          if (shouldSelectRange && prevSelStart != null && prevSelEnd != null) {
            try { input.setSelectionRange(prevSelStart, prevSelEnd); } catch (e) {}
          }
        });
      }
    }

    primaryEl.appendChild(replyWrap);

    // Compact queue rows for additional chats (items 2..3)
    if (items.length > 1) {
      queueEl.textContent = "";
      queueEl.style.display = "";
      for (var i = 1; i < items.length; i++) {
        (function (it) {
          var row = document.createElement("div");
          row.className = "queue-row";
          row.title = "Open chat in Parley";
          row.onclick = function () { post("toast:open|" + it.uid); };

          row.appendChild(createAvatar(it, true));

          var txt = document.createElement("div");
          txt.className = "q-text";
          var qt = document.createElement("span");
          qt.className = "q-title";
          qt.textContent = it.title || "WhatsApp";
          var qb = document.createElement("span");
          qb.className = "q-body";
          qb.textContent = it.body || "New message";
          txt.appendChild(qt);
          txt.appendChild(qb);
          row.appendChild(txt);

          var acts = document.createElement("div");
          acts.className = "q-actions";

          var replyBtn = document.createElement("button");
          replyBtn.type = "button";
          replyBtn.className = "icon-btn";
          replyBtn.title = "Reply to " + (it.title || "chat");
          replyBtn.innerHTML = '<svg width="13" height="13" viewBox="0 0 16 16" fill="none"><path d="M6.5 4.5L2.5 8L6.5 11.5V9.2C9.8 9.2 12 10.3 13.5 12.5C13 9.2 11 6.7 6.5 6.4V4.5Z" fill="currentColor"/></svg>';
          replyBtn.onclick = function (ev) {
            ev.stopPropagation();
            pendingFocusUid = it.uid;
            post("toast:focus|" + it.uid);
          };

          var disBtn = document.createElement("button");
          disBtn.type = "button";
          disBtn.className = "icon-btn";
          disBtn.title = "Dismiss";
          disBtn.innerHTML = '<svg width="11" height="11" viewBox="0 0 12 12" fill="none"><path d="M2.5 2.5L9.5 9.5M9.5 2.5L2.5 9.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>';
          disBtn.onclick = function (ev) {
            ev.stopPropagation();
            post("toast:dismiss|" + it.uid);
          };

          acts.appendChild(replyBtn);
          acts.appendChild(disBtn);
          row.appendChild(acts);
          queueEl.appendChild(row);
        })(items[i]);
      }
    } else {
      queueEl.style.display = "none";
    }

    startProgress(state.countdown && !hovering && !inputFocused, state.timeoutMs || 7500);
    reportHeight(true);
  }

  closeBtn.addEventListener("click", function (ev) {
    ev.stopPropagation();
    if (activeUid != null) post("toast:dismiss|" + activeUid);
    else post("toast:dismiss_all");
  });

  clearAllBtn.addEventListener("click", function (ev) {
    ev.stopPropagation();
    drafts = Object.create(null);
    post("toast:dismiss_all");
  });

  shell.addEventListener("pointerenter", function () {
    hovering = true;
    startProgress(false, state.timeoutMs);
    post("toast:hover|1");
  });

  shell.addEventListener("pointerleave", function () {
    hovering = false;
    post("toast:hover|0");
    if (state.countdown && !inputFocused && !(activeUid != null && (drafts[activeUid] || "").trim())) {
      startProgress(true, state.timeoutMs);
    }
  });

  document.addEventListener("keydown", function (ev) {
    if (ev.key === "Escape") {
      ev.preventDefault();
      post("toast:dismiss_all");
    }
  });

  window.__parleyToastRender = function (next) {
    state = next || state;
    render();
  };

  // Swaps an avatar in place once its image resolves; no re-render, so the
  // countdown, reply draft and focus are untouched.
  window.__parleyToastIcon = function (uid, icon) {
    var items = state.items || [];
    var item = null;
    for (var i = 0; i < items.length; i++) {
      if (items[i].uid === uid) { item = items[i]; break; }
    }
    if (!item || !icon) return;
    item.icon = icon;
    var nodes = document.querySelectorAll('[data-avatar-uid="' + uid + '"]');
    for (var n = 0; n < nodes.length; n++) {
      var compact = nodes[n].getAttribute("data-compact") === "1";
      nodes[n].replaceWith(createAvatar(item, compact));
    }
  };

  window.__parleyToastReset = function () {
    cancelResizeRaf();
    primaryEl.textContent = "";
    queueEl.textContent = "";
    queueEl.style.display = "none";
    lastHeight = 0;
    activeUid = null;
    hovering = false;
    inputFocused = false;
    pendingFocusUid = null;
    startProgress(false, state.timeoutMs);
  };

  post("toast:ready");
})();
</script>
</body>
</html>
"##;

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_window_id(n: u64) -> WindowId {
        unsafe { std::mem::transmute::<u64, WindowId>(n) }
    }

    fn push_simple(store: &mut ToastStore, w: WindowId, notif_id: u64, tag: &str) -> u64 {
        store.push(
            w,
            "personal".into(),
            "Personal".into(),
            false,
            notif_id,
            tag.into(),
            "Alice".into(),
            "Hey".into(),
            "".into(),
            false,
        )
    }

    #[test]
    fn idle_teardown_only_fires_for_a_hidden_empty_untouched_host() {
        assert!(idle_teardown_due(true, false, true, false, false));
        // No host: nothing to tear down.
        assert!(!idle_teardown_due(false, false, true, false, false));
        // A visible popup, queued notifications, hover or typing all defer it.
        assert!(!idle_teardown_due(true, true, true, false, false));
        assert!(!idle_teardown_due(true, false, false, false, false));
        assert!(!idle_teardown_due(true, false, true, true, false));
        assert!(!idle_teardown_due(true, false, true, false, true));
    }

    #[test]
    fn idle_teardown_is_longer_than_a_toast_and_a_burst_of_messages() {
        // Notification bursts must reuse the live host instead of rebuilding it.
        const _: () = assert!(IDLE_TEARDOWN_MS > AUTO_DISMISS_MS);
        const _: () = assert!(IDLE_TEARDOWN_MS <= 60_000);
        assert_ne!(TIMER_IDLE_TEARDOWN, TIMER_READY_TIMEOUT);
        assert_ne!(TIMER_IDLE_TEARDOWN, TIMER_AUTO_DISMISS);
    }

    #[test]
    fn update_icon_changes_only_the_matching_active_item() {
        let mut store = ToastStore::default();
        let w = fake_window_id(1);
        let uid = push_simple(&mut store, w, 10, "a");
        push_simple(&mut store, w, 10, "a");
        let other = push_simple(&mut store, w, 11, "b");

        assert_eq!(
            store.update_icon(w, 10, "data:image/png;base64,AA".into()),
            Some(uid)
        );
        let item = store.get(uid).unwrap();
        assert_eq!(item.icon, "data:image/png;base64,AA");
        assert_eq!(item.count, 2, "count must not reset");
        assert_eq!(item.status, ReplyStatus::Idle);
        assert!(store.get(other).unwrap().icon.is_empty());

        // Different window or unknown notification id: ignored.
        assert!(store
            .update_icon(fake_window_id(2), 10, "x".into())
            .is_none());
        assert!(store.update_icon(w, 99, "x".into()).is_none());
        // Empty icons never clear an existing avatar.
        assert!(store.update_icon(w, 10, String::new()).is_none());
        assert_eq!(store.get(uid).unwrap().icon, "data:image/png;base64,AA");

        // Already-dismissed item: ignored.
        store.dismiss(uid);
        assert!(store.update_icon(w, 10, "data:late".into()).is_none());
    }

    #[test]
    fn toast_html_cancels_stale_raf_and_clears_dom_on_reset() {
        assert!(TOAST_HTML.contains("cancelAnimationFrame(resizeRafId)"));
        assert!(TOAST_HTML.contains("function reportHeight(force)"));
        assert!(TOAST_HTML.contains("reportHeight(true);"));
        let reset = TOAST_HTML
            .split("window.__parleyToastReset = function")
            .nth(1)
            .expect("reset handler");
        assert!(reset.contains("cancelResizeRaf();"));
        assert!(reset.contains("primaryEl.textContent = \"\";"));
        assert!(reset.contains("queueEl.textContent = \"\";"));
        assert!(reset.contains("queueEl.style.display = \"none\";"));
        assert!(reset.contains("lastHeight = 0;"));
        assert!(TOAST_HTML.contains("window.__parleyToastIcon"));
        assert!(TOAST_HTML.contains("function wellFormed(s)"));
    }

    #[test]
    fn coalesces_same_chat_and_preserves_typing_draft() {
        let mut store = ToastStore::default();
        let w1 = fake_window_id(1);
        let u1 = store.push(
            w1,
            "personal".into(),
            "Personal".into(),
            false,
            10,
            "jid-a".into(),
            "Alice".into(),
            "Hey".into(),
            "".into(),
            false,
        );
        // Same chat coalesces and increments count.
        let u1_again = store.push(
            w1,
            "personal".into(),
            "Personal".into(),
            false,
            11,
            "jid-a".into(),
            "Alice".into(),
            "Are you free?".into(),
            "data:image/webp;base64,AA".into(),
            true,
        );
        assert_eq!(u1, u1_again);
        assert_eq!(store.items().len(), 1);
        assert_eq!(store.items()[0].count, 2);
        assert_eq!(store.items()[0].body, "Are you free?");
        assert_eq!(store.items()[0].notif_id, 11);

        // New chat arrives while user is typing in Alice's reply box -> Alice stays active (index 0).
        let u2 = store.push(
            w1,
            "personal".into(),
            "Personal".into(),
            false,
            12,
            "jid-b".into(),
            "Bob".into(),
            "Ping".into(),
            "".into(),
            true,
        );
        assert_eq!(store.items().len(), 2);
        assert_eq!(store.items()[0].uid, u1);
        assert_eq!(store.items()[1].uid, u2);

        // Promoting Bob makes Bob index 0.
        assert!(store.focus_item(u2));
        assert_eq!(store.items()[0].uid, u2);
    }

    #[test]
    fn caps_stack_at_three_and_tracks_reply_lifecycle() {
        let mut store = ToastStore::default();
        let w1 = fake_window_id(1);
        for i in 1..=5u64 {
            store.push(
                w1,
                "personal".into(),
                "Personal".into(),
                false,
                i,
                format!("jid-{i}"),
                format!("Chat {i}"),
                "msg".into(),
                "".into(),
                false,
            );
        }
        assert_eq!(store.items().len(), 3);
        assert_eq!(store.items()[0].title, "Chat 5");

        let active_uid = store.items()[0].uid;
        assert!(store.mark_sending(active_uid).is_some());
        assert!(store.active_is_sending());

        assert_eq!(
            store.mark_reply_result(w1, 5, true, String::new()),
            Some(active_uid)
        );
        assert_eq!(store.items()[0].status, ReplyStatus::Sent);
        assert!(store.remove_sent_items());
        assert_eq!(store.items().len(), 2);
    }

    #[test]
    fn detects_ringing_calls_only() {
        assert!(is_call_notification("", "Incoming voice call"));
        assert!(is_call_notification("", "Incoming video call"));
        assert!(!is_call_notification("", "Missed voice call"));
        assert!(!is_call_notification("", "Hey, call me when free"));
        assert!(matches!(
            parse_toast_ipc("toast:call|4|accept"),
            Some(UserEvent::ToastCall {
                uid: 4,
                accept: true
            })
        ));
        assert!(matches!(
            parse_toast_ipc("toast:call|4|decline"),
            Some(UserEvent::ToastCall {
                uid: 4,
                accept: false
            })
        ));
        assert!(parse_toast_ipc("toast:call|4|bogus").is_none());
    }

    #[test]
    fn parses_toast_ipc_messages() {
        assert!(matches!(
            parse_toast_ipc("toast:ready"),
            Some(UserEvent::ToastReady(_))
        ));
        assert!(matches!(
            parse_toast_ipc("toast:resize|148"),
            Some(UserEvent::ToastResize { height: 148, .. })
        ));
        assert!(matches!(
            parse_toast_ipc("toast:open|7"),
            Some(UserEvent::ToastOpen(7))
        ));
        assert!(matches!(
            parse_toast_ipc("toast:hover|1"),
            Some(UserEvent::ToastHover(true))
        ));
        match parse_toast_ipc("toast:reply|7|On%20my%20way%20%F0%9F%9A%80") {
            Some(UserEvent::ToastReply { uid, text }) => {
                assert_eq!(uid, 7);
                assert_eq!(text, "On my way 🚀");
            }
            _ => panic!("expected ToastReply"),
        }
    }
}
