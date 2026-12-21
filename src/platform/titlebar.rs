//! Custom title bar drawn directly with GDI.
//!
//! The window keeps its native frame styles, so snapping, resizing, the shadow
//! and the Windows 11 snap-layout flyout all keep working. `WM_NCCALCSIZE`
//! hands the caption area to the client, and this module paints it. There is
//! no extra webview or process, no timer, and nothing runs while the pointer
//! is away from the bar: only the pixels that changed are repainted.

use std::cell::Cell;
use std::ptr::null_mut;

use tao::event_loop::EventLoopProxy;
use tao::platform::windows::WindowExtWindows;
use tao::window::{Window, WindowId};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreateSolidBrush,
    DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect, RedrawWindow,
    ScreenToClient, SelectObject, SetBkMode, SetTextColor, SetViewportOrgEx, CLEARTYPE_QUALITY,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HDC, HFONT,
    PAINTSTRUCT, RDW_INVALIDATE, RDW_NOCHILDREN, RDW_NOERASE, RDW_UPDATENOW, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::Power::{
    RegisterSuspendResumeNotification, UnregisterSuspendResumeNotification, HPOWERNOTIFY,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetClientRect, GetPropW, GetWindow, GetWindowLongPtrW, GetWindowTextW,
    IsWindowVisible, IsZoomed, KillTimer, PostMessageW, RemovePropW, SendMessageW, SetPropW,
    SetWindowLongPtrW, SetWindowPos, DEVICE_NOTIFY_WINDOW_HANDLE, DI_NORMAL, GWL_STYLE, GW_CHILD,
    HTCAPTION, HTCLIENT, HTCLOSE, HTMAXBUTTON, HTMINBUTTON, HTTOP, HTTOPLEFT, HTTOPRIGHT,
    ICON_SMALL, NCCALCSIZE_PARAMS, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, SC_CLOSE,
    SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, SM_CXPADDEDBORDER, SM_CYSIZEFRAME, STYLESTRUCT,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WM_DPICHANGED,
    WM_ENDSESSION, WM_ERASEBKGND, WM_GETICON, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCDESTROY,
    WM_NCHITTEST, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_PAINT,
    WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_SETFOCUS, WM_SETTEXT, WM_SIZE, WM_STYLECHANGING,
    WM_SYSCOMMAND, WM_TIMER, WS_CLIPCHILDREN,
};

use crate::app::event::UserEvent;
use crate::platform::windows;

/// Bar height in logical pixels.
const BAR_HEIGHT: i32 = 32;
const BUTTON_WIDTH: i32 = 46;
const SUBCLASS_ID: usize = 0x5041_5254;
/// Undocumented UxTheme messages that paint classic non-client caption/frame chrome.
const WM_NCUAHDRAWCAPTION: u32 = 0x00AE;
const WM_NCUAHDRAWFRAME: u32 = 0x00AF;
/// Timer IDs owned by Parley's host event loop.
pub const TIMER_ID_BASE: usize = 0x5000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Button {
    None,
    Min,
    Max,
    Close,
}

struct Palette {
    bg: u32,
    fg: u32,
    dim: u32,
    hover: u32,
    press: u32,
    border: u32,
}
const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

const DARK: Palette = Palette {
    bg: rgb(0x11, 0x1B, 0x21),
    fg: rgb(0xE9, 0xED, 0xEF),
    dim: rgb(0x86, 0x96, 0xA0),
    hover: rgb(0x20, 0x2C, 0x33),
    press: rgb(0x2A, 0x39, 0x42),
    border: rgb(0x20, 0x2C, 0x33),
};
const LIGHT: Palette = Palette {
    bg: rgb(0xF0, 0xF2, 0xF5),
    fg: rgb(0x11, 0x1B, 0x21),
    dim: rgb(0x66, 0x77, 0x81),
    hover: rgb(0xE1, 0xE5, 0xE9),
    press: rgb(0xD1, 0xD7, 0xDB),
    border: rgb(0xD1, 0xD7, 0xDB),
};
const CLOSE_HOVER: u32 = rgb(0xC4, 0x2B, 0x1C);
const CLOSE_PRESS: u32 = rgb(0x9E, 0x24, 0x18);
const WHITE: u32 = rgb(0xFF, 0xFF, 0xFF);

struct State {
    dark: Cell<bool>,
    active: Cell<bool>,
    hover: Cell<Button>,
    pressed: Cell<Button>,
    tracking: Cell<bool>,
    font_dpi: Cell<u32>,
    title_font: Cell<HFONT>,
    glyph_font: Cell<HFONT>,
    window_id: WindowId,
    proxy: EventLoopProxy<UserEvent>,
    power_notify: Cell<HPOWERNOTIFY>,
}

fn palette(dark: bool) -> &'static Palette {
    if dark {
        &DARK
    } else {
        &LIGHT
    }
}

fn px(value: i32, dpi: u32) -> i32 {
    (value * dpi as i32 + 48) / 96
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Installs the bar (plus Win32 timer, power-resume, and shutdown hooks) on
/// `window`. Returns `false` if the window could not be subclassed.
pub fn install(
    window: &Window,
    initial_dark: bool,
    watch_power: bool,
    proxy: EventLoopProxy<UserEvent>,
) -> bool {
    let hwnd = window.hwnd() as HWND;
    let state = Box::into_raw(Box::new(State {
        dark: Cell::new(initial_dark),
        active: Cell::new(true),
        hover: Cell::new(Button::None),
        pressed: Cell::new(Button::None),
        tracking: Cell::new(false),
        font_dpi: Cell::new(0),
        title_font: Cell::new(null_mut()),
        glyph_font: Cell::new(null_mut()),
        window_id: window.id(),
        proxy,
        power_notify: Cell::new(0),
    }));
    unsafe {
        if SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, state as usize) == 0 {
            drop(Box::from_raw(state));
            return false;
        }
        SetPropW(hwnd, PROP.as_ptr(), state as _);
        if watch_power {
            let notify = RegisterSuspendResumeNotification(hwnd as _, DEVICE_NOTIFY_WINDOW_HANDLE);
            (*state).power_notify.set(notify);
        }
        // Prevent parent GDI erases/paints from drawing over the hosted WebView2 child.
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let clipped = enforce_clip_children(style);
        if clipped != style {
            SetWindowLongPtrW(hwnd, GWL_STYLE, clipped as isize);
        }
        apply_frame(hwnd, initial_dark);
        SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    true
}

/// Bar height in physical pixels, or 0 when the bar is not installed.
pub fn height(window: &Window) -> i32 {
    let hwnd = window.hwnd() as HWND;
    unsafe {
        if state_of(hwnd).is_some() {
            px(BAR_HEIGHT, GetDpiForWindow(hwnd))
        } else {
            0
        }
    }
}

/// Switches the bar between WhatsApp's dark and light colors.
pub fn set_theme(window: &Window, dark: bool) {
    let hwnd = window.hwnd() as HWND;
    unsafe {
        let Some(state) = state_of(hwnd) else { return };
        if state.dark.replace(dark) == dark {
            return;
        }
        apply_frame(hwnd, dark);
        invalidate_bar(hwnd);
    }
}

/// `GetWindowSubclass` is not exported by the comctl32 that loads without a
/// manifest, so the state pointer is also kept in a window property.
const PROP: [u16; 12] = [
    b'p' as u16,
    b'a' as u16,
    b'r' as u16,
    b'l' as u16,
    b'e' as u16,
    b'y' as u16,
    b'.' as u16,
    b'b' as u16,
    b'a' as u16,
    b'r' as u16,
    b'0' as u16,
    0,
];

unsafe fn state_of<'a>(hwnd: HWND) -> Option<&'a State> {
    unsafe {
        let data = GetPropW(hwnd, PROP.as_ptr());
        if data.is_null() {
            None
        } else {
            Some(&*(data as *const State))
        }
    }
}

/// Tints the 1px DWM border and the system menu to match the bar.
unsafe fn apply_frame(hwnd: HWND, dark: bool) {
    let border = palette(dark).border;
    let immersive = dark as u32;
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as _,
            &immersive as *const u32 as *const _,
            4,
        );
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR as _,
            &border as *const u32 as *const _,
            4,
        );
    }
}

fn button_rect(width: i32, dpi: u32, bar: i32, button: Button) -> RECT {
    let slot = match button {
        Button::Close => 1,
        Button::Max => 2,
        Button::Min => 3,
        Button::None => 0,
    };
    let w = px(BUTTON_WIDTH, dpi);
    RECT {
        left: width - w * slot,
        top: 0,
        right: width - w * (slot - 1),
        bottom: bar,
    }
}

fn button_at(x: i32, width: i32, dpi: u32) -> Button {
    let w = px(BUTTON_WIDTH, dpi);
    if x >= width - w {
        Button::Close
    } else if x >= width - w * 2 {
        Button::Max
    } else if x >= width - w * 3 {
        Button::Min
    } else {
        Button::None
    }
}

fn button_from_hit(hit: usize) -> Button {
    match hit as u32 {
        HTMINBUTTON => Button::Min,
        HTMAXBUTTON => Button::Max,
        HTCLOSE => Button::Close,
        _ => Button::None,
    }
}

unsafe fn client_width(hwnd: HWND) -> i32 {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe { GetClientRect(hwnd, &mut rect) };
    rect.right
}

unsafe fn invalidate_bar(hwnd: HWND) {
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        let rect = RECT {
            left: 0,
            top: 0,
            right: client_width(hwnd),
            bottom: px(BAR_HEIGHT, dpi),
        };
        InvalidateRect(hwnd, &rect, 0);
    }
}

/// Repaints only the titlebar strip synchronously when visible (no background
/// erase, no child invalidation), so any non-client caption draw triggered by
/// `DefWindowProc(WM_SETTEXT)` is overwritten in the same message tick.
unsafe fn redraw_bar_now(hwnd: HWND) {
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            invalidate_bar(hwnd);
            return;
        }
        let dpi = GetDpiForWindow(hwnd);
        let rect = RECT {
            left: 0,
            top: 0,
            right: client_width(hwnd),
            bottom: px(BAR_HEIGHT, dpi),
        };
        RedrawWindow(
            hwnd,
            &rect,
            null_mut(),
            RDW_INVALIDATE | RDW_NOERASE | RDW_UPDATENOW | RDW_NOCHILDREN,
        );
    }
}

unsafe fn invalidate_button(hwnd: HWND, button: Button) {
    if button == Button::None {
        return;
    }
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        let rect = button_rect(client_width(hwnd), dpi, px(BAR_HEIGHT, dpi), button);
        InvalidateRect(hwnd, &rect, 0);
    }
}

unsafe fn set_hover(hwnd: HWND, state: &State, next: Button) {
    let previous = state.hover.replace(next);
    if previous != next {
        unsafe {
            invalidate_button(hwnd, previous);
            invalidate_button(hwnd, next);
        }
    }
}

unsafe fn set_pressed(hwnd: HWND, state: &State, next: Button) {
    let previous = state.pressed.replace(next);
    if previous != next {
        unsafe {
            invalidate_button(hwnd, previous);
            invalidate_button(hwnd, next);
        }
    }
}

unsafe fn frame_thickness(hwnd: HWND) -> i32 {
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

unsafe fn hit_test(hwnd: HWND, lparam: LPARAM) -> Option<LRESULT> {
    unsafe {
        let mut point = POINT {
            x: (lparam & 0xFFFF) as i16 as i32,
            y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
        };
        ScreenToClient(hwnd, &mut point);
        let dpi = GetDpiForWindow(hwnd);
        let bar = px(BAR_HEIGHT, dpi);
        if point.y < 0 || point.y >= bar {
            return Some(HTCLIENT as LRESULT);
        }
        let width = client_width(hwnd);
        if IsZoomed(hwnd) == 0 {
            let edge = GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi);
            if point.y < edge {
                let hit = if point.x < edge * 2 {
                    HTTOPLEFT
                } else if point.x >= width - edge * 2 {
                    HTTOPRIGHT
                } else {
                    HTTOP
                };
                return Some(hit as LRESULT);
            }
        }
        let hit = match button_at(point.x, width, dpi) {
            Button::Min => HTMINBUTTON,
            Button::Max => HTMAXBUTTON,
            Button::Close => HTCLOSE,
            Button::None => HTCAPTION,
        };
        Some(hit as LRESULT)
    }
}

unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    let state = unsafe { &*(data as *const State) };
    unsafe {
        match msg {
            WM_NCCALCSIZE if wparam != 0 => {
                let params = lparam as *mut NCCALCSIZE_PARAMS;
                let top = (*params).rgrc[0].top;
                let result = DefSubclassProc(hwnd, msg, wparam, lparam);
                if result == 0 {
                    // Keep the side and bottom frame, give the caption to the client.
                    // A maximized window overhangs the monitor by one frame.
                    (*params).rgrc[0].top = if IsZoomed(hwnd) != 0 {
                        top + frame_thickness(hwnd)
                    } else {
                        top
                    };
                }
                return result;
            }
            WM_NCHITTEST => {
                let hit = DefSubclassProc(hwnd, msg, wparam, lparam);
                if hit == HTCLIENT as LRESULT || hit == HTCAPTION as LRESULT {
                    if let Some(own) = hit_test(hwnd, lparam) {
                        return own;
                    }
                }
                return hit;
            }
            WM_NCMOUSEMOVE => {
                set_hover(hwnd, state, button_from_hit(wparam));
                if !state.tracking.get() {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE | TME_NONCLIENT,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    if TrackMouseEvent(&mut track) != 0 {
                        state.tracking.set(true);
                    }
                }
            }
            WM_NCMOUSELEAVE => {
                state.tracking.set(false);
                set_hover(hwnd, state, Button::None);
                set_pressed(hwnd, state, Button::None);
            }
            WM_NCLBUTTONDOWN => {
                let button = button_from_hit(wparam);
                if button != Button::None {
                    set_pressed(hwnd, state, button);
                    return 0;
                }
            }
            WM_NCLBUTTONUP => {
                let button = button_from_hit(wparam);
                if button != Button::None {
                    let armed = state.pressed.get() == button;
                    set_pressed(hwnd, state, Button::None);
                    if armed {
                        let command = match button {
                            Button::Min => SC_MINIMIZE,
                            Button::Max if IsZoomed(hwnd) != 0 => SC_RESTORE,
                            Button::Max => SC_MAXIMIZE,
                            _ => SC_CLOSE,
                        };
                        PostMessageW(hwnd, WM_SYSCOMMAND, command as WPARAM, 0);
                    }
                    return 0;
                }
            }
            WM_NCACTIVATE => {
                state.active.set(wparam != 0);
                invalidate_bar(hwnd);
                // lparam -1 stops Windows from painting its own caption.
                return DefSubclassProc(hwnd, msg, wparam, -1);
            }
            WM_NCUAHDRAWCAPTION | WM_NCUAHDRAWFRAME => {
                return 0;
            }
            WM_STYLECHANGING if wparam == GWL_STYLE as WPARAM => {
                // Keep WS_CLIPCHILDREN intact even when tao reapplies GWL_STYLE
                // (e.g. maximize/restore/visibility transitions).
                let styles = lparam as *mut STYLESTRUCT;
                if !styles.is_null() {
                    (*styles).styleNew = enforce_clip_children((*styles).styleNew);
                }
            }
            WM_SETTEXT => {
                // Never toggle `WS_VISIBLE` here: flipping it via `SetWindowLongPtrW`
                // makes DWM and the hosted WebView2 surface flicker/flash on every
                // title update (e.g. unread-count changes on incoming messages).
                let result = DefSubclassProc(hwnd, msg, wparam, lparam);
                redraw_bar_now(hwnd);
                return result;
            }
            WM_SIZE | WM_DPICHANGED => {
                invalidate_bar(hwnd);
            }
            WM_SETFOCUS => {
                let child = GetWindow(hwnd, GW_CHILD);
                if !child.is_null() {
                    SetFocus(child);
                    return 0;
                }
            }
            WM_ERASEBKGND => {
                let mut rect = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                GetClientRect(hwnd, &mut rect);
                let brush = CreateSolidBrush(palette(state.dark.get()).bg);
                FillRect(wparam as HDC, &rect, brush);
                DeleteObject(brush);
                return 1;
            }
            WM_PAINT => {
                paint(hwnd, state);
                return 0;
            }
            WM_TIMER if wparam >= TIMER_ID_BASE => {
                KillTimer(hwnd, wparam);
                let _ = state.proxy.send_event(UserEvent::Timer {
                    id: state.window_id,
                    timer_id: wparam,
                });
                return 0;
            }
            WM_POWERBROADCAST => {
                if wparam == PBT_APMRESUMEAUTOMATIC as WPARAM
                    || wparam == PBT_APMRESUMESUSPEND as WPARAM
                {
                    let _ = state.proxy.send_event(UserEvent::PowerResume);
                }
            }
            WM_QUERYENDSESSION => {
                windows::set_shutting_down(true);
            }
            WM_ENDSESSION => {
                if wparam == 0 {
                    windows::set_shutting_down(false);
                }
            }
            WM_NCDESTROY => {
                let notify = state.power_notify.replace(0);
                if notify != 0 {
                    UnregisterSuspendResumeNotification(notify);
                }
                RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID);
                RemovePropW(hwnd, PROP.as_ptr());
                DeleteObject(state.title_font.get());
                DeleteObject(state.glyph_font.get());
                drop(Box::from_raw(data as *mut State));
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }
}

unsafe fn ensure_fonts(state: &State, dpi: u32) {
    if state.font_dpi.get() == dpi && !state.title_font.get().is_null() {
        return;
    }
    unsafe {
        DeleteObject(state.title_font.get());
        DeleteObject(state.glyph_font.get());
        let make = |height: i32, face: &str| {
            CreateFontW(
                -height,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                1,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                wide(face).as_ptr(),
            )
        };
        state.title_font.set(make(px(12, dpi), "Segoe UI"));
        state.glyph_font.set(make(px(10, dpi), "Segoe MDL2 Assets"));
        state.font_dpi.set(dpi);
    }
}

unsafe fn paint(hwnd: HWND, state: &State) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        let dpi = GetDpiForWindow(hwnd);
        let bar = px(BAR_HEIGHT, dpi);
        let clip = RECT {
            left: ps.rcPaint.left,
            top: ps.rcPaint.top,
            right: ps.rcPaint.right,
            bottom: ps.rcPaint.bottom.min(bar),
        };
        if clip.right > clip.left && clip.bottom > clip.top {
            ensure_fonts(state, dpi);
            let width = client_width(hwnd);
            draw_bar(hwnd, state, hdc, &clip, width, bar, dpi);
        }
        EndPaint(hwnd, &ps);
    }
}

unsafe fn draw_bar(
    hwnd: HWND,
    state: &State,
    hdc: HDC,
    clip: &RECT,
    width: i32,
    bar: i32,
    dpi: u32,
) {
    unsafe {
        let pal = palette(state.dark.get());
        let w = clip.right - clip.left;
        let h = clip.bottom - clip.top;
        let mem = CreateCompatibleDC(hdc);
        let bitmap = CreateCompatibleBitmap(hdc, w, h);
        let previous = SelectObject(mem, bitmap);
        SetViewportOrgEx(mem, -clip.left, -clip.top, null_mut());
        SetBkMode(mem, TRANSPARENT as i32);

        let brush = CreateSolidBrush(pal.bg);
        FillRect(mem, clip, brush);
        DeleteObject(brush);

        let margin = px(12, dpi);
        let icon = px(16, dpi);
        let hicon = SendMessageW(hwnd, WM_GETICON, ICON_SMALL as WPARAM, 0);
        if hicon != 0 {
            DrawIconEx(
                mem,
                margin,
                (bar - icon) / 2,
                hicon as _,
                icon,
                icon,
                0,
                null_mut(),
                DI_NORMAL,
            );
        }

        let mut title = [0u16; 256];
        let len = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
        let mut rect = RECT {
            left: margin + icon + px(10, dpi),
            top: 0,
            right: width - px(BUTTON_WIDTH, dpi) * 3 - px(8, dpi),
            bottom: bar,
        };
        if len > 0 && rect.right > rect.left {
            SelectObject(mem, state.title_font.get());
            SetTextColor(mem, if state.active.get() { pal.fg } else { pal.dim });
            DrawTextW(
                mem,
                title.as_ptr(),
                len,
                &mut rect,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }

        SelectObject(mem, state.glyph_font.get());
        for button in [Button::Min, Button::Max, Button::Close] {
            let mut cell = button_rect(width, dpi, bar, button);
            if cell.right <= clip.left || cell.left >= clip.right {
                continue;
            }
            let pressed = state.pressed.get() == button;
            let hovered = state.hover.get() == button;
            let mut color = if state.active.get() { pal.fg } else { pal.dim };
            let fill = match (button == Button::Close, pressed, hovered) {
                (true, true, _) => Some(CLOSE_PRESS),
                (true, false, true) => Some(CLOSE_HOVER),
                (false, true, _) => Some(pal.press),
                (false, false, true) => Some(pal.hover),
                _ => None,
            };
            if let Some(fill) = fill {
                let brush = CreateSolidBrush(fill);
                FillRect(mem, &cell, brush);
                DeleteObject(brush);
                if button == Button::Close {
                    color = WHITE;
                }
            }
            let glyph: u16 = match button {
                Button::Min => 0xE921,
                Button::Max if IsZoomed(hwnd) != 0 => 0xE923,
                Button::Max => 0xE922,
                _ => 0xE8BB,
            };
            SetTextColor(mem, color);
            DrawTextW(
                mem,
                &glyph,
                1,
                &mut cell,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
            );
        }

        BitBlt(
            hdc, clip.left, clip.top, w, h, mem, clip.left, clip.top, SRCCOPY,
        );
        SelectObject(mem, previous);
        DeleteObject(bitmap);
        DeleteDC(mem);
    }
}

fn enforce_clip_children(style: u32) -> u32 {
    style | WS_CLIPCHILDREN
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uah_messages_match_windows_constants() {
        assert_eq!(WM_NCUAHDRAWCAPTION, 0x00AE);
        assert_eq!(WM_NCUAHDRAWFRAME, 0x00AF);
    }

    #[test]
    fn enforce_clip_children_preserves_existing_bits_and_sets_clip_children() {
        let base = 0x00CF_0000u32;
        let updated = enforce_clip_children(base);
        assert_eq!(updated & base, base);
        assert_ne!(updated & WS_CLIPCHILDREN, 0);
        assert_eq!(enforce_clip_children(updated), updated);
    }
}
