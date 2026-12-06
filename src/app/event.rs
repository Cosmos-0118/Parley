use tao::window::WindowId;

pub(crate) enum UserEvent {
    ToggleLast,
    ShowLast,
    Menu(String),
    Loaded(WindowId),
    Title {
        id: WindowId,
        title: String,
    },
    Theme {
        id: WindowId,
        dark: bool,
    },
    Probe {
        id: WindowId,
        generation: u64,
        token: u64,
        calling: bool,
    },
    /// The page finished pressing (or gave up on) an Accept/Decline button.
    CallActionDone {
        id: WindowId,
        notif_id: u64,
    },
    AudioChanged {
        id: WindowId,
        playing: bool,
    },
    Timer {
        id: WindowId,
        timer_id: usize,
    },
    PowerResume,
    ProcessFailed {
        id: WindowId,
        kind: i32,
    },
    BrowserExited {
        env_key: String,
    },
    OpenAccount(usize),
    Notification {
        id: WindowId,
        notif_id: u64,
        tag: String,
        title: String,
        body: String,
        icon: String,
    },
    NotificationClosed {
        id: WindowId,
        notif_id: u64,
    },
    /// Avatar that resolved after the notification itself was delivered.
    NotificationIcon {
        id: WindowId,
        notif_id: u64,
        icon: String,
    },
    ReplyResult {
        id: WindowId,
        notif_id: u64,
        ok: bool,
        reason: String,
    },
    ToastReady(u64),
    ToastResize {
        host_id: u64,
        height: u32,
    },
    ToastOpen(u64),
    ToastReply {
        uid: u64,
        text: String,
    },
    ToastCall {
        uid: u64,
        accept: bool,
    },
    ToastFocusItem(u64),
    ToastDismiss(u64),
    ToastDismissAll,
    ToastHover(bool),
    ToastTyping(bool),
    ToastDeactivated(u64),
    ToastProcessFailed(u64),
    ToastTimer {
        host_id: u64,
        timer_id: usize,
    },
}
