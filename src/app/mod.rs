pub(crate) mod event;
mod hotkey;
mod tray;

use std::sync::Arc;
use std::time::{Duration, Instant};

use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{
    ControlFlow, DeviceEventFilter, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget,
};
use tao::window::WindowId;
use tray_icon::menu::MenuEvent;
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconEvent};
use wry::WebViewExtWindows;

use crate::config::{self, Config};
use crate::logging;
use crate::paths;
use crate::platform::windows::{self, Instance};
use crate::state::AppState;
use crate::ui::inject;
use crate::ui::toast::ToastManager;
use crate::webview::env::EnvPool;
use crate::webview::session::{self, Session};

use event::UserEvent;

pub(crate) fn run() -> Result<(), String> {
    logging::init();
    match windows::claim()? {
        Instance::Secondary => {
            logging::log("forwarded launch to the running instance");
            Ok(())
        }
        Instance::Primary(lock) => start(lock),
    }
}

fn start(lock: windows::InstanceLock) -> Result<(), String> {
    windows::set_app_id();
    windows::prewarm_dns();

    let root = paths::root();
    let config = config::load(&config::config_path(&root))?;
    let state_path = paths::state_path();
    let mut app_state = AppState::load(&state_path);

    let hotkey = match hotkey::parse(&config.hotkey) {
        Ok(hotkey) => Some(hotkey),
        Err(err) => {
            logging::log(&format!("hotkey ignored: {err}"));
            None
        }
    };

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    // Stop tao from registering WM_INPUT raw mouse/keyboard notifications that
    // wake parley.exe on every pointer move and keystroke while focused.
    event_loop.set_device_event_filter(DeviceEventFilter::Always);
    let proxy = event_loop.create_proxy();
    let watch = proxy.clone();
    windows::watch_activate(&lock, move || {
        let _ = watch.send_event(UserEvent::ShowLast);
    });

    let mut env_pool = Some(EnvPool::new());
    let mut sessions = Vec::with_capacity(config.account.len());
    // Open the primary account immediately so first-paint is never blocked by
    // secondary accounts; stagger remaining accounts on the event loop.
    let primary = session::open(
        &event_loop,
        proxy.clone(),
        &config,
        &config.account[0],
        &app_state,
        env_pool.as_mut().unwrap(),
        true,
        config.start_in_tray,
    )?;
    let mut last_active = primary.account_id.clone();
    sessions.push(primary);
    for idx in 1..config.account.len() {
        let _ = proxy.send_event(UserEvent::OpenAccount(idx));
    }

    let hotkey_manager = GlobalHotKeyManager::new().map_err(|err| err.to_string())?;
    if let Some(hotkey) = hotkey {
        let id = hotkey.id();
        if let Err(err) = hotkey_manager.register(hotkey) {
            logging::log(&format!("hotkey {} not registered: {err}", config.hotkey));
        } else {
            let hotkey_proxy = proxy.clone();
            GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
                if event.id == id && event.state == HotKeyState::Pressed {
                    let _ = hotkey_proxy.send_event(UserEvent::ToggleLast);
                }
            }));
            logging::log(&format!("hotkey {} registered", config.hotkey));
        }
    }

    let tray_proxy = proxy.clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        let left_up = matches!(
            event,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
        );
        if left_up {
            let _ = tray_proxy.send_event(UserEvent::ToggleLast);
        }
    }));
    let menu_proxy = proxy.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event| {
        let id = event.id.as_ref().to_string();
        let _ = menu_proxy.send_event(UserEvent::Menu(id));
    })));

    let mut tray_icon: Option<TrayIcon> = None;
    let mut toast = ToastManager::new(app_state.is_dark(&last_active));
    let mut last_toggle = Instant::now() - Duration::from_secs(5);
    let _lock = lock;
    let _hotkey_manager = hotkey_manager;

    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => match tray::build(&config) {
                Ok(icon) => tray_icon = Some(icon),
                Err(err) => {
                    logging::log(&format!("tray icon failed: {err}"));
                }
            },
            // Callbacks queued before shutdown must not touch a closed controller
            // (0x8007139F) or recreate the toast host.
            Event::UserEvent(_) if windows::is_shutting_down() => {}
            Event::UserEvent(user) => match user {
                UserEvent::OpenAccount(idx) => {
                    ensure_account_open(
                        idx,
                        target,
                        &config,
                        &app_state,
                        &mut env_pool,
                        &mut sessions,
                        proxy.clone(),
                        config.start_in_tray,
                    );
                }
                UserEvent::ToggleLast => {
                    if debounce(&mut last_toggle) {
                        toggle_account(&mut sessions, &last_active, &app_state, proxy.clone());
                    }
                }
                UserEvent::ShowLast => {
                    if let Some(session) = find_account(&mut sessions, &last_active) {
                        session::wake(session, &app_state);
                    }
                }
                UserEvent::Menu(id) => handle_menu(
                    &id,
                    target,
                    &config,
                    &mut app_state,
                    &state_path,
                    &mut env_pool,
                    &mut sessions,
                    &mut last_active,
                    &mut toast,
                    proxy.clone(),
                    control_flow,
                    &mut tray_icon,
                ),
                UserEvent::Loaded(id) => {
                    if let Some(session) = find_window(&mut sessions, id) {
                        if !session.user_shown && !session.initial_sleep_done {
                            session.initial_sleep_done = true;
                            session::begin_sleep(session, proxy.clone());
                        }
                    }
                }
                UserEvent::Title { id, title } => {
                    apply_title(&mut sessions, &last_active, tray_icon.as_ref(), id, title);
                }
                UserEvent::Theme { id, dark } => {
                    if let Some(session) = find_window(&mut sessions, id) {
                        session::apply_theme(session, dark);
                        if session.account_id == last_active {
                            toast.set_theme(dark);
                        }
                        if let Some(entry) = app_state.accounts.get_mut(&session.account_id) {
                            entry.dark = dark;
                        } else if let Some(captured) = session::capture_state(session) {
                            app_state
                                .accounts
                                .insert(session.account_id.clone(), captured);
                        }
                        app_state.save(&state_path);
                    }
                }
                UserEvent::Probe {
                    id,
                    generation,
                    token,
                    calling,
                } => {
                    if let Some(session) = find_window(&mut sessions, id) {
                        session::apply_probe(session, calling, generation, token, &config);
                    }
                }
                UserEvent::CallActionDone { id, notif_id } => {
                    if let Some(session) = find_window(&mut sessions, id) {
                        session::on_call_action_done(session, notif_id);
                    }
                }
                UserEvent::AudioChanged { id, playing } => {
                    if let Some(session) = find_window(&mut sessions, id) {
                        session::on_audio_changed(session, playing, &config, proxy.clone());
                    }
                }
                UserEvent::Timer { id, timer_id } => {
                    if let Some(session) = find_window(&mut sessions, id) {
                        session::on_timer(session, timer_id, &config, proxy.clone());
                    }
                }
                UserEvent::PowerResume => {
                    logging::log("system resumed from sleep; scheduling connectivity nudge");
                    for session in &sessions {
                        session::on_power_resume(session);
                    }
                }
                UserEvent::ProcessFailed { id, kind } => {
                    if let Some(session) = find_window(&mut sessions, id) {
                        session::on_process_failed(session, kind);
                    }
                }
                UserEvent::BrowserExited { env_key } => {
                    toast.on_browser_exited(&env_key);
                    if !windows::is_shutting_down() {
                        if let Some(pool) = env_pool.as_mut() {
                            pool.invalidate(&env_key);
                            for session in &mut sessions {
                                if session.env_key == env_key {
                                    session::rebuild_after_browser_exit(
                                        session,
                                        &config,
                                        pool,
                                        proxy.clone(),
                                    );
                                }
                            }
                        }
                    }
                }
                UserEvent::Notification {
                    id,
                    notif_id,
                    tag,
                    title,
                    body,
                    icon,
                } => {
                    if let Some(session) = find_window(&mut sessions, id) {
                        let environment = session.webview.environment();
                        let env_key = session.env_key.clone();
                        let account_id = session.account_id.clone();
                        let account_label = session.label.clone();
                        let show_account = config.account.len() > 1;
                        toast.set_theme(session.dark);
                        toast.notify(
                            &environment,
                            &env_key,
                            proxy.clone(),
                            id,
                            account_id,
                            account_label,
                            show_account,
                            notif_id,
                            tag,
                            title,
                            body,
                            icon,
                        );
                    }
                }
                UserEvent::ReplyResult {
                    id,
                    notif_id,
                    ok,
                    reason,
                } => {
                    if let Some(session) = find_window(&mut sessions, id) {
                        session::finish_quick_reply(session);
                    }
                    toast.finish_reply(id, notif_id, ok, reason);
                }
                UserEvent::NotificationIcon { id, notif_id, icon } => {
                    toast.update_icon(id, notif_id, icon)
                }
                UserEvent::ToastProcessFailed(host_id) => toast.on_process_failed(host_id),
                UserEvent::ToastReady(host_id) => toast.on_ready(host_id),
                UserEvent::ToastResize { host_id, height } => toast.on_resize(host_id, height),
                UserEvent::ToastOpen(uid) => {
                    if let Some(item) = toast.peek_for_open(uid) {
                        // Wake and foreground Parley BEFORE hiding the popup so our
                        // process retains Windows foreground ownership without flashing.
                        if let Some(session) = find_window(&mut sessions, item.window_id) {
                            last_active = session.account_id.clone();
                            session::open_notification(
                                session,
                                &app_state,
                                item.notif_id,
                                &item.title,
                            );
                        }
                        toast.finish_open(uid);
                    }
                }
                UserEvent::ToastReply { uid, text } => {
                    if let Some(item) = toast.begin_reply(uid) {
                        if let Some(session) = find_window(&mut sessions, item.window_id) {
                            session::begin_quick_reply(session, item.notif_id, &item.title, &text);
                        } else {
                            toast.finish_reply(
                                item.window_id,
                                item.notif_id,
                                false,
                                "Session unavailable".into(),
                            );
                        }
                    }
                }
                UserEvent::ToastCall { uid, accept } => {
                    if let Some(item) = toast.peek_for_open(uid) {
                        if let Some(session) = find_window(&mut sessions, item.window_id) {
                            if accept {
                                last_active = session.account_id.clone();
                            }
                            session::answer_call(
                                session,
                                &app_state,
                                item.notif_id,
                                &item.title,
                                accept,
                            );
                        }
                        toast.dismiss(uid);
                    }
                }
                UserEvent::NotificationClosed { id, notif_id } => toast.call_closed(id, notif_id),
                UserEvent::ToastFocusItem(uid) => toast.on_focus_item(uid),
                UserEvent::ToastDismiss(uid) => toast.dismiss(uid),
                UserEvent::ToastDismissAll => toast.dismiss_all(),
                UserEvent::ToastHover(hovering) => toast.on_hover(hovering),
                UserEvent::ToastTyping(typing) => toast.on_typing(typing),
                UserEvent::ToastDeactivated(host_id) => toast.on_deactivated(host_id),
                UserEvent::ToastTimer { host_id, timer_id } => toast.on_timer(host_id, timer_id),
            },
            Event::WindowEvent {
                window_id, event, ..
            } => match event {
                WindowEvent::CloseRequested => {
                    if let Some(session) = find_window(&mut sessions, window_id) {
                        persist_session_state(session, &mut app_state, &state_path);
                        last_active = session.account_id.clone();
                        session::begin_sleep(session, proxy.clone());
                    }
                }
                WindowEvent::Focused(focused) => {
                    if let Some(session) = find_window(&mut sessions, window_id) {
                        if focused {
                            last_active = session.account_id.clone();
                            if session.asleep
                                && session.window.is_visible()
                                && !session.window.is_minimized()
                            {
                                session::resume_from_minimize(session);
                            }
                        }
                        if config.blur_previews_when_unfocused && !session.asleep {
                            let _ = session
                                .webview
                                .evaluate_script(inject::focus_script(!focused));
                        }
                    }
                }
                WindowEvent::Moved(_) => {
                    if let Some(session) = find_window(&mut sessions, window_id) {
                        session::notify_moved(session);
                    }
                }
                WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                    if let Some(session) = find_window(&mut sessions, window_id) {
                        if session.window.is_minimized() {
                            if !session.asleep {
                                last_active = session.account_id.clone();
                                session::begin_minimized_sleep(session, proxy.clone());
                            }
                        } else {
                            if session.asleep && session.window.is_visible() {
                                session::resume_from_minimize(session);
                            }
                            session::layout(session);
                        }
                    }
                }
                _ => {}
            },
            _ => {}
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn ensure_account_open(
    idx: usize,
    target: &EventLoopWindowTarget<UserEvent>,
    config: &Config,
    app_state: &AppState,
    env_pool: &mut Option<EnvPool>,
    sessions: &mut Vec<Session>,
    proxy: EventLoopProxy<UserEvent>,
    start_hidden: bool,
) {
    let Some(account) = config.account.get(idx) else {
        return;
    };
    if sessions.iter().any(|s| s.account_id == account.id) {
        return;
    }
    let Some(pool) = env_pool.as_mut() else {
        return;
    };
    match session::open(
        target,
        proxy,
        config,
        account,
        app_state,
        pool,
        false,
        start_hidden,
    ) {
        Ok(session) => sessions.push(session),
        Err(err) => {
            logging::log(&format!("account '{}' failed to open: {err}", account.id));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_menu(
    id: &str,
    target: &EventLoopWindowTarget<UserEvent>,
    config: &Config,
    app_state: &mut AppState,
    state_path: &std::path::Path,
    env_pool: &mut Option<EnvPool>,
    sessions: &mut Vec<Session>,
    last_active: &mut String,
    toast: &mut ToastManager,
    proxy: EventLoopProxy<UserEvent>,
    control_flow: &mut ControlFlow,
    tray_icon: &mut Option<TrayIcon>,
) {
    if id == "quit" {
        windows::set_shutting_down(true);
        toast.shutdown();
        for session in sessions.iter() {
            if let Some(captured) = session::capture_state(session) {
                app_state
                    .accounts
                    .insert(session.account_id.clone(), captured);
            }
            session::shutdown(session);
        }
        app_state.save(state_path);
        tray_icon.take();
        if let Some(pool) = env_pool.take() {
            pool.close();
        }
        *control_flow = ControlFlow::Exit;
        return;
    }
    if id == "config" {
        windows::open_url(&config::config_path(&paths::root()).display().to_string());
        return;
    }
    if let Some(account_id) = id.strip_prefix("show:") {
        if let Some(idx) = config.account.iter().position(|a| a.id == account_id) {
            ensure_account_open(
                idx,
                target,
                config,
                app_state,
                env_pool,
                sessions,
                proxy.clone(),
                false,
            );
        }
        if let Some(session) = find_account(sessions, account_id) {
            *last_active = session.account_id.clone();
            session::wake(session, app_state);
        }
        return;
    }
    let Some(session) = find_account(sessions, last_active) else {
        return;
    };
    if id == "reload" {
        session::reload(session, app_state);
    } else if id == "folder" {
        windows::open_url(&session.profile_dir.display().to_string());
    }
}

fn persist_session_state(
    session: &Session,
    app_state: &mut AppState,
    state_path: &std::path::Path,
) {
    if let Some(captured) = session::capture_state(session) {
        app_state
            .accounts
            .insert(session.account_id.clone(), captured);
        app_state.save(state_path);
    }
}

fn toggle_account(
    sessions: &mut [Session],
    account_id: &str,
    app_state: &AppState,
    proxy: EventLoopProxy<UserEvent>,
) {
    if let Some(session) = find_account(sessions, account_id) {
        session::toggle(session, app_state, proxy);
    }
}

fn apply_title(
    sessions: &mut [Session],
    last_active: &str,
    tray_icon: Option<&TrayIcon>,
    id: WindowId,
    title: String,
) {
    let Some(session) = find_window(sessions, id) else {
        return;
    };
    let Some(shown) = next_title(&session.title, &session.label, &title) else {
        return;
    };
    session.window.set_title(&shown);
    session.title = shown.clone();
    if session.account_id == last_active {
        if let Some(tray_icon) = tray_icon {
            let _ = tray_icon.set_tooltip(Some(shown));
        }
    }
}

fn debounce(last: &mut Instant) -> bool {
    if last.elapsed() < Duration::from_millis(150) {
        return false;
    }
    *last = Instant::now();
    true
}

fn find_window(sessions: &mut [Session], id: WindowId) -> Option<&mut Session> {
    sessions
        .iter_mut()
        .find(|session| session.window.id() == id)
}

fn find_account<'a>(sessions: &'a mut [Session], account_id: &str) -> Option<&'a mut Session> {
    sessions
        .iter_mut()
        .find(|session| session.account_id == account_id)
}

fn next_title(current: &str, label: &str, incoming: &str) -> Option<String> {
    let shown = if incoming.trim().is_empty() {
        format!("Parley — {label}")
    } else {
        incoming.to_string()
    };
    (shown != current).then_some(shown)
}

#[cfg(test)]
mod tests {
    use super::next_title;

    #[test]
    fn next_title_skips_redundant_updates_and_accepts_unread_changes() {
        assert_eq!(next_title("WhatsApp", "Personal", "WhatsApp"), None);
        assert_eq!(
            next_title("WhatsApp", "Personal", "(1) WhatsApp").as_deref(),
            Some("(1) WhatsApp")
        );
        assert_eq!(
            next_title("(1) WhatsApp", "Personal", "WhatsApp").as_deref(),
            Some("WhatsApp")
        );
        assert_eq!(next_title("Parley — Personal", "Personal", "   "), None);
        assert_eq!(
            next_title("WhatsApp", "Personal", "").as_deref(),
            Some("Parley — Personal")
        );
    }
}
