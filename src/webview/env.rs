use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use crate::app::event::UserEvent;
use crate::config::{Config, ParsedProxy};
use crate::logging;
use crate::paths;
use crate::platform::windows::{self as win, WebViewJob};
use tao::event_loop::EventLoopProxy;
use tao::window::WindowId;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2Controller2, ICoreWebView2Controller3,
    ICoreWebView2Environment, ICoreWebView2Environment13, ICoreWebView2Environment5,
    ICoreWebView2Environment8, ICoreWebView2EnvironmentOptions, ICoreWebView2FrameInfo2,
    ICoreWebView2Settings3, ICoreWebView2Settings4, ICoreWebView2Settings5, ICoreWebView2Settings6,
    ICoreWebView2Settings8, ICoreWebView2_13, ICoreWebView2_20, ICoreWebView2_24, ICoreWebView2_8,
    COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS, COREWEBVIEW2_COLOR,
    COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC, COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
    COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT, COREWEBVIEW2_PROCESS_KIND_RENDERER,
    COREWEBVIEW2_SCROLLBAR_STYLE_FLUENT_OVERLAY,
};
use webview2_com::{
    BrowserProcessExitedEventHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2EnvironmentCompletedHandler, GetProcessExtendedInfosCompletedHandler,
    IsDocumentPlayingAudioChangedEventHandler, NotificationReceivedEventHandler,
    ProcessFailedEventHandler, ProcessInfosChangedEventHandler,
};
use windows::core::{Interface, HSTRING, PCWSTR};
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
                let args = super::session::browser_args(proxy, config.max_js_heap_mb);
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
            let args = super::session::browser_args(proxy, config.max_js_heap_mb);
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

fn create_environment(
    udf_dir: &std::path::Path,
    browser_args: &str,
    env_key: &str,
    job: Option<WebViewJob>,
    proxy: EventLoopProxy<UserEvent>,
) -> Result<ICoreWebView2Environment, String> {
    let options = CoreWebView2EnvironmentOptions::default();
    unsafe {
        options.set_additional_browser_arguments(browser_args.to_string());
        options.set_exclusive_user_data_folder_access(true);
        options.set_is_custom_crash_reporting_enabled(true);
        options.set_enable_tracking_prevention(false);
        options.set_are_browser_extensions_enabled(false);
        options.set_scroll_bar_style(COREWEBVIEW2_SCROLLBAR_STYLE_FLUENT_OVERLAY);
    }
    let com_options: ICoreWebView2EnvironmentOptions = options.into();
    let udf = HSTRING::from(udf_dir.as_os_str());
    let result: Rc<RefCell<Option<ICoreWebView2Environment>>> = Rc::new(RefCell::new(None));
    let result_cb = Rc::clone(&result);
    CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &udf, &com_options, &handler)
                .map_err(Into::into)
        }),
        Box::new(move |err, env| {
            err?;
            let env = env
                .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))?;
            *result_cb.borrow_mut() = Some(env);
            Ok(())
        }),
    )
    .map_err(|err| {
        format!(
            "WebView2 environment failed: {err}\n\nWebView2 runtime: {}",
            crate::WEBVIEW2_BOOTSTRAP
        )
    })?;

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

        if let Ok(wv24) = core.cast::<ICoreWebView2_24>() {
            let handler =
                NotificationReceivedEventHandler::create(Box::new(move |_sender, args| {
                    if let Some(args) = args {
                        let _ = args.SetHandled(true);
                    }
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

/// Opt-in delayed working-set trim targeting ONLY this session's isolated
/// renderer PID via `ICoreWebView2_20::FrameId` + `GetProcessExtendedInfos`.
/// Never touches awake accounts or shared Browser/GPU/Utility processes.
pub fn trim_session_renderer(webview: &wry::WebView, account_id: String) {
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
                    win::trim_pids(&renderer_pids);
                    logging::log(&format!(
                        "trimmed isolated renderer ({account_id}, pids={renderer_pids:?})"
                    ));
                }
                Ok(())
            }));
        let _ = env13.GetProcessExtendedInfos(&handler);
    }
}
