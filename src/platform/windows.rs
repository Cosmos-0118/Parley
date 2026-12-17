use std::collections::{HashSet, VecDeque};
use std::net::ToSocketAddrs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use tao::platform::windows::WindowExtWindows;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, INVALID_HANDLE_VALUE, RECT,
};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::ProcessStatus::{
    EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, CreateEventW, CreateMutexW, GetCurrentThreadId, OpenEventW, OpenProcess,
    ProcessMemoryPriority, SetEvent, SetProcessInformation, WaitForSingleObject,
    EVENT_MODIFY_STATE, INFINITE, MEMORY_PRIORITY_INFORMATION, MEMORY_PRIORITY_LOW,
    MEMORY_PRIORITY_NORMAL, PROCESS_QUERY_INFORMATION, PROCESS_SET_INFORMATION, PROCESS_SET_QUOTA,
    PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::Shell::{SetCurrentProcessExplicitAppUserModelID, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FlashWindowEx, GetForegroundWindow, GetWindowThreadProcessId,
    IsChild, KillTimer, MessageBoxW, SetForegroundWindow, SetTimer, ShowWindow, FLASHWINFO,
    FLASHW_ALL, FLASHW_TIMERNOFG, MB_ICONERROR, MB_OK, SW_SHOW, SW_SHOWNORMAL,
};

const MUTEX_NAME: &str = "Local\\Parley.SingleInstance";
const EVENT_NAME: &str = "Local\\Parley.Activate";

static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

pub fn set_shutting_down(value: bool) {
    SHUTTING_DOWN.store(value, Ordering::SeqCst);
}

pub fn is_shutting_down() -> bool {
    SHUTTING_DOWN.load(Ordering::SeqCst)
}

pub struct InstanceLock {
    // Raw handles stored as usize so the watcher thread can own them.
    mutex: usize,
    activate: usize,
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        unsafe {
            if self.activate != 0 {
                CloseHandle(self.activate as HANDLE);
            }
            if self.mutex != 0 {
                CloseHandle(self.mutex as HANDLE);
            }
        }
    }
}

pub enum Instance {
    Primary(InstanceLock),
    Secondary,
}

/// Non-inheritable Windows Job Object that owns ONLY WebView2 browser/child
/// processes (never `parley.exe` itself, so `ShellExecuteW` external browsers
/// and editors never inherit the job and are never killed when Parley exits).
#[derive(Clone, Copy)]
pub struct WebViewJob(usize);

impl WebViewJob {
    pub fn create() -> Option<Self> {
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(job);
                return None;
            }
            Some(Self(job as usize))
        }
    }

    pub fn assign_pid(&self, pid: u32) {
        if self.0 == 0 || pid == 0 {
            return;
        }
        unsafe {
            let handle = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if !handle.is_null() {
                let _ = AssignProcessToJobObject(self.0 as HANDLE, handle);
                CloseHandle(handle);
            }
        }
    }

    /// Captures `root_pid` and any already-spawned descendants (e.g. crashpad /
    /// GPU / network helpers created before the first `AssignProcessToJobObject`).
    pub fn assign_tree(&self, root_pid: u32) {
        if self.0 == 0 || root_pid == 0 {
            return;
        }
        self.assign_pid(root_pid);
        for pid in descendant_pids(root_pid) {
            self.assign_pid(pid);
        }
    }

    pub fn close(self) {
        if self.0 != 0 {
            unsafe { CloseHandle(self.0 as HANDLE) };
        }
    }
}

pub fn claim() -> Result<Instance, String> {
    let mutex_name = wide(MUTEX_NAME);
    let mutex = unsafe { CreateMutexW(std::ptr::null(), 1, mutex_name.as_ptr()) };
    let created = unsafe { GetLastError() };
    if mutex.is_null() {
        return Err("could not create the single-instance lock".into());
    }
    if created == ERROR_ALREADY_EXISTS {
        unsafe { CloseHandle(mutex) };
        signal_running_instance();
        return Ok(Instance::Secondary);
    }
    let event_name = wide(EVENT_NAME);
    let activate = unsafe { CreateEventW(std::ptr::null(), 0, 0, event_name.as_ptr()) };
    Ok(Instance::Primary(InstanceLock {
        mutex: mutex as usize,
        activate: activate as usize,
    }))
}

pub fn watch_activate(lock: &InstanceLock, wake: impl Fn() + Send + 'static) {
    let handle = lock.activate;
    if handle == 0 {
        return;
    }
    thread::spawn(move || loop {
        let status = unsafe { WaitForSingleObject(handle as HANDLE, INFINITE) };
        if status != 0 {
            break;
        }
        wake();
    });
}

fn signal_running_instance() {
    allow_foreground_from_anyone();
    let name = wide(EVENT_NAME);
    for _ in 0..40 {
        let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
        if !handle.is_null() {
            unsafe {
                SetEvent(handle);
                CloseHandle(handle);
            }
            return;
        }
        thread::sleep(Duration::from_millis(25));
    }
}

const APP_ID: &str = "Parley.WhatsAppWeb";
const APP_LOGO: &[u8] = include_bytes!("../../assets/logo.png");

pub fn set_app_id() {
    let name = wide(APP_ID);
    unsafe { SetCurrentProcessExplicitAppUserModelID(name.as_ptr()) };
    register_toast_identity();
}

/// Windows draws the toast header logo/name from the AUMID registration; without
/// it, notifications show only the web origin and no app icon.
fn register_toast_identity() {
    let dir = crate::paths::root();
    let logo = dir.join("toast-logo.png");
    let stale = std::fs::metadata(&logo).map_or(true, |m| m.len() != APP_LOGO.len() as u64);
    if stale && (std::fs::create_dir_all(&dir).is_err() || std::fs::write(&logo, APP_LOGO).is_err())
    {
        return;
    }
    let key = wide(&format!("Software\\Classes\\AppUserModelId\\{APP_ID}"));
    let mut hkey: HKEY = std::ptr::null_mut();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut hkey,
            std::ptr::null_mut(),
        )
    };
    if status != 0 {
        return;
    }
    let set = |name: &str, value: &str| {
        let name = wide(name);
        let value = wide(value);
        unsafe {
            RegSetValueExW(
                hkey,
                name.as_ptr(),
                0,
                REG_SZ,
                value.as_ptr() as *const u8,
                (value.len() * 2) as u32,
            )
        };
    };
    set("DisplayName", "Parley");
    set("IconUri", &logo.to_string_lossy());
    set("IconBackgroundColor", "00000000");
    unsafe { RegCloseKey(hkey) };
}

pub fn error_box(message: &str) {
    let title = wide("Parley");
    let body = wide(message);
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            body.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub fn open_url(url: &str) -> bool {
    let verb = wide("open");
    let target = wide(url);
    let code = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    code as isize > 32
}

pub fn is_foreground(window: &tao::window::Window) -> bool {
    let hwnd = window.hwnd() as HWND;
    unsafe {
        let fg = GetForegroundWindow();
        !fg.is_null() && (fg == hwnd || IsChild(hwnd, fg) != 0)
    }
}

pub fn foreground(window: &tao::window::Window) {
    let hwnd = window.hwnd() as HWND;
    unsafe {
        let foreground = GetForegroundWindow();
        let mut _pid = 0u32;
        let their_thread = GetWindowThreadProcessId(foreground, &mut _pid);
        let our_thread = GetCurrentThreadId();
        let attached = their_thread != 0
            && their_thread != our_thread
            && AttachThreadInput(their_thread, our_thread, 1) != 0;
        ShowWindow(hwnd, SW_SHOW);
        let brought = SetForegroundWindow(hwnd) != 0;
        if attached {
            AttachThreadInput(their_thread, our_thread, 0);
        }
        if !brought {
            let flash = FLASHWINFO {
                cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
                hwnd,
                dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
                uCount: 4,
                dwTimeout: 0,
            };
            FlashWindowEx(&flash);
        }
    }
}

/// A second launch is a user gesture in *that* process. Hand the foreground
/// right to us before it signals, so the running instance may focus itself.
pub fn allow_foreground_from_anyone() {
    unsafe { AllowSetForegroundWindow(0xFFFF_FFFFu32) };
}

/// Clamp a persisted outer rectangle onto the nearest monitor's work area so
/// unplugging an external display never leaves Parley stranded off-screen.
pub fn clamp_window_rect(x: i32, y: i32, width: u32, height: u32) -> (i32, i32, u32, u32) {
    let w = width.max(420) as i32;
    let h = height.max(560) as i32;
    let rect = RECT {
        left: x,
        top: y,
        right: x.saturating_add(w),
        bottom: y.saturating_add(h),
    };
    unsafe {
        let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST);
        if monitor.is_null() {
            return (x, y, w as u32, h as u32);
        }
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return (x, y, w as u32, h as u32);
        }
        let work = info.rcWork;
        let max_w = (work.right - work.left).max(420);
        let max_h = (work.bottom - work.top).max(560);
        let cw = w.min(max_w);
        let ch = h.min(max_h);
        let cx = x.clamp(work.left, work.right - cw);
        let cy = y.clamp(work.top, work.bottom - ch);
        (cx, cy, cw as u32, ch as u32)
    }
}

pub fn set_timer(window: &tao::window::Window, timer_id: usize, ms: u32) {
    let hwnd = window.hwnd() as HWND;
    unsafe {
        SetTimer(hwnd, timer_id, ms.max(10), None);
    }
}

pub fn kill_timer(window: &tao::window::Window, timer_id: usize) {
    let hwnd = window.hwnd() as HWND;
    unsafe {
        KillTimer(hwnd, timer_id);
    }
}

/// Trim working sets for ONLY the specific isolated renderer PIDs passed in.
pub fn trim_pids(pids: &[u32]) {
    unsafe {
        for &pid in pids {
            if pid == 0 {
                continue;
            }
            let handle = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA, 0, pid);
            if !handle.is_null() {
                EmptyWorkingSet(handle);
                CloseHandle(handle);
            }
        }
    }
}

/// Windows memory-manager priority for a hidden/asleep renderer: its standby
/// pages are repurposed first. Unlike EcoQoS this never throttles CPU or timers.
pub const MEMORY_PRIORITY_SLEEPING: u32 = MEMORY_PRIORITY_LOW;
/// Default priority, restored on wake.
pub const MEMORY_PRIORITY_AWAKE: u32 = MEMORY_PRIORITY_NORMAL;

/// Sets `ProcessMemoryPriority` for ONLY the given renderer PIDs (best effort).
pub fn set_memory_priority(pids: &[u32], priority: u32) {
    let info = MEMORY_PRIORITY_INFORMATION {
        MemoryPriority: priority,
    };
    unsafe {
        for &pid in pids {
            if pid == 0 {
                continue;
            }
            let handle = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
            if !handle.is_null() {
                SetProcessInformation(
                    handle,
                    ProcessMemoryPriority,
                    &info as *const MEMORY_PRIORITY_INFORMATION as *const _,
                    std::mem::size_of::<MEMORY_PRIORITY_INFORMATION>() as u32,
                );
                CloseHandle(handle);
            }
        }
    }
}

/// Working set and private commit of one process, in whole MiB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessMemory {
    pub working_set_mb: u64,
    pub private_mb: u64,
}

/// Reads a process's memory counters; `None` if it is gone or inaccessible.
pub fn process_memory(pid: u32) -> Option<ProcessMemory> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut counters: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = K32GetProcessMemoryInfo(
            handle,
            &mut counters as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            counters.cb,
        );
        CloseHandle(handle);
        (ok != 0).then_some(ProcessMemory {
            working_set_mb: (counters.WorkingSetSize >> 20) as u64,
            private_mb: (counters.PrivateUsage >> 20) as u64,
        })
    }
}

/// Warm the Windows DNS resolver cache in parallel while WebView2 cold-starts.
pub fn prewarm_dns() {
    thread::spawn(|| {
        for host in [
            ("web.whatsapp.com", 443),
            ("static.whatsapp.net", 443),
            ("mmg.whatsapp.net", 443),
            ("g.whatsapp.net", 443),
        ] {
            let _ = host.to_socket_addrs();
        }
    });
}

fn descendant_pids(root_pid: u32) -> Vec<u32> {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Vec::new();
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut edges = Vec::new();
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                edges.push((entry.th32ProcessID, entry.th32ParentProcessID));
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);

        let mut seen: HashSet<u32> = HashSet::new();
        let mut queue = VecDeque::from([root_pid]);
        let mut out = Vec::new();
        while let Some(parent) = queue.pop_front() {
            for &(pid, ppid) in &edges {
                if ppid == parent && pid != root_pid && seen.insert(pid) {
                    out.push(pid);
                    queue.push_back(pid);
                }
            }
        }
        out
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}
