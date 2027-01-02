//! `App` and the window procedure: one method per message arm.
//!
//! The state lives in a thread-local `RefCell`. Win32 re-enters the
//! window procedure from inside calls the arms make (`SetWindowPos` sends
//! `WM_SIZE`, `DestroyWindow` sends `WM_DESTROY`, `ShowWindow` and
//! `SetForegroundWindow` send `WM_SETFOCUS`); such a nested message
//! finds the state borrowed, is queued in `DEFERRED` and handled right
//! after the arm returns (a `WM_ENDSESSION` also restores the lock setting
//! on the spot). Every unhandled message reaches
//! `DefWindowProcW` with no borrow held, so its modal loops (move, size,
//! the window menu) can dispatch to us.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use windows::Win32::Foundation::HWND;
use windows::Win32::Foundation::LPARAM;
use windows::Win32::Foundation::LRESULT;
use windows::Win32::Foundation::RECT;
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::Foundation::WPARAM;
use windows::Win32::Graphics::Gdi::BeginPaint;
use windows::Win32::Graphics::Gdi::DEVMODEW;
use windows::Win32::Graphics::Gdi::ENUM_CURRENT_SETTINGS;
use windows::Win32::Graphics::Gdi::EndPaint;
use windows::Win32::Graphics::Gdi::EnumDisplaySettingsW;
use windows::Win32::Graphics::Gdi::GetMonitorInfoW;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST;
use windows::Win32::Graphics::Gdi::MONITORINFO;
use windows::Win32::Graphics::Gdi::MONITORINFOEXW;
use windows::Win32::Graphics::Gdi::MonitorFromWindow;
use windows::Win32::Graphics::Gdi::PAINTSTRUCT;
use windows::Win32::System::Threading::WaitForSingleObjectEx;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_F11;
use windows::Win32::UI::WindowsAndMessaging::AppendMenuW;
use windows::Win32::UI::WindowsAndMessaging::DefWindowProcW;
use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
use windows::Win32::UI::WindowsAndMessaging::GA_ROOT;
use windows::Win32::UI::WindowsAndMessaging::GetAncestor;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows::Win32::UI::WindowsAndMessaging::GetSystemMenu;
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
use windows::Win32::UI::WindowsAndMessaging::HTCLIENT;
use windows::Win32::UI::WindowsAndMessaging::IsChild;
use windows::Win32::UI::WindowsAndMessaging::IsIconic;
use windows::Win32::UI::WindowsAndMessaging::IsWindow;
use windows::Win32::UI::WindowsAndMessaging::KillTimer;
use windows::Win32::UI::WindowsAndMessaging::MF_SEPARATOR;
use windows::Win32::UI::WindowsAndMessaging::MF_STRING;
use windows::Win32::UI::WindowsAndMessaging::PBT_APMRESUMEAUTOMATIC;
use windows::Win32::UI::WindowsAndMessaging::PBT_APMRESUMESUSPEND;
use windows::Win32::UI::WindowsAndMessaging::PBT_APMSUSPEND;
use windows::Win32::UI::WindowsAndMessaging::PostQuitMessage;
use windows::Win32::UI::WindowsAndMessaging::SW_RESTORE;
use windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE;
use windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER;
use windows::Win32::UI::WindowsAndMessaging::SendMessageW;
use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
use windows::Win32::UI::WindowsAndMessaging::SetTimer;
use windows::Win32::UI::WindowsAndMessaging::SetWindowPos;
use windows::Win32::UI::WindowsAndMessaging::SetWindowTextW;
use windows::Win32::UI::WindowsAndMessaging::ShowWindow;
use windows::Win32::UI::WindowsAndMessaging::WM_CLOSE;
use windows::Win32::UI::WindowsAndMessaging::WM_COPYDATA;
use windows::Win32::UI::WindowsAndMessaging::WM_DESTROY;
use windows::Win32::UI::WindowsAndMessaging::WM_DPICHANGED;
use windows::Win32::UI::WindowsAndMessaging::WM_ENDSESSION;
use windows::Win32::UI::WindowsAndMessaging::WM_ENTERMENULOOP;
use windows::Win32::UI::WindowsAndMessaging::WM_ENTERSIZEMOVE;
use windows::Win32::UI::WindowsAndMessaging::WM_ERASEBKGND;
use windows::Win32::UI::WindowsAndMessaging::WM_EXITMENULOOP;
use windows::Win32::UI::WindowsAndMessaging::WM_EXITSIZEMOVE;
use windows::Win32::UI::WindowsAndMessaging::WM_KEYDOWN;
use windows::Win32::UI::WindowsAndMessaging::WM_KILLFOCUS;
use windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONDOWN;
use windows::Win32::UI::WindowsAndMessaging::WM_MBUTTONDOWN;
use windows::Win32::UI::WindowsAndMessaging::WM_MOUSEMOVE;
use windows::Win32::UI::WindowsAndMessaging::WM_PAINT;
use windows::Win32::UI::WindowsAndMessaging::WM_POWERBROADCAST;
use windows::Win32::UI::WindowsAndMessaging::WM_RBUTTONDOWN;
use windows::Win32::UI::WindowsAndMessaging::WM_SETCURSOR;
use windows::Win32::UI::WindowsAndMessaging::WM_SETFOCUS;
use windows::Win32::UI::WindowsAndMessaging::WM_SIZE;
use windows::Win32::UI::WindowsAndMessaging::WM_SYSCOMMAND;
use windows::Win32::UI::WindowsAndMessaging::WM_TIMER;
use windows::Win32::UI::WindowsAndMessaging::WM_WTSSESSION_CHANGE;
use windows::Win32::UI::WindowsAndMessaging::WM_XBUTTONDOWN;
use windows::core::HSTRING;
use windows::core::PCWSTR;
use windows::core::w;

use crate::change::Last;
use crate::chord_watch::switch_of_word;
use crate::cli::AdapterChoice;
use crate::config::ConfigFile;
use crate::connect::Button;
use crate::cursor::RemoteCursor;
use crate::cursor_image::Desktop;
use crate::end_log::ClientExit;
use crate::end_log::client_exit_line;
use crate::end_log::run_tally;
use crate::failure_panel;
use crate::failure_panel::Action as PanelAction;
use crate::fullscreen::Fullscreen;
use crate::history::HistoryFile;
use crate::history::HostTarget;
use crate::input::SuperL;
use crate::layout::Filter;
use crate::layout::Viewport;
use crate::layout::layout;
use crate::lock_rescue::LockFacts;
use crate::lock_rescue::Prompt;
use crate::machine_choices::Rules;
use crate::machine_choices::Scale;
use crate::panel_win::PanelWin;
use crate::present::Presenter;
use crate::present_log::PresentLog;
use crate::present_log::PresentOutcome;
use crate::rescue_win::RescueWin;
use crate::resize_gate::Moving;
use crate::resize_gate::ResizeGate;
use crate::resize_gate::Settled;
use crate::resize_gate::apply_live_scale;
use crate::resize_gate::request_for_scale;
use crate::session::Geometry;
use crate::session::Picture;
use crate::session::ResizeReq;
use crate::session::SessionStats;
use crate::session::UiCmd;
use crate::session::UiEvent;
use crate::session::driver::SessionEnd;
use crate::session::driver::SessionHandle;
use crate::session_set::Applied;
use crate::session_set::Presented;
use crate::session_set::SessionSet;
use crate::single_instance::Forward;
use crate::single_instance::win::Received;
use crate::stages::Screen;
use crate::stages::Stages;
use crate::stats_out::ChordsInfo;
use crate::stats_out::ClientStats;
use crate::stats_out::MonitorInfo;
use crate::stats_out::ResizeLog;
use crate::stats_out::SessionCounters;
use crate::stats_out::WindowInfo;
use crate::stats_out::end_name;
use crate::stats_out::session_entries;
use crate::strip::address::Act as AddressAct;
use crate::strip::address::Event as AddressEvent;
use crate::strip::dot_of;
use crate::strip::menu;
use crate::strip::menu::Command as MenuCommand;
use crate::strip::menu::Entry as MenuEntry;
use crate::strip::menu::ListRow;
use crate::strip::menu::RecentChoice;
use crate::strip::menu::RecentRow;
use crate::strip::menu::recent_menu;
use crate::strip::reveal::Pointer;
use crate::strip::ui::Action as StripAction;
use crate::strip::ui::Input as StripInput;
use crate::strip_win::Later;
use crate::strip_win::Popup;
use crate::strip_win::StripWin;
use crate::tabs::Effect;
use crate::tabs::SessionId;
use crate::tabs::ShownTitle;
use crate::tabs::Tabs;
use crate::waker::PostWaker;
use crate::waker::WM_APP_EVENT;
use crate::waker::WM_APP_FRAME;
use crate::waker::WM_APP_SWITCH;
use crate::window_input::View;
use crate::window_input::WindowInput;
use crate::yuv::GpuDeviceSlot;

/// Shared handle to the live presenter's GPU device for zero-copy decode.
pub type SharedGpu = GpuDeviceSlot;

/// The window class; `gwin-verify present` finds the window by it.
pub const CLASS_NAME: PCWSTR = w!("gliff-windows");
/// [`CLASS_NAME`] as text, for a search by class.
pub const CLASS_NAME_TEXT: &str = "gliff-windows";
/// The window menu's "Fullscreen" item (system command ids are multiples
/// of 16 below 0xF000).
pub const IDM_FULLSCREEN: usize = 0x0010;

const TIMER_SETTLE: usize = 1;
/// Presents while a drag's or a menu's modal loop runs in place of the
/// main loop.
const TIMER_MODAL: usize = 2;
const TIMER_CLOSE: usize = 3;
const TIMER_STATS: usize = 4;
const TIMER_GRAB: usize = 5;
/// The next tab retry (`Tabs::next_due`); re-armed after every event.
const TIMER_RETRY: usize = 6;
/// The modal timer: about one 60 Hz frame.
const MODAL_TICK: Duration = Duration::from_millis(16);
/// How long a closing window waits for the session's Bye.
const CLOSE_WAIT: Duration = Duration::from_secs(3);
/// `WM_ENDSESSION` can arrive more than once. The exit line is written once.
static WINDOWS_ENDING_LOGGED: AtomicBool = AtomicBool::new(false);
/// How often the stats file is rewritten.
pub const STATS_EVERY: Duration = Duration::from_secs(1);

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static DEFERRED: RefCell<Vec<Deferred>> = const { RefCell::new(Vec::new()) };
}

/// A message that arrived while an arm held the state.
#[derive(Clone, Copy)]
enum Deferred {
    Size,
    Destroy,
    /// `WM_ENDSESSION` (the session is ending): the rest of the shutdown,
    /// after the lock setting was already put back at once.
    EndSession,
    /// `WM_POWERBROADCAST`: the computer goes to sleep (`true`) or woke.
    Power(bool),
    /// `WM_SETFOCUS` (`true`) or `WM_KILLFOCUS` (`false`).
    Focus(bool),
}

/// What the starter records for each session it starts, for its view.
pub struct Launched {
    /// The request the session starts with, logged at `Connected`.
    pub initial: ResizeReq,
    /// The machine this session was opened to, kept for the stats line
    /// written after the session has ended.
    pub target: String,
    pub waker: Arc<PostWaker>,
    /// The connection choices the session started with, so the tab menu can
    /// tell when the saved choice has changed since.
    pub running: crate::machine_choices::Running,
}

/// The starter's notes for the window: filled when a session starts, emptied
/// when the window makes the view.
pub type LaunchBook = Rc<RefCell<BTreeMap<SessionId, Launched>>>;

/// The two files the window keeps up to date.
pub struct Files {
    pub config: ConfigFile,
    pub history: HistoryFile,
}

/// What the window keeps for one session: everything that must not leak from
/// one session into the next.
struct SessionView {
    stream: crate::stream_stats::StreamSampler,
    /// The machine this session was opened to.
    target: String,
    waker: Arc<PostWaker>,
    gate: ResizeGate,
    cursor: RemoteCursor,
    /// The request the session started with, logged at `Connected`.
    initial: ResizeReq,
    /// The last StreamConfig's fps cap, for the stats file.
    fps_cap: u32,
    /// The view of the last picture shown, for redraws.
    shown_view: Option<(u32, u32)>,
    /// The geometry of the last picture shown, for the pointer.
    shown_geometry: Option<Geometry>,
    /// The picture shown last, kept to show again when the user comes back
    /// to this session and no newer one is waiting.
    last: Option<Picture>,
    /// `last` must be presented again (the view was just switched to).
    repeat: bool,
    /// The session is re-syncing its display; the title says so while this
    /// session is the shown one.
    resyncing: bool,
    /// The connection choices this session runs with: the clipboard one
    /// follows the menu while the session runs.
    running: crate::machine_choices::Running,
    /// The session started with its clipboard engine, so sharing can be
    /// turned off and on again in place.
    started_sharing: bool,
    /// The server listed `lock-state`. Caps Lock and Num Lock follow Windows.
    lock_sync: bool,
}

impl SessionView {
    fn new(launched: Launched) -> Self {
        Self {
            stream: crate::stream_stats::StreamSampler::new(Instant::now()),
            target: launched.target,
            waker: launched.waker,
            gate: ResizeGate::new(launched.initial, launched.running.effective_scale()),
            cursor: RemoteCursor::new(),
            initial: launched.initial,
            fps_cap: 0,
            shown_view: None,
            shown_geometry: None,
            last: None,
            repeat: false,
            resyncing: false,
            running: launched.running,
            started_sharing: launched.running.share_clipboard,
            lock_sync: false,
        }
    }
}

/// Which of Windows' modal loops runs in place of the main loop.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ModalKind {
    /// A drag or resize of the window (`WM_ENTERSIZEMOVE`).
    SizeMove,
    /// A popup or window menu (`WM_ENTERMENULOOP`).
    Menu,
}

/// A modal loop under way: which, when it began, and the pictures shown
/// since.
struct Modal {
    kind: ModalKind,
    began: Instant,
    shown: u32,
}

/// Everything the UI thread owns.
pub struct App {
    hwnd: HWND,
    /// The monitor and window rect at the last live stats write: the
    /// final file is written after `DestroyWindow`, when the window can
    /// no longer be asked.
    screen: RefCell<(MonitorInfo, (i32, i32, u32, u32))>,
    adapter_choice: AdapterChoice,
    presenter: Option<Presenter>,
    /// The tabs and what each wants.
    tabs: Tabs,
    /// The running sessions.
    set: SessionSet<SessionHandle>,
    launched: LaunchBook,
    files: Files,
    rules: Rc<Rules>,
    views: BTreeMap<SessionId, SessionView>,
    /// The session whose picture the window shows.
    shown: Option<SessionId>,
    /// Sessions that are over, with how they ended.
    finals: Vec<(SessionId, SessionEnd)>,
    /// Stats lines for those sessions. The live list drops a session as
    /// soon as it ends, which is before the exit write for a run that
    /// closed after a handful of frames.
    closed_sessions: Vec<crate::stats_out::SessionEntry>,
    /// Sessions that never started.
    start_failures: u32,
    stages: Stages,
    log: PresentLog,
    resizes: ResizeLog,
    fullscreen: Fullscreen,
    /// The tab strip above the picture.
    pub(crate) strip: StripWin,
    /// The failure panel over the picture of a tab that gave up.
    pub(crate) panel: PanelWin,
    /// The one-time Win+L rescue box over the picture.
    pub(crate) rescue: RescueWin,
    prompt: Prompt,
    /// The tab whose panel Close hid, until it is shown again.
    panel_dismissed: Option<crate::tabs::TabId>,
    /// Where the log and ssh's logs are, for Details.
    log_dir: PathBuf,
    started: Instant,
    /// The client size last seen, to tell a change from a repeat.
    client: (u32, u32),
    dpi: u32,
    monitor: HMONITOR,
    input: WindowInput,
    chords: ChordsInfo,
    /// The waitable was signalled and not yet used by a `Present`.
    ready: bool,
    /// One of Windows' modal loops runs in place of the main loop.
    modal: Option<Modal>,
    /// `WM_CLOSE` sent Bye to every session; the window goes when they are
    /// over or the close timer fires.
    closing: bool,
    /// Why the window is closing, once a close or a destroy has been seen.
    close_cause: Option<ClientExit>,
    /// The title last passed to `SetWindowTextW`.
    title: ShownTitle,
    typing_sent: Last<bool>,
    connected_sent: Last<bool>,
    retry_armed: Last<Option<Instant>>,
    stats_out: Option<PathBuf>,
    show_stats: bool,
    gpu_share: SharedGpu,
    frame_report: Option<PathBuf>,
    exit_after_frames: Option<u64>,
    decoded: crate::e2e_report::FrameReport,
}

/// What `App::new` needs.
pub struct AppParts {
    pub hwnd: HWND,
    pub adapter_choice: AdapterChoice,
    pub presenter: Presenter,
    pub gpu_share: SharedGpu,
    pub tabs: Tabs,
    pub set: SessionSet<SessionHandle>,
    pub launched: LaunchBook,
    pub files: Files,
    /// What each machine runs with; the tab menu shows it.
    pub rules: Rc<Rules>,
    pub chords: ChordsInfo,
    pub stats_out: Option<PathBuf>,
    pub frame_report: Option<PathBuf>,
    pub exit_after_frames: Option<u64>,
    pub started: Instant,
    pub input: WindowInput,
    pub strip: StripWin,
    pub panel: PanelWin,
    pub rescue: RescueWin,
    pub log_dir: PathBuf,
}

impl App {
    pub fn new(parts: AppParts) -> Self {
        let hwnd = parts.hwnd;
        let prompt = Prompt::new(parts.files.config.win_l_prompt_dismissed());
        Self {
            hwnd,
            adapter_choice: parts.adapter_choice,
            presenter: Some(parts.presenter),
            tabs: parts.tabs,
            set: parts.set,
            launched: parts.launched,
            files: parts.files,
            rules: parts.rules,
            views: BTreeMap::new(),
            shown: None,
            finals: Vec::new(),
            closed_sessions: Vec::new(),
            start_failures: 0,
            stages: Stages::new(),
            log: PresentLog::new(parts.started),
            resizes: ResizeLog::default(),
            fullscreen: Fullscreen::default(),
            strip: parts.strip,
            panel: parts.panel,
            rescue: parts.rescue,
            prompt,
            panel_dismissed: None,
            log_dir: parts.log_dir,
            started: parts.started,
            client: picture_size(hwnd),
            dpi: window_dpi(hwnd),
            monitor: window_monitor(hwnd),
            input: parts.input,
            chords: parts.chords,
            ready: false,
            modal: None,
            closing: false,
            close_cause: None,
            title: ShownTitle::new(),
            typing_sent: Last::new(),
            connected_sent: Last::new(),
            retry_armed: Last::new(),
            stats_out: parts.stats_out,
            show_stats: false,
            gpu_share: parts.gpu_share,
            screen: RefCell::new((MonitorInfo::default(), (0, 0, 0, 0))),
            frame_report: parts.frame_report,
            exit_after_frames: parts.exit_after_frames,
            decoded: crate::e2e_report::FrameReport::default(),
        }
    }

    /// Runs the start-up effects (the sessions of the command line and of the
    /// last run) once the state is installed.
    pub fn begin(&mut self, effects: Vec<Effect>) {
        self.apply(effects);
        self.sync_strip();
    }

    fn ms(&self, now: Instant) -> u64 {
        elapsed_ms(self.started, now)
    }

    /// The handle to wait on with messages, while a present is wanted.
    pub fn wait_handle(&self) -> Option<windows::Win32::Foundation::HANDLE> {
        match (&self.presenter, self.ready) {
            (Some(p), false) => Some(p.waitable()),
            _ => None,
        }
    }

    /// The main loop's wait saw the waitable.
    pub fn on_waitable(&mut self) {
        self.ready = true;
    }

    /// Events, then a picture if one is due: after every wake of the main
    /// loop and on the size-move timer.
    pub fn pump(&mut self) {
        self.drain_events();
        self.present_due();
    }

    fn update_stage(&mut self, now: Instant) {
        self.log.stage(self.stages.current(now), now);
    }

    /// Runs effects and then what they asked of the window.
    fn apply(&mut self, effects: Vec<Effect>) {
        let applied = self.set.run(&mut self.tabs, effects);
        self.after(applied);
    }

    /// Takes every session's queued events and lets the model answer.
    fn drain_events(&mut self) {
        for view in self.views.values() {
            view.waker.take_event();
        }
        let applied = self.set.poll(&mut self.tabs);
        self.after(applied);
        if self.closing && self.set.running() == 0 {
            self.destroy();
        }
    }

    fn after(&mut self, applied: Applied) {
        self.adopt_launched();
        self.start_failures += u32::try_from(applied.failed.len()).unwrap_or(u32::MAX);
        for (session, event) in applied.events {
            let connected_here =
                matches!(event, UiEvent::Connected(_)) && self.shown == Some(session);
            self.on_event(session, event);
            if connected_here {
                self.address_event(AddressEvent::Connected);
            }
        }
        if applied.persist {
            self.persist();
        }
        for host in applied.recorded {
            self.record(host);
        }
        match applied.presented {
            Some(Presented::Session(session)) => self.show(Some(session)),
            Some(Presented::Nothing) => self.show(None),
            None => {}
        }
        for (session, end) in applied.ended {
            self.on_session_over(session, end);
        }
        if applied.leave_fullscreen {
            self.leave_fullscreen();
        }
        self.refresh_title();
        self.arm_retry_timer();
        self.sync_strip();
    }

    /// One timer for the earliest waiting retry, set again after every event
    /// so a retry that an event moved is never missed. The timer fires a
    /// poll, which starts what is due. A closing window starts no retry, so
    /// it sets none.
    fn arm_retry_timer(&mut self) {
        let due = self.tabs.next_due().filter(|_| !self.closing);
        if !self.retry_armed.update(due) {
            return;
        }
        match due {
            Some(at) => self.set_timer(TIMER_RETRY, at.saturating_duration_since(Instant::now())),
            None => self.kill_timer(TIMER_RETRY),
        }
    }

    /// Makes the view of every session the starter started since.
    fn adopt_launched(&mut self) {
        let launched = std::mem::take(&mut *self.launched.borrow_mut());
        for (session, launched) in launched {
            self.views.insert(session, SessionView::new(launched));
        }
    }

    fn on_event(&mut self, session: SessionId, event: UiEvent) {
        let now = Instant::now();
        let ms = self.ms(now);
        let shown = self.shown == Some(session);
        let config_changed = matches!(&event, UiEvent::StreamConfig(_));
        let mut sync_locks = false;
        let Some(view) = self.views.get_mut(&session) else {
            return;
        };
        match event {
            UiEvent::Connected(info) => {
                crate::logging::line(&format!(
                    "session {}: connected: output {:?}, headless {}",
                    session.get(),
                    info.output,
                    info.headless
                ));
                view.cursor.connected(Desktop::from_headless(info.headless));
                if shown {
                    let initial = view.initial;
                    self.resizes.sent(initial, ms);
                }
            }
            UiEvent::StreamConfig(config) => {
                let g = config.geometry;
                crate::logging::line(&format!(
                    "session {}: stream config: view {}x{}, stream {}x{}, scale {}, cap {} fps, {:?}, encoder {}",
                    session.get(),
                    g.view.0,
                    g.view.1,
                    g.stream.0,
                    g.stream.1,
                    g.scale_milli,
                    config.fps_cap,
                    config.chroma,
                    config.pipeline.map_or("unstated", |p| p.label())
                ));
                view.fps_cap = config.fps_cap;
                if shown {
                    self.resizes.on_config(g.view, g.scale_milli, ms);
                }
            }
            UiEvent::Cursor(image) => view.cursor.shape(&image),
            UiEvent::Resyncing => {
                crate::logging::line(&format!("session {}: resync: started", session.get()));
                view.resyncing = true;
            }
            UiEvent::Resynced => {
                crate::logging::line(&format!(
                    "session {}: resync: pictures are flowing again",
                    session.get()
                ));
                view.resyncing = false;
            }
            UiEvent::GrabReleased => {
                if shown {
                    self.input.grab_released();
                }
            }
            UiEvent::LockSync => {
                view.lock_sync = true;
                sync_locks = true;
            }
            UiEvent::Ended(_) => {}
        }
        if sync_locks {
            self.send_locks(session);
            if shown {
                crate::input::set_pass_lock_toggles(true);
            }
        }
        if shown && config_changed && self.sync_overlay() {
            self.redraw();
        }
    }

    /// A session is over and joined: keep how it ended, drop its view.
    fn on_session_over(&mut self, session: SessionId, end: SessionEnd) {
        let target = self
            .views
            .get(&session)
            .map(|view| view.target.clone())
            .unwrap_or_default();
        let sample = self
            .views
            .get(&session)
            .and_then(|view| view.stream.latest().cloned());
        let (status, retries) = match self.tabs.tab_of(session) {
            Some(tab) => (
                crate::stats_out::status_name(tab.status()).to_owned(),
                u32::from(tab.retries()),
            ),
            None => ("stopped".to_owned(), 0),
        };
        self.closed_sessions.push(crate::stats_out::closed_entry(
            session.get(),
            &target,
            self.shown == Some(session),
            &status,
            retries,
            &end.stats,
            sample,
        ));
        self.views.remove(&session);
        if self.shown == Some(session) {
            self.shown = None;
            crate::input::set_pass_lock_toggles(false);
        }
        self.finals.push((session, end));
    }

    /// The Windows toggles, to this session even when another tab is shown.
    fn send_locks(&self, session: SessionId) {
        let (caps, num) = self.input.lock_state();
        if let Some(handle) = self.set.get(session) {
            handle.send(UiCmd::Locks { caps, num });
        }
    }

    /// The window shows `session` (or nothing): point the input at it, catch
    /// its size up with the window, and draw its picture.
    fn show(&mut self, session: Option<SessionId>) {
        let changed = self.shown != session;
        self.shown = session;
        if changed {
            self.input.switched();
        }
        let mut has_last = false;
        if let Some(view) = session.and_then(|id| self.views.get_mut(&id)) {
            view.waker.take_frame();
            view.repeat = view.last.is_some();
            has_last = view.repeat;
            let now = Instant::now();
            if let Some(delay) = view.gate.on_size(self.client, self.dpi, Moving::Free, now) {
                self.set_timer(TIMER_SETTLE, delay);
            }
        }
        self.sync_overlay();
        let pass = session
            .and_then(|id| self.views.get(&id))
            .is_some_and(|view| view.lock_sync);
        crate::input::set_pass_lock_toggles(pass);
        if changed && pass {
            self.input.report_locks();
        }
        let drawn = self.present_due();
        if !drawn && !has_last {
            self.redraw();
        }
    }

    /// Puts the shown machine on the top-level window. Runs from `after` on
    /// the UI thread, so a switch, a connect, a disconnect, an open, a close
    /// or a new label on the shown tab is applied with that event.
    /// `SetWindowTextW` runs only when the text changed.
    fn refresh_title(&mut self) {
        let resyncing = self
            .shown
            .and_then(|id| self.views.get(&id))
            .is_some_and(|view| view.resyncing);
        let text = crate::tabs::shown_title(&self.tabs, resyncing);
        let Some(next) = self.title.set(&text) else {
            return;
        };
        let wide = HSTRING::from(next);
        // SAFETY: our window; the string outlives the call.
        let _ = unsafe { SetWindowTextW(self.hwnd, &wide) };
    }

    /// Syncs the live tab set into `config` and writes `config.toml`.
    /// Errors are logged, never fatal.
    fn save_config(&mut self, what: &str) {
        *self.files.config.tabs_mut() = self.tabs.tab_set();
        if let Err(e) = self.files.config.save() {
            crate::logging::line(&format!("config: {what} not saved: {e}"));
        }
    }

    /// The tab set, saved. Errors are logged, never fatal.
    fn persist(&mut self) {
        self.save_config("tabs");
    }

    fn record(&mut self, host: HostTarget) {
        if let Err(e) = self.files.history.record(host) {
            crate::logging::line(&format!("recent hosts not saved: {e}"));
        }
    }

    /// A switch chord completed on the hook thread.
    fn on_switch(&mut self, word: usize) {
        if self.closing {
            return;
        }
        if let Some(to) = switch_of_word(word) {
            let effects = self.tabs.switch(to);
            self.apply(effects);
        }
    }

    /// A later launch handed us its request.
    fn on_copy_data(&mut self, lparam: LPARAM) -> Option<LRESULT> {
        // SAFETY: lparam is the one of the WM_COPYDATA being handled.
        match unsafe { crate::single_instance::win::receive(lparam) } {
            Received::Foreign => None,
            Received::Refused(e) => {
                crate::logging::line(&format!("a hand-over was refused: {e}"));
                Some(LRESULT(0))
            }
            Received::Request(forward) => {
                if !self.closing {
                    if let Forward::Open(targets) = forward {
                        for target in targets {
                            crate::logging::line(&format!("hand-over: open {target}"));
                            let effects = self.tabs.open(&target);
                            self.apply(effects);
                        }
                    }
                    self.bring_to_front();
                    self.take_focus_after_hand_over();
                }
                Some(LRESULT(1))
            }
        }
    }

    fn bring_to_front(&self) {
        // SAFETY: our window.
        unsafe {
            if IsIconic(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    /// After a hand-over, ask Windows whether this window is in front and
    /// has the keyboard. Restore and `SetForegroundWindow` send
    /// `WM_SETFOCUS` while this arm still holds the state; the re-check
    /// takes the grab when that message was missed, and does nothing when
    /// Windows left another window in front.
    fn take_focus_after_hand_over(&mut self) {
        if self.input.grab().holds_keyboard_after_hand_over() {
            self.apply_keyboard_focus(true);
        }
    }

    /// Present the shown session's picture if the waitable allows and the
    /// window has an area. True when a picture was drawn.
    fn present_due(&mut self) -> bool {
        if !self.ready || self.client.0 == 0 || self.client.1 == 0 {
            return false;
        }
        let Some(id) = self.shown else {
            return false;
        };
        let Some(link) = self.set.get(id) else {
            return false;
        };
        let slot = Arc::clone(link.slot());
        let (client, dpi, top) = (self.client, self.dpi, self.top());
        let Some(view) = self.views.get_mut(&id) else {
            return false;
        };
        view.waker.take_frame();
        let Some(presenter) = self.presenter.as_mut() else {
            return false;
        };
        let (picture, repeat) = match slot.take() {
            Some(picture) => (picture, false),
            None if view.repeat => match view.last.take() {
                Some(picture) => (picture, true),
                None => return false,
            },
            None => return false,
        };
        let observed = if repeat {
            None
        } else if self.frame_report.is_some() {
            Some(crate::e2e_report::sample(&picture))
        } else if self.exit_after_frames.is_some() {
            Some(crate::e2e_report::sample_metadata(&picture))
        } else {
            None
        };
        view.repeat = false;
        let shown_view = picture.geometry.view;
        let (viewport, filter) = placement(shown_view, client, dpi, top);
        let outcome = match presenter.present(&picture.frame, viewport, filter) {
            Ok(outcome) => outcome,
            Err(e) => {
                crate::logging::line(&format!("present failed: {e}"));
                PresentOutcome::DeviceLost
            }
        };
        self.ready = false;
        let now = Instant::now();
        let ms = elapsed_ms(self.started, now);
        self.log.stage(self.stages.current(now), now);
        if !repeat {
            self.log
                .record(picture.frame.decoded_at(), now, outcome, slot.dropped());
        }
        if outcome == PresentOutcome::Shown {
            view.shown_view = Some(shown_view);
            view.shown_geometry = Some(picture.geometry);
        }
        view.last = Some(picture);
        match outcome {
            PresentOutcome::Shown => {
                self.stages.on_shown(shown_view);
                self.resizes.on_picture(shown_view, ms);
                self.log.stage(self.stages.current(now), now);
            }
            PresentOutcome::Occluded => {}
            PresentOutcome::DeviceLost => self.recreate(),
        }
        if let Some(modal) = &mut self.modal {
            modal.shown += 1;
        }
        if let Some(observed) = observed {
            self.note_decoded(&observed);
        }
        true
    }

    /// Counts a decoded picture, rewrites `--frame-report`, and closes
    /// after `--exit-after-frames`.
    fn note_decoded(&mut self, observed: &crate::e2e_report::Sample) {
        if self.frame_report.is_none() && self.exit_after_frames.is_none() {
            return;
        }
        self.decoded = self.decoded.push(observed);
        if let Some(path) = &self.frame_report
            && let Err(error) = self.decoded.write(path)
        {
            crate::logging::line(&format!("frame report: {error}"));
        }
        if !self.closing
            && crate::e2e_report::exit_reached(self.decoded.frames, self.exit_after_frames)
        {
            self.on_close();
        }
    }

    /// Show the last picture again (or black): paint, resize, drag.
    fn redraw(&mut self) {
        let shown_view = self.shown_view();
        let top = self.top();
        let Some(presenter) = self.presenter.as_mut() else {
            return;
        };
        let (viewport, filter) = match shown_view {
            Some(view) => placement(view, self.client, self.dpi, top),
            None => (
                Viewport {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 0,
                },
                Filter::Point,
            ),
        };
        self.ready = false;
        match presenter.redraw(viewport, filter) {
            Ok(PresentOutcome::DeviceLost) => self.recreate(),
            Ok(_) => {}
            Err(e) => {
                crate::logging::line(&format!("redraw failed: {e}"));
                self.recreate();
            }
        }
    }

    /// The shown session's view of the window, if a session is shown.
    fn view(&self) -> Option<&SessionView> {
        let id = self.shown?;
        self.views.get(&id)
    }

    /// The shown session's view of the window, if a session is shown.
    fn view_mut(&mut self) -> Option<&mut SessionView> {
        let id = self.shown?;
        self.views.get_mut(&id)
    }

    fn shown_view(&self) -> Option<(u32, u32)> {
        self.views.get(&self.shown?)?.shown_view
    }

    /// A lost device: drop the presenter (and its swap chain) and build
    /// a new one on the same window. The session is untouched.
    fn recreate(&mut self) {
        crate::logging::line("device lost: recreating the presenter");
        self.presenter = None;
        self.ready = false;
        match Presenter::new(self.hwnd, client_size(self.hwnd), self.adapter_choice) {
            Ok(presenter) => {
                self.gpu_share.set(presenter.gpu_device());
                self.presenter = Some(presenter);
                for id in self.set.sessions() {
                    if let Some(link) = self.set.get(id) {
                        link.send(UiCmd::RequestKeyframe);
                    }
                }
            }
            Err(e) => {
                self.gpu_share.set(None);
                crate::logging::line(&format!("presenter recreate failed: {e}"));
            }
        }
        self.sync_overlay();
    }

    fn send_resize(&mut self, req: ResizeReq) {
        let now = Instant::now();
        crate::logging::line(&format!(
            "resize sent: {}x{} at scale {}",
            req.width, req.height, req.scale
        ));
        if let Some(link) = self.shown.and_then(|id| self.set.get(id)) {
            link.send(UiCmd::Resize(req));
        }
        self.resizes.sent(req, self.ms(now));
        self.stages.on_resize(req, now);
        self.update_stage(now);
    }

    fn on_size(&mut self) {
        let full = client_size(self.hwnd);
        if full.0 == 0 || full.1 == 0 {
            return;
        }
        self.sync_strip();
        let client = picture_size(self.hwnd);
        let now = Instant::now();
        let changed = client != self.client;
        self.client = client;
        if let Some(presenter) = self.presenter.as_mut()
            && let Err(e) = presenter.resize(full)
        {
            crate::logging::line(&format!("ResizeBuffers failed: {e}"));
            self.recreate();
        }
        self.sync_overlay();
        self.redraw();
        if changed {
            let scale = self.view().map_or(Scale::Auto, |view| view.gate.scale());
            self.stages
                .on_resize(request_for_scale(client, self.dpi, scale), now);
            self.update_stage(now);
        }
        let (dpi, moving) = (self.dpi, self.moving());
        if let Some(delay) = self
            .view_mut()
            .and_then(|view| view.gate.on_size(client, dpi, moving, now))
        {
            self.set_timer(TIMER_SETTLE, delay);
        }
    }

    fn on_settle_timer(&mut self) {
        self.kill_timer(TIMER_SETTLE);
        let Some(view) = self.view_mut() else {
            return;
        };
        match view.gate.on_settle(Instant::now()) {
            Settled::Send(req) => self.send_resize(req),
            Settled::Wait(delay) => self.set_timer(TIMER_SETTLE, delay),
            Settled::Nothing => {}
        }
    }

    /// Whether a drag or resize of the window is under way.
    fn moving(&self) -> Moving {
        match &self.modal {
            Some(modal) if modal.kind == ModalKind::SizeMove => Moving::InSizeMove,
            _ => Moving::Free,
        }
    }

    fn on_exit_size_move(&mut self) {
        self.on_exit_modal(ModalKind::SizeMove);
        let (client, dpi) = (self.client, self.dpi);
        let req = if window_monitor(self.hwnd) != self.monitor {
            self.on_screen_moved(client, dpi)
        } else {
            self.view_mut()
                .and_then(|view| view.gate.on_exit_size_move(client, dpi))
        };
        if let Some(req) = req {
            self.send_resize(req);
        }
    }

    /// A modal loop starves the main loop: poll the waitable and present
    /// from here.
    fn on_modal_tick(&mut self) {
        self.poll_waitable();
        self.drain_events();
        self.present_due();
    }

    /// Sets `ready` if the waitable is signalled, without waiting.
    fn poll_waitable(&mut self) {
        if !self.ready
            && let Some(presenter) = &self.presenter
        {
            // SAFETY: the presenter's own waitable, polled without waiting.
            let event = unsafe { WaitForSingleObjectEx(presenter.waitable(), 0, false) };
            self.ready = event == WAIT_OBJECT_0;
        }
    }

    /// A drag began or a menu opened: Windows runs its own message loop
    /// until it ends, so the main loop no longer waits on the waitable.
    fn on_enter_modal(&mut self, kind: ModalKind) {
        self.modal = Some(Modal {
            kind,
            began: Instant::now(),
            shown: 0,
        });
        self.set_timer(TIMER_MODAL, MODAL_TICK);
    }

    fn on_exit_modal(&mut self, kind: ModalKind) {
        if !self.modal.as_ref().is_some_and(|modal| modal.kind == kind) {
            return;
        }
        self.kill_timer(TIMER_MODAL);
        if let Some(Modal { kind, began, shown }) = self.modal.take() {
            let ms = began.elapsed().as_millis();
            crate::logging::line(&match kind {
                ModalKind::Menu => {
                    format!("menu: {shown} pictures shown in {ms} ms while it was open")
                }
                ModalKind::SizeMove => {
                    format!("move: {shown} pictures shown in {ms} ms while dragging")
                }
            });
        }
    }

    fn on_dpi_changed(&mut self, dpi: u32, suggested: RECT) {
        self.dpi = dpi;
        // SAFETY: our window; the rect is the one Windows suggested. The
        // WM_SIZE this sends is deferred and handled after this arm.
        let moved = unsafe {
            SetWindowPos(
                self.hwnd,
                None,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
        if let Err(e) = moved {
            crate::logging::line(&format!("WM_DPICHANGED SetWindowPos failed: {e}"));
        }
        crate::app_icon::apply(self.hwnd, crate::app_icon::load(dpi));
        self.sync_strip();
        let client = picture_size(self.hwnd);
        if let Some(req) = self.on_screen_moved(client, dpi) {
            self.send_resize(req);
        }
    }

    /// The window moved to another screen: adopt each live Own screen
    /// session's saved scale, sending an immediate resize for the shown
    /// session and updating hidden sessions for when they are shown again.
    fn on_screen_moved(&mut self, client: (u32, u32), dpi: u32) -> Option<ResizeReq> {
        self.monitor = window_monitor(self.hwnd);
        let scales: Vec<(SessionId, Scale)> = self
            .views
            .iter()
            .map(|(&session, view)| {
                let scale = match view.running.screen {
                    crate::cli::Screen::Own => self
                        .tabs
                        .iter()
                        .find(|tab| tab.session() == Some(session))
                        .map_or(view.running.scale, |tab| {
                            self.rules.connection(tab.target()).scale
                        }),
                    crate::cli::Screen::Mirror => Scale::Auto,
                };
                (session, scale)
            })
            .collect();
        let mut req = None;
        for (session, scale) in scales {
            let Some(view) = self.views.get_mut(&session) else {
                continue;
            };
            if view.running.screen == crate::cli::Screen::Own {
                view.running.scale = scale;
            }
            if self.shown == Some(session) {
                req = view.gate.on_dpi_changed(client, dpi, scale);
            } else {
                view.gate.set_scale(scale);
            }
        }
        req
    }

    fn toggle_fullscreen(&mut self) {
        // Platform: SetWindowPos sends WM_SIZE before it returns.
        match self.fullscreen.toggle(self.hwnd) {
            Ok(screen) => {
                crate::logging::line(&format!("fullscreen: {screen:?}"));
                self.stages.on_screen(screen);
                self.update_stage(Instant::now());
            }
            Err(e) => crate::logging::line(&format!("fullscreen toggle failed: {e}")),
        }
    }

    fn leave_fullscreen(&mut self) {
        // Platform: SetWindowPos sends WM_SIZE before it returns.
        match self.fullscreen.leave(self.hwnd) {
            Ok(true) => {
                crate::logging::line("fullscreen: Windowed (session ended)");
                self.stages.on_screen(Screen::Windowed);
                self.update_stage(Instant::now());
            }
            Ok(false) => {}
            Err(e) => crate::logging::line(&format!("fullscreen leave failed: {e}")),
        }
    }

    /// The strip's height above the picture, 0 in full screen.
    fn top(&self) -> u32 {
        u32::try_from(self.strip.height()).unwrap_or(0)
    }

    /// Fits the strip to the window, the scale and the tabs, and draws it.
    fn sync_strip(&mut self) {
        let fullscreen = self.fullscreen.screen() == Screen::Fullscreen;
        let acts = self.strip.address.tabs_changed(self.tabs.len());
        self.run_address_acts(acts);
        self.strip.sync(&self.tabs, self.dpi, fullscreen);
        self.strip.hold_bar(self.strip.address.is_open());
        self.sync_panel();
        self.sync_rescue();
        let typing = self.strip.address.typing();
        if self.typing_sent.update(typing) {
            self.input.grab_mut().typing(typing);
        }
        let connected = self
            .tabs
            .shown()
            .and_then(|id| self.tabs.tab(id))
            .is_some_and(|tab| matches!(tab.status(), crate::tabs::Status::Streaming));
        if self.connected_sent.update(connected) {
            self.input.grab_mut().set_connected(connected);
        }
        self.sync_win_l();
    }

    /// Shows the failure panel over the picture while the shown tab has
    /// given up with a failure, and hides it otherwise.
    fn sync_panel(&mut self) {
        let shown = self.tabs.shown().and_then(|id| self.tabs.tab(id));
        let failed = shown.and_then(|tab| {
            let failure = tab.failure()?;
            Some((tab.id(), failure_panel::content(failure, tab.target())))
        });
        if self.panel_dismissed.is_some() && self.panel_dismissed != failed.as_ref().map(|f| f.0) {
            self.panel_dismissed = None;
        }
        let content = failed
            .filter(|(id, _)| Some(*id) != self.panel_dismissed)
            .map(|(_, content)| content);
        let top = i32::try_from(self.top()).unwrap_or(0);
        let (width, height) = client_size(self.hwnd);
        let (width, height) = (
            i32::try_from(width).unwrap_or(0),
            i32::try_from(height).unwrap_or(0),
        );
        self.panel.show(
            content.as_ref(),
            (0, top, width, (height - top).max(0)),
            self.dpi,
        );
    }

    /// A click on the failure panel: what the button or link under it does.
    pub(crate) fn panel_click(&mut self, x: i32, y: i32) {
        let Some((action, layout)) = self.panel.click_at(x, y) else {
            return;
        };
        let Some(id) = self.tabs.shown() else {
            return;
        };
        let button = match action {
            PanelAction::Primary => layout.primary_button(),
            PanelAction::Details => Button::Details,
            PanelAction::Guide => {
                if let Some(guide) = layout.guide() {
                    crate::panel_win::open(&failure_panel::guide_url(guide));
                }
                return;
            }
        };
        match button {
            Button::TryAgain | Button::CheckAgain => {
                let effects = self.tabs.reconnect(id);
                self.apply(effects);
            }
            Button::EditAddress => {
                let target = self.tabs.tab(id).map(|tab| tab.target().to_string());
                self.address_event(AddressEvent::Open);
                if let Some(target) = target {
                    self.address_event(AddressEvent::Pick(target));
                }
            }
            Button::OpenOptionalFeatures => crate::panel_win::open("ms-settings:optionalfeatures"),
            Button::Close => {
                self.panel_dismissed = Some(id);
                self.sync_panel();
            }
            Button::Details => crate::panel_win::open(&self.log_dir.to_string_lossy()),
        }
    }

    /// Shows or hides the Win+L rescue box.
    fn sync_rescue(&mut self) {
        let top = i32::try_from(self.top()).unwrap_or(0);
        let (width, height) = client_size(self.hwnd);
        let (width, height) = (
            i32::try_from(width).unwrap_or(0),
            i32::try_from(height).unwrap_or(0),
        );
        self.rescue.show(
            self.prompt.showing(),
            (0, top, width, (height - top).max(0)),
            self.dpi,
        );
    }

    /// A click on the rescue box.
    pub(crate) fn rescue_click(&mut self, x: i32, y: i32) {
        match self.rescue.click_at(x, y) {
            Some(crate::lock_rescue::Action::Enable) => {
                self.prompt.enable();
                self.set_send_win_l(true);
            }
            Some(crate::lock_rescue::Action::Dismiss) => {
                self.prompt.dismiss();
                self.files.config.dismiss_win_l_prompt();
                self.save_config("Win+L prompt dismissal");
                self.sync_rescue();
            }
            None => {}
        }
    }

    /// Writes *Send Win+L* globally, applies it to every tab, and saves.
    fn set_send_win_l(&mut self, on: bool) {
        if self.rules.send_win_l_locked() {
            return;
        }
        let super_l = if on { SuperL::Registry } else { SuperL::Chord };
        self.files.config.settings_mut().super_l = Some(super_l);
        self.files.config.choices().borrow_mut().clear_send_win_l();
        self.rules.set_file_super_l(super_l);
        self.save_config("Send Win+L");
        self.prompt.send_win_l_changed(on);
        self.sync_win_l();
        self.sync_rescue();
    }

    fn prompt_now_ms(&self) -> u32 {
        u32::try_from(self.ms(Instant::now()) % (u64::from(u32::MAX) + 1)).unwrap_or(0)
    }

    fn note_grab_for_prompt(&mut self) {
        let now = self.prompt_now_ms();
        self.prompt.grab(self.input.grab().mode(), now);
    }

    fn note_session_lock(&mut self, locked: bool) {
        let now = self.prompt_now_ms();
        self.note_grab_for_prompt();
        if locked {
            let send = self.input.grab().send_win_l();
            self.prompt.locked(
                LockFacts {
                    send_win_l: send,
                    cli_locked: self.rules.send_win_l_locked(),
                    dismissed: self.prompt.dismissed()
                        || self.files.config.win_l_prompt_dismissed(),
                    grabbed: self.input.grab().mode() == crate::grab_state::HookMode::Grab,
                },
                now,
            );
        } else {
            self.prompt.unlocked();
        }
        self.sync_rescue();
    }

    /// One strip input. What it asks of the tabs is done here; the popups
    /// it asks for are returned, to be shown once the state is free.
    pub(crate) fn strip_input(&mut self, input: StripInput) -> Vec<Popup> {
        let actions = self.strip.input(input);
        let mut popups = Vec::new();
        for action in actions {
            match action {
                StripAction::Show(id) => self.strip_show(id),
                StripAction::Dot(id) => {
                    let command = self.tabs.tab(id).map(|tab| menu::dot_command(tab.status()));
                    if let Some(command) = command {
                        self.strip_command(command, id);
                    }
                }
                StripAction::Menu(id, at) => popups.push(Popup::Tab(id, at)),
                StripAction::Move { id, before } => {
                    let effects = self.tabs.move_tab(id, before);
                    self.apply(effects);
                }
                StripAction::Add => self.address_event(AddressEvent::Open),
                StripAction::Go => self.address_event(AddressEvent::Go),
                StripAction::List => {
                    self.address_event(AddressEvent::List(true));
                    popups.push(Popup::Recent);
                }
                StripAction::Chevron => popups.push(Popup::List),
                StripAction::Fullscreen => self.toggle_fullscreen(),
                StripAction::Stats => {
                    self.show_stats = !self.show_stats;
                    self.strip.invalidate();
                    self.sync_overlay();
                    self.redraw();
                }
                StripAction::Scroll(px) => self.strip.scroll_by(px),
            }
        }
        popups
    }

    pub(crate) fn strip_show(&mut self, id: crate::tabs::TabId) {
        let effects = self.tabs.click(id);
        self.apply(effects);
        self.strip.defer(Later::FocusMain);
    }

    /// The address bar's field or buttons reported something.
    pub(crate) fn address_event(&mut self, event: AddressEvent) {
        if self.closing {
            return;
        }
        let acts = self.strip.address.input(event, self.tabs.len());
        self.run_address_acts(acts);
        self.sync_strip();
    }

    fn run_address_acts(&mut self, acts: Vec<AddressAct>) {
        for act in acts {
            match act {
                AddressAct::Focus => self.strip.defer(Later::Focus),
                AddressAct::SetText(text) => self.strip.defer(Later::SetText(text)),
                AddressAct::FocusMain => self.strip.defer(Later::FocusMain),
                AddressAct::Connect(target) => {
                    crate::logging::line(&format!("address bar: open {target}"));
                    let effects = self.tabs.open(&target);
                    self.apply(effects);
                    self.strip.defer(Later::FocusMain);
                }
            }
        }
    }

    /// The rows of the recent-hosts menu.
    pub(crate) fn recent_rows(&self) -> Vec<RecentRow> {
        recent_menu(
            self.files.history.hosts().hosts(),
            self.files.history.remember(),
        )
    }

    /// The recent-hosts menu closed with this pick, or none.
    pub(crate) fn recent_chosen(&mut self, chosen: Option<RecentChoice>) {
        match chosen {
            Some(RecentChoice::Pick(host)) => {
                self.address_event(AddressEvent::List(false));
                self.address_event(AddressEvent::Pick(host.to_string()));
                return;
            }
            Some(RecentChoice::Forget(host)) => {
                if let Err(e) = self.files.history.forget(&host) {
                    crate::logging::line(&format!("recent hosts not saved: {e}"));
                }
            }
            Some(RecentChoice::Clear) => {
                if let Err(e) = self.files.history.clear() {
                    crate::logging::line(&format!("recent hosts not saved: {e}"));
                }
            }
            None => {}
        }
        self.address_event(AddressEvent::List(false));
    }

    pub(crate) fn tab_menu_entries(&self, id: crate::tabs::TabId) -> Option<Vec<MenuEntry>> {
        let tab = self.tabs.tab(id)?;
        let connection = self.rules.connection(tab.target());
        let live = tab
            .session()
            .and_then(|session| self.views.get(&session))
            .map(|view| &view.running);
        Some(menu::tab_menu(
            tab.status(),
            &connection,
            live,
            self.input.grab().win_l_unusable(),
            monitor_info(self.hwnd).refresh_hz,
        ))
    }

    pub(crate) fn strip_command(&mut self, command: MenuCommand, id: crate::tabs::TabId) {
        if command == MenuCommand::CopyAddress {
            if let Some(tab) = self.tabs.tab(id)
                && let Err(e) = crate::strip_win::copy_text(self.hwnd, &tab.target().to_string())
            {
                crate::logging::line(&format!("copy address failed: {e}"));
            }
            return;
        }
        if let MenuCommand::ShowAs(_)
        | MenuCommand::Scale(_)
        | MenuCommand::MaxFps(_)
        | MenuCommand::ShareClipboard(_)
        | MenuCommand::SharpColour(_)
        | MenuCommand::GpuDecode(_)
        | MenuCommand::SendWinL(_) = command
        {
            self.choose(command, id);
            return;
        }
        let effects = menu::run(command, id, &mut self.tabs);
        self.apply(effects);
    }

    /// A choice from the Connection settings submenu: kept for the tab's
    /// machine and saved at once. The screen, the colour and the decoder
    /// apply at the next connect. Scale on a live Own screen session is sent
    /// as a Resize on that session at once (a hidden tab keeps it until the
    /// tab is shown); a tab with no session uses it at the next connect.
    /// The clipboard applies to the tab's session at once. Send Win+L is
    /// global: it is written to `[settings] super_l` and applies to every
    /// tab at once. A row a flag has locked (or Scale in Mirror mode) is
    /// greyed in the menu and cannot get here; if it did, the rules would
    /// still ignore it.
    fn choose(&mut self, command: MenuCommand, id: crate::tabs::TabId) {
        let Some(machine) = self.tabs.tab(id).map(|tab| tab.target().clone()) else {
            return;
        };
        if matches!(command, MenuCommand::Scale(_))
            && self.rules.connection(&machine).screen == crate::cli::Screen::Mirror
        {
            return;
        }
        if let MenuCommand::SendWinL(send) = command {
            self.set_send_win_l(send);
            return;
        }
        {
            let mut book = self.files.config.choices().borrow_mut();
            match command {
                MenuCommand::ShowAs(screen) => book.set_screen(&machine, screen),
                MenuCommand::Scale(scale) => book.set_scale(&machine, scale),
                MenuCommand::MaxFps(max_fps) => book.set_max_fps(&machine, max_fps),
                MenuCommand::ShareClipboard(share) => book.set_share_clipboard(&machine, share),
                MenuCommand::SharpColour(sharp) => book.set_sharp_colour(&machine, sharp),
                MenuCommand::GpuDecode(gpu) => book.set_gpu_decode(&machine, gpu),
                _ => return,
            }
        }
        self.save_config("connection choice");
        match command {
            MenuCommand::ShareClipboard(_) => {
                self.share_now(id, self.rules.shares_clipboard(&machine));
            }
            MenuCommand::Scale(_) => self.scale_now(id, &machine),
            _ => {}
        }
    }

    /// A Scale pick on this tab's live Own screen session. The shown session
    /// sends a Resize now; a hidden one keeps the scale for when it is shown.
    /// Another tab's session is left as it is. A tab with no session has
    /// nothing to send; the saved choice is used at the next connect.
    fn scale_now(&mut self, id: crate::tabs::TabId, machine: &HostTarget) {
        let Some(tab_session) = self.tabs.tab(id).and_then(|tab| tab.session()) else {
            return;
        };
        let scale = self.rules.connection(machine).scale;
        let (client, dpi, shown) = (self.client, self.dpi, self.shown);
        let mut sent = None;
        let mut applied_to = None;
        for (&session, view) in &mut self.views {
            let before = view.running.scale;
            let screen = view.running.screen;
            let req = apply_live_scale(
                session == tab_session,
                &mut view.running,
                &mut view.gate,
                shown == Some(session),
                client,
                dpi,
                scale,
            );
            if session == tab_session
                && screen == crate::cli::Screen::Own
                && before != view.running.scale
            {
                applied_to = Some(session);
            }
            if let Some(req) = req {
                sent = Some(req);
            }
        }
        if let Some(session) = applied_to {
            crate::logging::line(&format!(
                "scale: live rescale to {} on session {}",
                scale.label(),
                session.get()
            ));
        }
        if let Some(req) = sent {
            self.send_resize(req);
        }
    }

    /// Hands the grab the Send Win+L switch of the shown tab's machine (off
    /// with no tab shown). Called with every strip sync, so a tab switch, a
    /// new tab or a forgotten one is caught up at once. After a global
    /// toggle every machine has the same value.
    fn sync_win_l(&mut self) {
        let send = self
            .tabs
            .shown()
            .and_then(|id| self.tabs.tab(id))
            .is_some_and(|tab| self.rules.connection(tab.target()).send_win_l);
        self.input.grab_mut().set_send_win_l(send);
    }

    /// Applies the clipboard choice to the tab's session. One that started
    /// sharing stops or resumes in place; one that started without has no
    /// clipboard engine to resume, so turning sharing on reconnects the tab.
    fn share_now(&mut self, id: crate::tabs::TabId, share: bool) {
        let Some(session) = self.tabs.tab(id).and_then(|tab| tab.session()) else {
            return;
        };
        let Some(view) = self.views.get_mut(&session) else {
            return;
        };
        if view.running.share_clipboard == share {
            return;
        }
        if view.started_sharing {
            view.running.share_clipboard = share;
            self.set.set_sharing(session, share);
        } else {
            let effects = menu::run(MenuCommand::Reconnect, id, &mut self.tabs);
            self.apply(effects);
        }
    }

    pub(crate) fn chevron_rows(&self) -> Vec<ListRow> {
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .map(|tab| {
                (
                    tab.id(),
                    tab.target().to_string(),
                    dot_of(tab.status(), tab.failure()),
                )
            })
            .collect();
        menu::chevron_list(&tabs, self.tabs.shown())
    }

    fn on_close(&mut self) {
        if self.closing {
            return;
        }
        self.close_cause = Some(ClientExit::WindowClosed { waited_out: false });
        self.tabs.on_window_close();
        if self.set.running() == 0 {
            self.destroy();
            return;
        }
        crate::logging::line("close: sending Bye");
        self.closing = true;
        self.begin_closing();
        self.set.close_all(&mut self.tabs);
        self.shown = None;
        self.set_timer(TIMER_CLOSE, CLOSE_WAIT);
        self.drain_events();
    }

    /// End the measured stages: Bye, the ssh wait and teardown are not
    /// part of what the gate judges.
    fn begin_closing(&mut self) {
        self.stages.on_close();
        self.update_stage(Instant::now());
    }

    fn destroy(&mut self) {
        self.kill_timer(TIMER_CLOSE);
        // SAFETY: our window; WM_DESTROY is deferred and quits the loop.
        if let Err(e) = unsafe { DestroyWindow(self.hwnd) } {
            crate::logging::line(&format!("DestroyWindow failed: {e}"));
        }
    }

    fn set_timer(&self, id: usize, after: Duration) {
        let ms = u32::try_from(after.as_millis()).unwrap_or(u32::MAX).max(1);
        // SAFETY: a timer on our own window, delivered as WM_TIMER.
        unsafe { SetTimer(Some(self.hwnd), id, ms, None) };
    }

    fn kill_timer(&self, id: usize) {
        // SAFETY: our own window's timer; killing an unset one fails
        // harmlessly.
        let _ = unsafe { KillTimer(Some(self.hwnd), id) };
    }

    /// Starts the 1 s heartbeat: the stats file and the presenter retry.
    pub fn start_stats(&self) {
        self.set_timer(
            TIMER_GRAB,
            Duration::from_millis(u64::from(crate::grab::TICK_MS)),
        );
        self.set_timer(TIMER_STATS, STATS_EVERY);
        self.write_stats(Completion::Running);
    }

    /// Each second: retry a presenter that failed to come back, then
    /// write the stats file.
    fn on_heartbeat(&mut self) {
        if self.presenter.is_none() && !self.closing {
            self.recreate();
        }
        let now = Instant::now();
        for report in self.set.reports() {
            if let Some(view) = self.views.get_mut(&report.session) {
                view.stream.observe(now, &report.stats);
            }
        }
        if self.sync_overlay() {
            self.redraw();
        }
        self.write_stats(Completion::Running);
    }

    pub(crate) fn stats_visible(&self) -> bool {
        self.show_stats
    }

    fn sync_overlay(&mut self) -> bool {
        let text = self
            .show_stats
            .then(|| {
                let id = self.shown?;
                let view = self.views.get(&id)?;
                if let Some(sample) = view.stream.latest() {
                    return Some(sample.text());
                }
                let stats = self.set.get(id)?.stats();
                stats.stream_info?;
                Some(crate::stream_stats::video_label(&stats))
            })
            .flatten();
        let top = self.top();
        let Some(presenter) = self.presenter.as_mut() else {
            return false;
        };
        match presenter.set_overlay(text.as_deref(), self.dpi, top) {
            Ok(changed) => changed,
            Err(e) => {
                crate::logging::line(&format!("stats overlay unavailable: {e}"));
                true
            }
        }
    }

    /// The stats file now; errors are logged, never fatal.
    fn write_stats(&self, completion: Completion) {
        let Some(path) = &self.stats_out else {
            return;
        };
        let stats = self.stats(completion);
        if let Err(e) = stats.write(path) {
            crate::logging::line(&format!("stats write to {} failed: {e}", path.display()));
        }
    }

    /// Every session's counters, live ones first, then those that are over.
    /// The first session started is the one the top-level fields describe.
    fn session_counters(&self) -> Vec<(SessionId, SessionStats, u64)> {
        let mut all: Vec<(SessionId, SessionStats, u64)> = self
            .set
            .reports()
            .into_iter()
            .map(|report| {
                let dropped = self
                    .set
                    .get(report.session)
                    .map_or(0, |link| link.slot().dropped());
                (report.session, report.stats, dropped)
            })
            .collect();
        all.extend(
            self.finals
                .iter()
                .map(|(id, end)| (*id, end.stats.clone(), end.slot_dropped)),
        );
        all.sort_by_key(|(id, _, _)| *id);
        all
    }

    fn stats(&self, completion: Completion) -> ClientStats {
        let now = Instant::now();
        let counters = self.session_counters();
        let primary = counters.first();
        let session = primary.map_or_else(SessionCounters::default, |(_, stats, dropped)| {
            SessionCounters::new(stats, *dropped)
        });
        let first_end = self
            .finals
            .iter()
            .min_by_key(|(id, _)| *id)
            .map(|(_, end)| end);
        let (end, complete, ssh_exit) = match completion {
            Completion::Running => (String::new(), false, None),
            Completion::Done => (
                first_end
                    .and_then(|end| end.reason.as_ref())
                    .map_or("none", end_name)
                    .to_string(),
                true,
                first_end.and_then(|end| end.ssh_exit),
            ),
        };
        let (monitor, rect) = self.screen();
        let shown = self.shown.and_then(|id| self.views.get(&id));
        let mut input = self.input.info(shown.and_then(|view| view.shown_geometry));
        if let Some((_, sent, _)) = primary {
            input.wheel_steps_sent.clone_from(&sent.wheel_steps_sent);
            input.smooth_scrolls_sent = sent.smooth_scrolls_sent;
            input.scroll_stops_sent = sent.scroll_stops_sent;
            input
                .button_presses_sent
                .clone_from(&sent.button_presses_sent);
        }
        ClientStats {
            version: env!("CARGO_PKG_VERSION").to_string(),
            complete,
            session,
            present: self.log.summary(now),
            adapter: self
                .presenter
                .as_ref()
                .map(|p| p.adapter().clone())
                .unwrap_or_default(),
            monitor,
            window: WindowInfo {
                client: self.client,
                rect,
                fullscreen: self.fullscreen.screen() == crate::stages::Screen::Fullscreen,
                dpi: self.dpi,
            },
            swap_chain: self
                .presenter
                .as_ref()
                .map(Presenter::swap_chain_info)
                .unwrap_or_default(),
            resizes: self.resizes.records().to_vec(),
            fps_cap: shown.map_or(0, |view| view.fps_cap),
            end,
            ssh_exit,
            input,
            sessions: session_entries(&self.set.reports(), &self.tabs, |id| {
                self.views.get(&id).and_then(|v| v.stream.latest()).cloned()
            }),
            chords: self.chords.clone(),
        }
    }

    /// The live monitor and window rect, or the last ones seen once the
    /// window is gone.
    fn screen(&self) -> (MonitorInfo, (i32, i32, u32, u32)) {
        // SAFETY: IsWindow accepts any handle value.
        if unsafe { IsWindow(Some(self.hwnd)) }.as_bool() {
            *self.screen.borrow_mut() = (monitor_info(self.hwnd), window_rect(self.hwnd));
        }
        self.screen.borrow().clone()
    }

    /// After the loop: wait for every session, write the last stats file,
    /// write the client exit line, and pick the exit code (0 only when
    /// every session ended with Bye and ssh exit 0, and none failed to start).
    pub fn finish(mut self) -> std::process::ExitCode {
        self.begin_closing();
        for (session, end) in self.set.shutdown() {
            self.on_session_over(session, end);
        }
        let mut stats = self.stats(Completion::Done);
        let live = session_entries(&self.set.reports(), &self.tabs, |id| {
            self.views.get(&id).and_then(|v| v.stream.latest()).cloned()
        });
        stats.sessions =
            crate::stats_out::merge_sessions(live, std::mem::take(&mut self.closed_sessions));
        if let Some(path) = &self.stats_out
            && let Err(e) = stats.write(path)
        {
            crate::logging::line(&format!("final stats write failed: {e}"));
        }
        let ends: Vec<_> = self.finals.iter().map(|(_, end)| end.clone()).collect();
        let code = u8::from(!crate::session::driver::run_was_clean(
            self.start_failures,
            &ends,
        ));
        let tally = run_tally(self.start_failures, &ends);
        let cause = self.close_cause.take().unwrap_or(ClientExit::WindowGone);
        crate::logging::line(&client_exit_line(&cause, Some(code), Some(tally)));
        std::process::ExitCode::from(code)
    }

    /// One message. `None` sends it on to `DefWindowProcW` (with no
    /// borrow held).
    fn on_message(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        crate::caption_win::on_message(self.hwnd, &self.strip.menu_owners(), msg, wparam, lparam);
        let view = View {
            geometry: self
                .shown
                .and_then(|id| self.views.get(&id))
                .and_then(|view| view.shown_geometry),
            client: self.client,
            top: i32::try_from(self.top()).unwrap_or(0),
            dpi: self.dpi,
        };
        if msg == WM_MOUSEMOVE {
            self.strip
                .pointer(Pointer::At(i32::from((lparam.0 >> 16) as u16 as i16)));
        }
        if matches!(msg, WM_SETFOCUS | WM_KILLFOCUS) {
            self.apply_keyboard_focus(msg == WM_SETFOCUS);
            return Some(LRESULT(0));
        }
        if msg == WM_WTSSESSION_CHANGE {
            self.note_grab_for_prompt();
        }
        if let Some(result) = self.input.on_message(&view, msg, wparam, lparam) {
            match msg {
                WM_WTSSESSION_CHANGE => match wparam.0 {
                    0x7 => self.note_session_lock(true),
                    0x8 => self.note_session_lock(false),
                    _ => {}
                },
                _ => self.note_grab_for_prompt(),
            }
            return Some(result);
        }
        match msg {
            WM_APP_FRAME => {
                if self.shown.is_some_and(|id| id.get() as usize == wparam.0) {
                    // Platform: Windows runs its own message loop during a drag or a menu, so the
                    // main loop does not see the waitable.
                    if self.modal.is_some() {
                        self.poll_waitable();
                    }
                    self.present_due();
                }
                Some(LRESULT(0))
            }
            WM_APP_SWITCH => {
                self.on_switch(wparam.0);
                Some(LRESULT(0))
            }
            WM_COPYDATA => self.on_copy_data(lparam),
            WM_APP_EVENT => {
                self.drain_events();
                Some(LRESULT(0))
            }
            WM_SIZE => {
                self.on_size();
                Some(LRESULT(0))
            }
            WM_ENTERSIZEMOVE => {
                self.on_enter_modal(ModalKind::SizeMove);
                Some(LRESULT(0))
            }
            WM_EXITSIZEMOVE => {
                self.on_exit_size_move();
                Some(LRESULT(0))
            }
            WM_ENTERMENULOOP => {
                self.on_enter_modal(ModalKind::Menu);
                Some(LRESULT(0))
            }
            WM_EXITMENULOOP => {
                self.on_exit_modal(ModalKind::Menu);
                Some(LRESULT(0))
            }
            WM_TIMER => {
                match wparam.0 {
                    TIMER_SETTLE => self.on_settle_timer(),
                    TIMER_MODAL => self.on_modal_tick(),
                    TIMER_CLOSE => {
                        self.close_cause = Some(ClientExit::WindowClosed { waited_out: true });
                        crate::logging::line("close: no Bye within 3 s");
                        self.destroy();
                    }
                    TIMER_STATS => self.on_heartbeat(),
                    TIMER_GRAB => {
                        self.input.on_timer();
                        self.note_grab_for_prompt();
                    }
                    TIMER_RETRY => self.drain_events(),
                    _ => return None,
                }
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                let dpi = u32::from(hiword(wparam.0));
                // SAFETY: for WM_DPICHANGED, lparam points at the suggested
                // RECT for the duration of the message.
                let suggested = unsafe { *(lparam.0 as *const RECT) };
                self.on_dpi_changed(dpi, suggested);
                Some(LRESULT(0))
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                // SAFETY: our window, a live PAINTSTRUCT, paired with
                // EndPaint (which validates the area).
                unsafe { BeginPaint(self.hwnd, &mut ps) };
                self.redraw();
                // SAFETY: as above.
                let _ = unsafe { EndPaint(self.hwnd, &ps) };
                Some(LRESULT(0))
            }
            WM_ERASEBKGND => Some(LRESULT(1)),
            WM_KEYDOWN if wparam.0 == usize::from(VK_F11.0) => {
                if lparam.0 & LPARAM_KEY_REPEAT == 0 {
                    self.toggle_fullscreen();
                }
                Some(LRESULT(0))
            }
            WM_SYSCOMMAND if wparam.0 & 0xFFF0 == IDM_FULLSCREEN => {
                self.toggle_fullscreen();
                Some(LRESULT(0))
            }
            WM_SETCURSOR if u32::from(loword(lparam.0 as usize)) == HTCLIENT => {
                match self.shown.and_then(|id| self.views.get(&id)) {
                    Some(view) => {
                        view.cursor.on_set_cursor(self.hwnd);
                        Some(LRESULT(1))
                    }
                    None => None,
                }
            }
            WM_CLOSE => {
                self.on_close();
                Some(LRESULT(0))
            }
            WM_DESTROY => {
                self.on_destroy();
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    fn on_destroy(&mut self) {
        if self.close_cause.is_none() {
            self.close_cause = Some(ClientExit::WindowGone);
        }
        self.input.shutdown();
        self.kill_timer(TIMER_GRAB);
        self.kill_timer(TIMER_STATS);
        self.kill_timer(TIMER_RETRY);
        self.kill_timer(TIMER_SETTLE);
        self.kill_timer(TIMER_MODAL);
        // SAFETY: ends this thread's message loop.
        unsafe { PostQuitMessage(0) };
    }

    fn on_deferred(&mut self, deferred: Deferred) {
        match deferred {
            Deferred::Size => self.on_size(),
            Deferred::Destroy => self.on_destroy(),
            Deferred::EndSession => self.input.shutdown(),
            Deferred::Power(suspended) => self.input.grab_mut().suspend(suspended),
            Deferred::Focus(gained) => self.apply_keyboard_focus(gained),
        }
    }

    /// The main window gained or lost the keyboard: grab, prompt, and the
    /// lock-rescue box follow.
    fn apply_keyboard_focus(&mut self, gained: bool) {
        self.note_grab_for_prompt();
        self.input.keyboard_focus(gained);
        if gained {
            self.prompt.focus(true);
            self.note_grab_for_prompt();
            self.sync_rescue();
        } else {
            self.prompt.focus(false);
            self.note_grab_for_prompt();
        }
    }
}

/// Milliseconds from `started` to `now`.
fn elapsed_ms(started: Instant, now: Instant) -> u64 {
    u64::try_from(now.saturating_duration_since(started).as_millis()).unwrap_or(u64::MAX)
}

/// Whether the stats file is the last one.
#[derive(Clone, Copy)]
enum Completion {
    Running,
    Done,
}

/// Puts the state where the window procedure finds it.
pub fn install(app: App) {
    APP.with(|cell| *cell.borrow_mut() = Some(app));
}

/// Takes the state back after the loop.
pub fn uninstall() -> Option<App> {
    APP.with(|cell| cell.borrow_mut().take())
}

/// Runs `f` on the state, then anything deferred meanwhile. `None` when
/// the state is not installed or already borrowed.
pub fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    let result = APP.with(|cell| {
        let mut guard = cell.try_borrow_mut().ok()?;
        let app = guard.as_mut()?;
        Some(f(app))
    });
    replay();
    result
}

/// Handles the messages deferred while the state was borrowed.
fn replay() {
    loop {
        let next = DEFERRED.with(|d| {
            let mut d = d.borrow_mut();
            if d.is_empty() {
                None
            } else {
                Some(d.remove(0))
            }
        });
        let Some(deferred) = next else {
            return;
        };
        let handled = APP.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            if let Some(app) = guard.as_mut() {
                app.on_deferred(deferred);
            }
            true
        });
        if !handled {
            DEFERRED.with(|d| d.borrow_mut().insert(0, deferred));
            return;
        }
    }
}

/// A child window's menu tells the child it opened or closed; the
/// top-level window, which presents, needs to know.
pub fn forward_menu_loop(child: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) {
    if matches!(msg, WM_ENTERMENULOOP | WM_EXITMENULOOP) {
        // SAFETY: our own child; the top-level window is ours too.
        unsafe {
            let top = GetAncestor(child, GA_ROOT);
            if !top.0.is_null() && top != child {
                SendMessageW(top, msg, Some(wparam), Some(lparam));
            }
        }
    }
}

/// lParam bit 30 is set when this is an auto-repeat (`KF_REPEAT`).
const LPARAM_KEY_REPEAT: isize = 1 << 30;

/// The window procedure.
pub extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_ENDSESSION && wparam.0 != 0 && !WINDOWS_ENDING_LOGGED.swap(true, Ordering::Relaxed)
    {
        crate::logging::line(&client_exit_line(&ClientExit::WindowsEnding, None, None));
    }
    if matches!(
        msg,
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
    ) {
        // SAFETY: our own windows; the focus window is only compared.
        unsafe {
            let focus = GetFocus();
            if !focus.0.is_null() && focus != hwnd && IsChild(hwnd, focus).as_bool() {
                let _ = SetFocus(Some(hwnd));
            }
        }
    }
    let handled = APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut guard) => match guard.as_mut() {
            Some(app) => Handled::Done(app.on_message(msg, wparam, lparam)),
            None => Handled::Done(None),
        },
        Err(_) => Handled::Busy,
    });
    let result = match handled {
        Handled::Done(result) => {
            replay();
            result
        }
        Handled::Busy => {
            let deferred = match msg {
                WM_SIZE => Some(Deferred::Size),
                WM_SETFOCUS => Some(Deferred::Focus(true)),
                WM_KILLFOCUS => Some(Deferred::Focus(false)),
                WM_DESTROY => Some(Deferred::Destroy),
                // Platform: Windows may end the process as soon as WM_ENDSESSION returns.
                WM_ENDSESSION if wparam.0 != 0 => {
                    crate::lockreg::restore_now();
                    Some(Deferred::EndSession)
                }
                WM_POWERBROADCAST => match wparam.0 as u32 {
                    PBT_APMSUSPEND => Some(Deferred::Power(true)),
                    PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC => Some(Deferred::Power(false)),
                    _ => None,
                },
                _ => None,
            };
            if let Some(deferred) = deferred {
                DEFERRED.with(|d| d.borrow_mut().push(deferred));
            }
            None
        }
    };
    match result {
        Some(result) => result,
        // SAFETY: the arguments are this call's own.
        None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

enum Handled {
    Done(Option<LRESULT>),
    Busy,
}

/// Adds "Fullscreen\tF11" to the window menu.
pub fn add_menu_item(hwnd: HWND) -> windows::core::Result<()> {
    // SAFETY: our window's own menu; the strings are static.
    unsafe {
        let menu = GetSystemMenu(hwnd, false);
        AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
        AppendMenuW(menu, MF_STRING, IDM_FULLSCREEN, w!("Fullscreen\tF11"))?;
    }
    Ok(())
}

/// The viewport and filter for `view` in a `client` area at `dpi`.
fn placement(view: (u32, u32), client: (u32, u32), dpi: u32, top: u32) -> (Viewport, Filter) {
    let device = f64::from(dpi) / 96.0;
    let logical = (f64::from(client.0) / device, f64::from(client.1) / device);
    match layout(view, device, logical.0, logical.1) {
        Some(l) => {
            let mut viewport = l.viewport(device);
            viewport.y += i32::try_from(top).unwrap_or(0);
            (viewport, l.filter())
        }
        None => (
            Viewport {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            },
            Filter::Point,
        ),
    }
}

pub fn client_size(hwnd: HWND) -> (u32, u32) {
    let mut r = RECT::default();
    // SAFETY: our window, a live RECT.
    if unsafe { GetClientRect(hwnd, &mut r) }.is_err() {
        return (0, 0);
    }
    (
        u32::try_from(r.right - r.left).unwrap_or(0),
        u32::try_from(r.bottom - r.top).unwrap_or(0),
    )
}

/// The part of the client area the picture gets: all of it below the strip
/// (which is hidden in full screen).
pub fn picture_size(hwnd: HWND) -> (u32, u32) {
    let (width, height) = client_size(hwnd);
    (
        width,
        height.saturating_sub(crate::strip_win::height_of(hwnd)),
    )
}

pub fn window_dpi(hwnd: HWND) -> u32 {
    // SAFETY: our window.
    match unsafe { GetDpiForWindow(hwnd) } {
        0 => 96,
        dpi => dpi,
    }
}

fn window_monitor(hwnd: HWND) -> HMONITOR {
    // SAFETY: our own live window; MONITOR_DEFAULTTONEAREST always yields a handle.
    unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }
}

fn window_rect(hwnd: HWND) -> (i32, i32, u32, u32) {
    let mut r = RECT::default();
    // SAFETY: our window, a live RECT.
    let _ = unsafe { GetWindowRect(hwnd, &mut r) };
    rect_tuple(r)
}

fn rect_tuple(r: RECT) -> (i32, i32, u32, u32) {
    (
        r.left,
        r.top,
        u32::try_from(r.right - r.left).unwrap_or(0),
        u32::try_from(r.bottom - r.top).unwrap_or(0),
    )
}

/// The window's monitor: rect, DPI and refresh rate.
pub fn monitor_info(hwnd: HWND) -> MonitorInfo {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: our window; `info` is a live MONITORINFOEXW with cbSize set,
    // which GetMonitorInfoW accepts through its MONITORINFO prefix.
    let ok = unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, (&raw mut info).cast::<MONITORINFO>()).as_bool()
    };
    if !ok {
        return MonitorInfo::default();
    }
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: the device name is NUL-terminated by GetMonitorInfoW; `mode`
    // is a live DEVMODEW with dmSize set.
    let refresh = unsafe {
        EnumDisplaySettingsW(
            PCWSTR(info.szDevice.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut mode,
        )
    };
    MonitorInfo {
        rect: rect_tuple(info.monitorInfo.rcMonitor),
        dpi: window_dpi(hwnd),
        refresh_hz: if refresh.as_bool() {
            f64::from(mode.dmDisplayFrequency)
        } else {
            0.0
        },
    }
}

fn loword(v: usize) -> u16 {
    (v & 0xFFFF) as u16
}

fn hiword(v: usize) -> u16 {
    ((v >> 16) & 0xFFFF) as u16
}
