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
        calling: bool,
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
}
