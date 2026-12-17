use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::app::event::UserEvent;
use crate::config::{Config, ParsedProxy, WHATSAPP_URL};
use crate::logging;
use crate::paths;
use crate::platform::windows::{self as win, WebViewJob};
use tao::event_loop::EventLoopProxy;
use tao::window::WindowId;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2Controller2,
    ICoreWebView2Controller3, ICoreWebView2Environment, ICoreWebView2Environment13,
    ICoreWebView2Environment5, ICoreWebView2Environment8, ICoreWebView2EnvironmentOptions,
    ICoreWebView2FrameInfo2, ICoreWebView2Profile4, ICoreWebView2Profile6, ICoreWebView2Settings3,
    ICoreWebView2Settings4, ICoreWebView2Settings5, ICoreWebView2Settings6, ICoreWebView2Settings8,
    ICoreWebView2_13, ICoreWebView2_20, ICoreWebView2_24, ICoreWebView2_8,
    COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS, COREWEBVIEW2_COLOR,
    COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC, COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS,
    COREWEBVIEW2_PERMISSION_STATE_ALLOW, COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
    COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT, COREWEBVIEW2_PROCESS_KIND_RENDERER,
    COREWEBVIEW2_SCROLLBAR_STYLE_FLUENT_OVERLAY,
};
use webview2_com::{
    BrowserProcessExitedEventHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2EnvironmentCompletedHandler, GetProcessExtendedInfosCompletedHandler,
    IsDocumentPlayingAudioChangedEventHandler, NotificationCloseRequestedEventHandler,
    NotificationReceivedEventHandler, ProcessFailedEventHandler, ProcessInfosChangedEventHandler,
    SetPermissionStateCompletedHandler,
};
use windows::core::{Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::System::Com::CoTaskMemFree;
use wry::WebViewExtWindows;
pub struct EnvPool {
    shared: HashMap<String, ICoreWebView2Environment>,
    job: Option<WebViewJob>,
}

pub struct ResolvedEnv {
    pub environment: ICoreWebView2Environment,
    pub env_key: String,
    pub profile_name: Option<String>,
    pub profile_dir: PathBuf,
}

impl EnvPool {
    pub fn new() -> Self {
        let job = WebViewJob::create();
        if job.is_none() {
            logging::log("webview job object unavailable; continuing without it");
        }
        Self {
            shared: HashMap::new(),
            job,
        }
    }

    pub fn job(&self) -> Option<WebViewJob> {
        self.job
    }

    pub fn invalidate(&mut self, env_key: &str) {
        self.shared.remove(env_key);
    }

    /// Resolves a WebView2 environment for `account_id`.
    ///
    /// * Single-account setups and accounts that already have a legacy
    ///   `profiles/<id>/EBWebView` folder keep their own User Data Folder so
    ///   existing DPAPI cookie encryption keys (`Local State`) stay intact.
    /// * Fresh multi-account setups sharing the same proxy reuse ONE
    ///   `ICoreWebView2Environment` with distinct `ProfileName` values, saving
    ///   ~150-250 MB of duplicated browser/GPU/network process overhead per
    ///   extra account.
    pub fn resolve(
        &mut self,
        account_id: &str,
        proxy: &Option<ParsedProxy>,
        config: &Config,
        total_accounts: usize,
        event_proxy: EventLoopProxy<UserEvent>,
    ) -> Result<ResolvedEnv, String> {
        let legacy_dir = paths::profile_dir(account_id);
        let has_legacy_data = legacy_dir.join("EBWebView").exists();
        let use_shared = total_accounts > 1 && !has_legacy_data;

        if use_shared {
            let proxy_key = ParsedProxy::env_key(proxy);
            let env_key = format!("shared:{proxy_key}");
            let udf_dir = paths::shared_env_dir(&proxy_key);
            std::fs::create_dir_all(&udf_dir).map_err(|err| err.to_string())?;
            let environment = if let Some(existing) = self.shared.get(&env_key) {
                existing.clone()
            } else {
                let args =
                    super::session::browser_args(proxy, config.max_js_heap_mb, total_accounts);
                let created = create_environment(&udf_dir, &args, &env_key, self.job, event_proxy)?;
                self.shared.insert(env_key.clone(), created.clone());
                created
            };
            Ok(ResolvedEnv {
                environment,
                env_key,
                profile_name: Some(account_id.to_string()),
                profile_dir: udf_dir,
            })
        } else {
            std::fs::create_dir_all(&legacy_dir).map_err(|err| err.to_string())?;
            let env_key = format!("account:{account_id}");
            let args = super::session::browser_args(proxy, config.max_js_heap_mb, total_accounts);
            let environment =
                create_environment(&legacy_dir, &args, &env_key, self.job, event_proxy)?;
            Ok(ResolvedEnv {
                environment,
                env_key,
                profile_name: None,
                profile_dir: legacy_dir,
            })
        }
    }

    pub fn close(self) {
        drop(self.shared);
        if let Some(job) = self.job {
            job.close();
        }
    }
}

/// `HRESULT_FROM_WIN32(ERROR_BUSY)`: the exclusive user-data-folder lock is still held.
const HRESULT_ERROR_BUSY: u32 = 0x8007_00AA;
const ENV_BUSY_RETRIES: u32 = 5;
const ENV_BUSY_RETRY_MS: u64 = 250;

fn is_udf_busy(err: &webview2_com::Error) -> bool {
    matches!(err, webview2_com::Error::WindowsError(e) if e.code().0 as u32 == HRESULT_ERROR_BUSY)
}

fn create_environment(
    udf_dir: &std::path::Path,
    browser_args: &str,
    env_key: &str,
    job: Option<WebViewJob>,
    proxy: EventLoopProxy<UserEvent>,
) -> Result<ICoreWebView2Environment, String> {
    purge_stale_telemetry(udf_dir);
    let options = CoreWebView2EnvironmentOptions::default();
    unsafe {
        options.set_additional_browser_arguments(browser_args.to_string());
        options.set_exclusive_user_data_folder_access(true);
        options.set_is_custom_crash_reporting_enabled(true);
        options.set_enable_tracking_prevention(false);
        options.set_allow_single_sign_on_using_os_primary_account(false);
        options.set_are_browser_extensions_enabled(false);
        options.set_scroll_bar_style(COREWEBVIEW2_SCROLLBAR_STYLE_FLUENT_OVERLAY);
    }
    let com_options: ICoreWebView2EnvironmentOptions = options.into();
    let udf = HSTRING::from(udf_dir.as_os_str());
    let result: Rc<RefCell<Option<ICoreWebView2Environment>>> = Rc::new(RefCell::new(None));
    let mut attempt = 1;
    loop {
        let result_cb = Rc::clone(&result);
        let udf = udf.clone();
        let com_options = com_options.clone();
        let outcome = CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe {
                CreateCoreWebView2EnvironmentWithOptions(
                    PCWSTR::null(),
                    &udf,
                    &com_options,
                    &handler,
                )
                .map_err(Into::into)
            }),
            Box::new(move |err, env| {
                err?;
                let env = env.ok_or_else(|| {
                    windows::core::Error::from(windows::Win32::Foundation::E_POINTER)
                })?;
                *result_cb.borrow_mut() = Some(env);
                Ok(())
            }),
        );
        match outcome {
            Ok(()) => break,
            Err(err) if is_udf_busy(&err) && attempt <= ENV_BUSY_RETRIES => {
                // A just-quit instance's msedgewebview2.exe may still hold the
                // exclusive user-data-folder lock for a moment.
                logging::log(&format!(
                    "WebView2 user data folder busy ({env_key}); retry {attempt}/{ENV_BUSY_RETRIES}"
                ));
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(ENV_BUSY_RETRY_MS));
            }
            Err(err) => {
                return Err(format!(
                    "WebView2 environment failed: {err}\n\nWebView2 runtime: {}",
                    crate::WEBVIEW2_BOOTSTRAP
                ));
            }
        }
    }

    let env = result
        .borrow_mut()
        .take()
        .ok_or_else(|| "WebView2 environment missing after init".to_string())?;
    attach_environment_handlers(&env, env_key.to_string(), job, proxy);
    Ok(env)
}

fn attach_environment_handlers(
    env: &ICoreWebView2Environment,
    env_key: String,
    job: Option<WebViewJob>,
    proxy: EventLoopProxy<UserEvent>,
) {
    if let Ok(env5) = env.cast::<ICoreWebView2Environment5>() {
        let key = env_key.clone();
        let handler = BrowserProcessExitedEventHandler::create(Box::new(move |_sender, _args| {
            if !win::is_shutting_down() {
                let _ = proxy.send_event(UserEvent::BrowserExited {
                    env_key: key.clone(),
                });
            }
            Ok(())
        }));
        let mut token = 0i64;
        let _ = unsafe { env5.add_BrowserProcessExited(&handler, &mut token) };
    }

    if let (Some(job), Ok(env8)) = (job, env.cast::<ICoreWebView2Environment8>()) {
        assign_env_processes(&env8, job);
        let env8_cb = env8.clone();
        let handler = ProcessInfosChangedEventHandler::create(Box::new(move |_sender, _args| {
            assign_env_processes(&env8_cb, job);
            Ok(())
        }));
        let mut token = 0i64;
        let _ = unsafe { env8.add_ProcessInfosChanged(&handler, &mut token) };
    }
}

pub fn assign_env_processes(env8: &ICoreWebView2Environment8, job: WebViewJob) {
    let Ok(list) = (unsafe { env8.GetProcessInfos() }) else {
        return;
    };
    let mut count = 0u32;
    if unsafe { list.Count(&mut count) }.is_err() {
        return;
    }
    for i in 0..count {
        if let Ok(info) = unsafe { list.GetValueAtIndex(i) } {
            let mut pid = 0i32;
            if unsafe { info.ProcessId(&mut pid) }.is_ok() && pid > 0 {
                job.assign_pid(pid as u32);
            }
        }
    }
}

/// Applies native `ICoreWebView2Settings*`, controller pixel mode, background
/// color, preferred color scheme, Job Object process binding, audio playback
/// tracking, and `ProcessFailed` recovery hooks — all BEFORE first navigation.
pub fn configure_webview(
    webview: &wry::WebView,
    window_id: WindowId,
    initial_dark: bool,
    job: Option<WebViewJob>,
    proxy: EventLoopProxy<UserEvent>,
) {
    let core = webview.webview();
    let controller = webview.controller();
    let env = webview.environment();

    unsafe {
        if let Ok(settings) = core.Settings() {
            let _ = settings.SetIsStatusBarEnabled(false);
            let _ = settings.SetAreDefaultScriptDialogsEnabled(false);
            let _ = settings.SetAreDevToolsEnabled(cfg!(debug_assertions));
            if let Ok(s3) = settings.cast::<ICoreWebView2Settings3>() {
                let _ = s3.SetAreBrowserAcceleratorKeysEnabled(false);
            }
            if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
                let _ = s4.SetIsGeneralAutofillEnabled(false);
                let _ = s4.SetIsPasswordAutosaveEnabled(false);
                let _ = s4.SetAreHostObjectsAllowed(false);
            }
            // Profile-level twins of the autofill/password switches, so stored
            // form data is never read or written even if page settings change.
            if let Ok(profile) = core
                .cast::<ICoreWebView2_13>()
                .and_then(|wv13| wv13.Profile())
            {
                if let Ok(p6) = profile.cast::<ICoreWebView2Profile6>() {
                    let _ = p6.SetIsGeneralAutofillEnabled(false);
                    let _ = p6.SetIsPasswordAutosaveEnabled(false);
                }
            }
            if let Ok(s5) = settings.cast::<ICoreWebView2Settings5>() {
                let _ = s5.SetIsPinchZoomEnabled(false);
            }
            if let Ok(s6) = settings.cast::<ICoreWebView2Settings6>() {
                let _ = s6.SetIsSwipeNavigationEnabled(false);
            }
            if let Ok(s8) = settings.cast::<ICoreWebView2Settings8>() {
                let _ = s8.SetIsReputationCheckingRequired(false);
            }
        }

        if let Ok(c3) = controller.cast::<ICoreWebView2Controller3>() {
            let _ = c3.SetBoundsMode(COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS);
        }

        apply_theme_colors(webview, initial_dark);

        if let Some(job) = job {
            let mut browser_pid = 0u32;
            if core.BrowserProcessId(&mut browser_pid).is_ok() && browser_pid != 0 {
                job.assign_tree(browser_pid);
            }
            if let Ok(env8) = env.cast::<ICoreWebView2Environment8>() {
                assign_env_processes(&env8, job);
            }
        }

        if let Ok(wv8) = core.cast::<ICoreWebView2_8>() {
            let audio_proxy = proxy.clone();
            let handler = IsDocumentPlayingAudioChangedEventHandler::create(Box::new(
                move |sender, _args| {
                    let playing = sender
                        .and_then(|s| s.cast::<ICoreWebView2_8>().ok())
                        .and_then(|wv| {
                            let mut val = windows::core::BOOL(0);
                            wv.IsDocumentPlayingAudio(&mut val)
                                .ok()
                                .map(|_| val.as_bool())
                        })
                        .unwrap_or(false);
                    let _ = audio_proxy.send_event(UserEvent::AudioChanged {
                        id: window_id,
                        playing,
                    });
                    Ok(())
                },
            ));
            let mut token = 0i64;
            let _ = wv8.add_IsDocumentPlayingAudioChanged(&handler, &mut token);
        }

        grant_notification_permission(&core);

        if let Ok(wv24) = core.cast::<ICoreWebView2_24>() {
            let notif_proxy = proxy.clone();
            // Service Worker / non-intercepted notifications arrive here. Forward
            // them to Parley's own toast instead of dropping them.
            let handler =
                NotificationReceivedEventHandler::create(Box::new(move |_sender, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let _ = args.SetHandled(true);
                    let Ok(notif) = args.Notification() else {
                        return Ok(());
                    };
                    let _ = notif.ReportShown();

                    let mut tag = PWSTR::null();
                    let mut title = PWSTR::null();
                    let mut body = PWSTR::null();
                    let mut icon = PWSTR::null();
                    let _ = notif.Tag(&mut tag);
                    let _ = notif.Title(&mut title);
                    let _ = notif.Body(&mut body);
                    let _ = notif.IconUri(&mut icon);
                    let (tag, title, body, icon) = (
                        take_pwstr(tag),
                        take_pwstr(title),
                        take_pwstr(body),
                        take_pwstr(icon),
                    );

                    let notif_id = NATIVE_NOTIF_ID.fetch_add(1, Ordering::Relaxed);
                    let close_proxy = notif_proxy.clone();
                    let close = NotificationCloseRequestedEventHandler::create(Box::new(
                        move |_sender, _args| {
                            let _ = close_proxy.send_event(UserEvent::NotificationClosed {
                                id: window_id,
                                notif_id,
                            });
                            Ok(())
                        },
                    ));
                    let mut close_token = 0i64;
                    let _ = notif.add_CloseRequested(&close, &mut close_token);

                    logging::log("native WebView2 notification forwarded to toast");
                    let icon = if icon.starts_with("https://") || icon.starts_with("data:") {
                        icon
                    } else {
                        String::new()
                    };
                    let _ = notif_proxy.send_event(UserEvent::Notification {
                        id: window_id,
                        notif_id,
                        tag,
                        title,
                        body,
                        icon,
                    });
                    Ok(())
                }));
            let mut token = 0i64;
            let _ = wv24.add_NotificationReceived(&handler, &mut token);
        }

        let crash_proxy = proxy;
        let handler = ProcessFailedEventHandler::create(Box::new(move |_sender, args| {
            let Some(args) = args else {
                return Ok(());
            };
            let mut kind = Default::default();
            if args.ProcessFailedKind(&mut kind).is_ok() {
                let _ = crash_proxy.send_event(UserEvent::ProcessFailed {
                    id: window_id,
                    kind: kind.0,
                });
            }
            Ok(())
        }));
        let mut token = 0i64;
        let _ = core.add_ProcessFailed(&handler, &mut token);
    }
}

/// Ids for notifications that did not come through the injected `Notification`
/// shim. High bit set so they can never collide with the page's counter.
static NATIVE_NOTIF_ID: AtomicU64 = AtomicU64::new((1 << 63) + 1);

fn take_pwstr(ptr: PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let text = unsafe { ptr.to_string().unwrap_or_default() };
    unsafe { CoTaskMemFree(Some(ptr.0 as _)) };
    text
}

/// Pre-grants the notifications permission for WhatsApp Web in the profile, so
/// Service Worker `Notification.permission` and `permissions.query` report
/// "granted" instead of the default "prompt".
fn grant_notification_permission(core: &ICoreWebView2) {
    let Ok(wv13) = core.cast::<ICoreWebView2_13>() else {
        return;
    };
    let Ok(profile) = (unsafe { wv13.Profile() }) else {
        return;
    };
    let Ok(profile4) = profile.cast::<ICoreWebView2Profile4>() else {
        return;
    };
    let origin = HSTRING::from(WHATSAPP_URL.trim_end_matches('/'));
    let handler = SetPermissionStateCompletedHandler::create(Box::new(|result| {
        if let Err(err) = result {
            logging::log(&format!("notification permission grant failed: {err}"));
        }
        Ok(())
    }));
    let _ = unsafe {
        profile4.SetPermissionState(
            COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS,
            &origin,
            COREWEBVIEW2_PERMISSION_STATE_ALLOW,
            &handler,
        )
    };
}

pub fn apply_theme_colors(webview: &wry::WebView, dark: bool) {
    let color = if dark {
        COREWEBVIEW2_COLOR {
            A: 0xFF,
            R: 0x11,
            G: 0x1B,
            B: 0x21,
        }
    } else {
        COREWEBVIEW2_COLOR {
            A: 0xFF,
            R: 0xF0,
            G: 0xF2,
            B: 0xF5,
        }
    };
    unsafe {
        if let Ok(c2) = webview.controller().cast::<ICoreWebView2Controller2>() {
            let _ = c2.SetDefaultBackgroundColor(color);
        }
        if let Ok(wv13) = webview.webview().cast::<ICoreWebView2_13>() {
            if let Ok(profile) = wv13.Profile() {
                let scheme = if dark {
                    COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK
                } else {
                    COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT
                };
                let _ = profile.SetPreferredColorScheme(scheme);
            }
        }
    }
}

pub fn is_playing_audio(webview: &wry::WebView) -> bool {
    unsafe {
        let Ok(wv8) = webview.webview().cast::<ICoreWebView2_8>() else {
            return false;
        };
        let mut val = windows::core::BOOL(0);
        wv8.IsDocumentPlayingAudio(&mut val).is_ok() && val.as_bool()
    }
}

pub fn move_focus(webview: &wry::WebView) {
    let _ = unsafe {
        webview
            .controller()
            .MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)
    };
}

pub fn notify_parent_moved(webview: &wry::WebView) {
    let _ = unsafe { webview.controller().NotifyParentWindowPositionChanged() };
}

pub fn close_controller(webview: &wry::WebView) {
    let _ = unsafe { webview.controller().Close() };
}

pub fn reload_core(webview: &wry::WebView) -> bool {
    unsafe { webview.webview().Reload().is_ok() }
}

/// Resolves the isolated renderer PID(s) hosting this session's top frame via
/// `ICoreWebView2_20::FrameId` + `GetProcessExtendedInfos`, then calls `on_pids`
/// (asynchronously, on the UI thread). Never reports shared Browser/GPU/Utility
/// processes or other accounts' renderers.
fn with_session_renderer_pids(webview: &wry::WebView, on_pids: impl FnOnce(Vec<u32>) + 'static) {
    unsafe {
        let Ok(wv20) = webview.webview().cast::<ICoreWebView2_20>() else {
            return;
        };
        let mut target_frame_id = 0u32;
        if wv20.FrameId(&mut target_frame_id).is_err() || target_frame_id == 0 {
            return;
        }
        let Ok(env13) = webview.environment().cast::<ICoreWebView2Environment13>() else {
            return;
        };
        let handler =
            GetProcessExtendedInfosCompletedHandler::create(Box::new(move |err, collection| {
                if err.is_err() {
                    return Ok(());
                }
                let Some(collection) = collection else {
                    return Ok(());
                };
                let mut count = 0u32;
                if collection.Count(&mut count).is_err() {
                    return Ok(());
                }
                let mut renderer_pids = Vec::new();
                for i in 0..count {
                    let Ok(ext) = collection.GetValueAtIndex(i) else {
                        continue;
                    };
                    let Ok(info) = ext.ProcessInfo() else {
                        continue;
                    };
                    let mut kind = Default::default();
                    let mut pid = 0i32;
                    if info.Kind(&mut kind).is_err()
                        || kind != COREWEBVIEW2_PROCESS_KIND_RENDERER
                        || info.ProcessId(&mut pid).is_err()
                        || pid <= 0
                    {
                        continue;
                    }
                    let Ok(frames) = ext.AssociatedFrameInfos() else {
                        continue;
                    };
                    let Ok(iter) = frames.GetIterator() else {
                        continue;
                    };
                    let mut has_current = windows::core::BOOL(0);
                    while iter.HasCurrent(&mut has_current).is_ok() && has_current.as_bool() {
                        if let Ok(frame) = iter.GetCurrent() {
                            if let Ok(frame2) = frame.cast::<ICoreWebView2FrameInfo2>() {
                                let mut fid = 0u32;
                                if frame2.FrameId(&mut fid).is_ok() && fid == target_frame_id {
                                    renderer_pids.push(pid as u32);
                                    break;
                                }
                            }
                        }
                        let mut moved = windows::core::BOOL(0);
                        if iter.MoveNext(&mut moved).is_err() || !moved.as_bool() {
                            break;
                        }
                    }
                }
                if !renderer_pids.is_empty() {
                    on_pids(renderer_pids);
                }
                Ok(())
            }));
        let _ = env13.GetProcessExtendedInfos(&handler);
    }
}

/// `pid=123 ws=105MB private=420MB` for each PID, for `parley.log`.
fn describe_memory(pids: &[u32]) -> String {
    pids.iter()
        .map(|&pid| match win::process_memory(pid) {
            Some(m) => format!(
                "pid={pid} ws={}MB private={}MB",
                m.working_set_mb, m.private_mb
            ),
            None => format!("pid={pid} (unreadable)"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Opt-in delayed working-set trim targeting ONLY this session's isolated
/// renderer PID. Never touches awake accounts or shared processes.
pub fn trim_session_renderer(webview: &wry::WebView, account_id: String) {
    with_session_renderer_pids(webview, move |pids| {
        let before = describe_memory(&pids);
        win::trim_pids(&pids);
        logging::log(&format!(
            "trimmed isolated renderer ({account_id}): before [{before}] after [{}]",
            describe_memory(&pids)
        ));
    });
}

/// Holds a sleeping session's isolated renderer at a low Windows memory
/// priority (`ProcessMemoryPriority`) so the memory manager reclaims its
/// standby pages first, and restores it on wake. Unlike EcoQoS this never
/// throttles CPU, timers or the WebSocket.
#[derive(Clone, Default)]
pub struct RendererPriority {
    state: Rc<RendererPriorityState>,
}

#[derive(Default)]
struct RendererPriorityState {
    lowered: std::cell::Cell<bool>,
    pids: RefCell<Vec<u32>>,
}

impl RendererPriority {
    /// Lowers the renderer's memory priority once the PID lookup completes. A
    /// `restore` that lands before the lookup finishes cancels it.
    pub fn lower(&self, webview: &wry::WebView, account_id: String) {
        if self.state.lowered.replace(true) {
            return;
        }
        let state = Rc::clone(&self.state);
        with_session_renderer_pids(webview, move |pids| {
            if !state.lowered.get() {
                return;
            }
            win::set_memory_priority(&pids, win::MEMORY_PRIORITY_SLEEPING);
            logging::log(&format!(
                "sleep memory priority low ({account_id}): [{}]",
                describe_memory(&pids)
            ));
            *state.pids.borrow_mut() = pids;
        });
    }

    /// Restores the default memory priority (wake, media-warm, quick reply).
    pub fn restore(&self) {
        if !self.state.lowered.replace(false) {
            return;
        }
        let pids = std::mem::take(&mut *self.state.pids.borrow_mut());
        if !pids.is_empty() {
            win::set_memory_priority(&pids, win::MEMORY_PRIORITY_AWAKE);
        }
    }

    /// Forgets recorded PIDs without touching processes (the renderer is gone).
    pub fn reset(&self) {
        self.state.lowered.set(false);
        self.state.pids.borrow_mut().clear();
    }
}

/// Entries under `EBWebView/` that only hold Chromium/Edge telemetry or
/// diagnostics and are safe to delete. Never matches login or page data.
fn is_stale_root_entry(name: &str) -> bool {
    matches!(
        name,
        "BrowserMetrics-spare.pma" | "BrowserMetrics" | "watson_metadata"
    )
}

/// Same, for entries inside a profile folder (`Default`, named profiles).
fn is_stale_profile_entry(name: &str) -> bool {
    const EXACT: &[&str] = &[
        "AutofillAiModelCache",
        "AutofillStrikeDatabase",
        "DawnGraphiteCache",
        "DawnWebGPUCache",
        "BudgetDatabase",
        "BookmarkMergedSurfaceOrdering",
    ];
    const PREFIXES: &[&str] = &[
        "favorites_diagnostic.log",
        "settings_diagnostic.log",
        "DIPS",
    ];
    EXACT.contains(&name) || PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

fn remove_path(path: &std::path::Path) -> bool {
    let removed = if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    removed.is_ok()
}

fn purge_dir_entries(dir: &std::path::Path, stale: fn(&str) -> bool) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| entry.file_name().to_str().is_some_and(stale))
        .filter(|entry| remove_path(&entry.path()))
        .count()
}

/// Best-effort removal of stale telemetry/diagnostic artifacts from a user data
/// folder before WebView2 starts. Locked or missing entries are ignored.
pub fn purge_stale_telemetry(udf_dir: &std::path::Path) -> usize {
    let base = udf_dir.join("EBWebView");
    let mut removed = purge_dir_entries(&base, is_stale_root_entry);
    removed += remove_path(&base.join("Crashpad").join("reports")) as usize;
    if let Ok(entries) = std::fs::read_dir(&base) {
        for entry in entries.flatten() {
            let path = entry.path();
            // Only profile folders (they carry a `Preferences` file).
            if path.is_dir() && path.join("Preferences").is_file() {
                removed += purge_dir_entries(&path, is_stale_profile_entry);
            }
        }
    }
    if removed > 0 {
        logging::log(&format!(
            "removed {removed} stale telemetry/diagnostic entries from {}",
            base.display()
        ));
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scratch(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("parley-env-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn stale_entry_matchers_never_touch_login_or_page_data() {
        for name in [
            "BrowserMetrics-spare.pma",
            "BrowserMetrics",
            "watson_metadata",
        ] {
            assert!(is_stale_root_entry(name), "{name}");
        }
        for name in [
            "AutofillAiModelCache",
            "AutofillStrikeDatabase",
            "DawnGraphiteCache",
            "DawnWebGPUCache",
            "BudgetDatabase",
            "BookmarkMergedSurfaceOrdering",
            "favorites_diagnostic.log",
            "favorites_diagnostic.log.old",
            "settings_diagnostic.log",
            "DIPS",
            "DIPS-wal",
            "DIPS-journal",
        ] {
            assert!(is_stale_profile_entry(name), "{name}");
        }
        for name in [
            "Local State",
            "Cookies",
            "Cookies-journal",
            "IndexedDB",
            "Local Storage",
            "Session Storage",
            "Preferences",
            "Secure Preferences",
            "Service Worker",
            "Web Storage",
            "Network",
            "Crashpad",
        ] {
            assert!(!is_stale_root_entry(name), "{name}");
            assert!(!is_stale_profile_entry(name), "{name}");
        }
    }

    #[test]
    fn purge_removes_only_telemetry_artifacts() {
        let udf = scratch("purge");
        let base = udf.join("EBWebView");
        let profile = base.join("Default");
        fs::create_dir_all(profile.join("IndexedDB")).unwrap();
        fs::create_dir_all(profile.join("DawnGraphiteCache")).unwrap();
        fs::create_dir_all(base.join("BrowserMetrics")).unwrap();
        fs::create_dir_all(base.join("Crashpad").join("reports")).unwrap();
        for file in [
            base.join("Local State"),
            base.join("BrowserMetrics-spare.pma"),
            base.join("watson_metadata"),
            profile.join("Preferences"),
            profile.join("Cookies"),
            profile.join("DIPS-wal"),
            profile.join("settings_diagnostic.log"),
            profile.join("AutofillStrikeDatabase"),
            profile.join("IndexedDB").join("keep.ldb"),
            base.join("Crashpad").join("reports").join("dump.dmp"),
        ] {
            fs::write(file, b"x").unwrap();
        }

        let removed = purge_stale_telemetry(&udf);
        assert_eq!(removed, 8);

        for gone in [
            base.join("BrowserMetrics-spare.pma"),
            base.join("BrowserMetrics"),
            base.join("watson_metadata"),
            base.join("Crashpad").join("reports"),
            profile.join("DIPS-wal"),
            profile.join("settings_diagnostic.log"),
            profile.join("AutofillStrikeDatabase"),
            profile.join("DawnGraphiteCache"),
        ] {
            assert!(!gone.exists(), "{} should be gone", gone.display());
        }
        for kept in [
            base.join("Local State"),
            profile.join("Preferences"),
            profile.join("Cookies"),
            profile.join("IndexedDB").join("keep.ldb"),
        ] {
            assert!(kept.exists(), "{} must survive", kept.display());
        }
        // A second run (or a missing folder) is a quiet no-op.
        assert_eq!(purge_stale_telemetry(&udf), 0);
        assert_eq!(purge_stale_telemetry(&udf.join("missing")), 0);
        let _ = fs::remove_dir_all(&udf);
    }

    #[test]
    fn renderer_priority_restore_before_lookup_cancels_the_lowering() {
        let priority = RendererPriority::default();
        // Restoring a never-lowered renderer is a no-op and stays idempotent.
        priority.restore();
        priority.restore();
        priority.reset();
        assert!(!priority.state.lowered.get());
        // Simulate `lower` having been requested, then wake before the PID
        // lookup returned: the late callback must see `lowered == false`.
        priority.state.lowered.set(true);
        priority.restore();
        assert!(!priority.state.lowered.get());
        assert!(priority.state.pids.borrow().is_empty());
    }
}
