//! `gliff-windows`' entry on Windows: the window, the presenter, the
//! session and the main loop.

use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Foundation::HWND;
use windows::Win32::Foundation::RECT;
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::Graphics::Gdi::GetMonitorInfoW;
use windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY;
use windows::Win32::Graphics::Gdi::MONITORINFO;
use windows::Win32::Graphics::Gdi::MonitorFromWindow;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext;
use windows::Win32::UI::WindowsAndMessaging::CS_HREDRAW;
use windows::Win32::UI::WindowsAndMessaging::CS_VREDRAW;
use windows::Win32::UI::WindowsAndMessaging::CW_USEDEFAULT;
use windows::Win32::UI::WindowsAndMessaging::CreateWindowExW;
use windows::Win32::UI::WindowsAndMessaging::DispatchMessageW;
use windows::Win32::UI::WindowsAndMessaging::IDC_ARROW;
use windows::Win32::UI::WindowsAndMessaging::LoadCursorW;
use windows::Win32::UI::WindowsAndMessaging::MB_ICONERROR;
use windows::Win32::UI::WindowsAndMessaging::MB_OK;
use windows::Win32::UI::WindowsAndMessaging::MB_SETFOREGROUND;
use windows::Win32::UI::WindowsAndMessaging::MSG;
use windows::Win32::UI::WindowsAndMessaging::MWMO_INPUTAVAILABLE;
use windows::Win32::UI::WindowsAndMessaging::MessageBoxW;
use windows::Win32::UI::WindowsAndMessaging::MsgWaitForMultipleObjectsEx;
use windows::Win32::UI::WindowsAndMessaging::PM_REMOVE;
use windows::Win32::UI::WindowsAndMessaging::PeekMessageW;
use windows::Win32::UI::WindowsAndMessaging::QS_ALLINPUT;
use windows::Win32::UI::WindowsAndMessaging::RegisterClassExW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE;
use windows::Win32::UI::WindowsAndMessaging::ShowWindow;
use windows::Win32::UI::WindowsAndMessaging::TranslateMessage;
use windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE;
use windows::Win32::UI::WindowsAndMessaging::WM_QUIT;
use windows::Win32::UI::WindowsAndMessaging::WNDCLASSEXW;
use windows::Win32::UI::WindowsAndMessaging::WS_CLIPCHILDREN;
use windows::Win32::UI::WindowsAndMessaging::WS_OVERLAPPEDWINDOW;
use windows::core::w;

use crate::cli::Args;
use crate::clip_hub::ClipHub;
use crate::clip_win;
use crate::clip_win::ClipWin;
use crate::end_log::ClientExit;
use crate::end_log::client_exit_line;
use crate::grab::Grab;
use crate::grab::GrabConfig;
use crate::hook;
use crate::lockreg;
use crate::lockreg::LockGuard;
use crate::machine_choices::Rules;
use crate::present::Presenter;
use crate::resize_gate::request_for_scale;
use crate::route::InputRoute;
use crate::session::driver::Options;
use crate::session::driver::SessionHandle;
use crate::session::driver::Waker;
use crate::session::driver::start_with_gpu;
use crate::session_set::ClipSide;
use crate::session_set::HubClip;
use crate::session_set::Launch as SessionLaunch;
use crate::session_set::SessionSet;
use crate::session_set::Starter;
use crate::settings::GrabTimeout;
use crate::settings::Settings;
use crate::single_instance;
use crate::single_instance::Launch;
use crate::ssh::SshSpec;
use crate::ssh::validate;
use crate::startup::Startup;
use crate::stats_out::ChordsInfo;
use crate::strip::Metrics;
use crate::tabs::Tabs;
use crate::test_hooks::TestHooks;
use crate::waker::PostWaker;
use crate::window;
use crate::window::App;
use crate::window::AppParts;
use crate::window::CLASS_NAME;
use crate::window::Files;
use crate::window::LaunchBook;
use crate::window::Launched;
use crate::window::SharedGpu;
use crate::window_input::WindowInput;
use crate::window_input::current_klid;
use crate::xkb::KeymapTracker;

/// The first window's client area, in logical pixels. Deliberately not
/// `gwin-verify present`'s 1280x800 (2560x1600 at 200%), so its windowed
/// step is a real resize; and small enough for a 1080p 100% screen.
pub const INITIAL_CLIENT: (i32, i32) = (1440, 900);
/// The longest the loop sleeps with nothing to do (timers and posts wake
/// it sooner).
const IDLE_WAIT_MS: u32 = 1000;

/// Runs the client until the window closes.
pub fn run(args: Args) -> ExitCode {
    let started = Instant::now();
    // SAFETY: called before any window exists.
    let dpi = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        .map_err(|error| error.to_string());
    let startup = match Startup::load(&args) {
        Ok(startup) => startup,
        Err(e) => {
            let _ = crate::logging::init(&early_log_dir(&args));
            log_dpi(&dpi);
            return fail(&format!("refusing to start: {e}"));
        }
    };
    let settings = startup.resolved.settings.clone();
    let log_dir = settings.log_dir_or(
        std::env::var_os("LOCALAPPDATA").map(Into::into),
        std::env::temp_dir(),
    );
    match crate::logging::init(&log_dir) {
        Ok(path) => crate::logging::line(&format!(
            "gliff-windows {} starting; log {}",
            env!("CARGO_PKG_VERSION"),
            path.display()
        )),
        Err(e) => eprintln!("gliff-windows: no log in {}: {e}", log_dir.display()),
    }
    log_dpi(&dpi);
    crate::logging::line(&format!("config folder {}", startup.dir.path().display()));
    for note in &startup.notes {
        crate::logging::line(&format!("config: {note}"));
    }
    let instance_name = single_instance::instance_name(startup.dir.path());
    let _instance = match single_instance::win::acquire(&instance_name) {
        Ok(Some(instance)) => {
            match single_instance::after_check(
                single_instance::LockCheck::Held,
                &args.targets,
                false,
            ) {
                single_instance::Start::Run => instance,
                single_instance::Start::Stop(message) => return lock_stopped(&message),
                single_instance::Start::Second(_) => {
                    return lock_stopped("single-instance check failed: the held lock did not run");
                }
            }
        }
        Ok(None) => {
            return match single_instance::after_check(
                single_instance::LockCheck::AlreadyRunning,
                &args.targets,
                false,
            ) {
                single_instance::Start::Second(launch) => match launch {
                    Launch::HandOver(forward) => {
                        match single_instance::win::hand_over(&instance_name, &forward) {
                            Ok(()) => {
                                crate::logging::line(&client_exit_line(
                                    &ClientExit::HandedOver,
                                    Some(0),
                                    None,
                                ));
                                ExitCode::SUCCESS
                            }
                            Err(e) => fail(&format!("could not reach the running client: {e}")),
                        }
                    }
                    Launch::Quit | Launch::Run => {
                        crate::logging::line(&client_exit_line(
                            &ClientExit::AlreadyRunning,
                            Some(0),
                            None,
                        ));
                        ExitCode::SUCCESS
                    }
                },
                single_instance::Start::Stop(message) => lock_stopped(&message),
                single_instance::Start::Run => lock_stopped(
                    "single-instance check failed: an existing client was treated as the first",
                ),
            };
        }
        Err(error) => {
            let error = error.to_string();
            let message = match single_instance::after_check(
                single_instance::LockCheck::Failed(error.clone()),
                &args.targets,
                false,
            ) {
                single_instance::Start::Stop(message) => message,
                single_instance::Start::Run | single_instance::Start::Second(_) => {
                    format!("single-instance check failed: {error}")
                }
            };
            return lock_stopped(&message);
        }
    };
    let (tabs, effects) = Tabs::start_up(startup.config.tabs(), &args.targets);
    crate::modifiers::install_exit_paths();
    if lockreg::init().is_none() {
        crate::logging::line(
            "lock setting: this process's start time is unreadable, so the registry route is off",
        );
    }
    let _restore = LockGuard;
    let (hwnd, appearance) = match create_window() {
        Ok(made) => made,
        Err(e) => return fail(&format!("window creation failed: {e}")),
    };
    if let Some(dir) = &args.e2e_dir {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(dir.join("hwnd.txt"), (hwnd.0 as isize).to_string());
    }
    if let Err(e) = single_instance::win::mark_window(hwnd, &instance_name) {
        crate::logging::line(&format!("single instance: window not marked: {e}"));
    }
    let strip = match crate::strip_win::create(hwnd, window::window_dpi(hwnd)) {
        Ok(strip) => strip,
        Err(e) => return fail(&format!("tab strip creation failed: {e}")),
    };
    crate::menu_theme_win::apply_windows(&strip.menu_owners(), appearance);
    let panel = match crate::panel_win::create(hwnd) {
        Ok(panel) => panel,
        Err(e) => return fail(&format!("failure panel creation failed: {e}")),
    };
    let rescue = match crate::rescue_win::create(hwnd) {
        Ok(rescue) => rescue,
        Err(e) => return fail(&format!("lock rescue banner creation failed: {e}")),
    };
    let client = window::client_size(hwnd);
    let presenter = match Presenter::new(hwnd, client, settings.adapter) {
        Ok(p) => p,
        Err(e) => return fail(&format!("Direct3D 11 setup failed: {e}")),
    };
    crate::logging::line(&format!("adapter: {:?}", presenter.adapter()));
    let gpu_share = SharedGpu::new(presenter.gpu_device());
    let mut keymap = KeymapTracker::default();
    let first_keymap = keymap.start(&current_klid().unwrap_or_default());
    crate::logging::line(&first_keymap.log);
    let route = Arc::new(InputRoute::new());
    let launched = LaunchBook::default();
    let (clip_side, clip_thread) = match start_clipboard(&settings, args.e2e_dir.clone()) {
        Some((side, clip_thread)) => (Some(side), Some(clip_thread)),
        None => (None, None),
    };
    let keys = match args.e2e_dir.clone() {
        Some(dir) => match crate::e2e_keys::KeyWatch::spawn(dir, Arc::clone(&route)) {
            Ok(watch) => Some(watch),
            Err(error) => {
                crate::logging::line(&format!("e2e keys: {error}"));
                None
            }
        },
        None => None,
    };
    let rules = Rc::new(Rules::new(
        startup.resolved.clone(),
        startup.locks.clone(),
        Rc::clone(startup.config.choices()),
    ));
    let set = SessionSet::new(
        Arc::clone(&route),
        clip_side,
        starter(
            hwnd,
            settings.clone(),
            Rc::clone(&rules),
            log_dir.clone(),
            Rc::clone(&launched),
            gpu_share.clone(),
        ),
    )
    .with_share_policy({
        let rules = Rc::clone(&rules);
        Box::new(move |machine| rules.shares_clipboard(machine))
    });
    let input_options = settings.input_options(String::new());
    let grab = Grab::new(
        hwnd,
        Arc::clone(&route),
        GrabConfig {
            follow: settings.grab_follows,
            timeout_secs: settings.grab_timeout_secs.map(GrabTimeout::get),
            policy: input_options.policy,
            release_chord: input_options.release_chord,
            local_chords: settings.local_chords.0.clone(),
            switch_chords: settings.switch_chords(),
            test_hooks: TestHooks::from_args(&args),
        },
    );
    hook::set_switch_window(hwnd);
    let mut input = WindowInput::new(
        hwnd,
        grab,
        Arc::clone(&route),
        keymap,
        settings.side_buttons,
    );
    input.note_keymap(first_keymap.log);
    window::install(App::new(AppParts {
        hwnd,
        adapter_choice: settings.adapter,
        presenter,
        gpu_share,
        tabs,
        set,
        launched,
        files: Files {
            config: startup.config,
            history: startup.history,
        },
        rules,
        chords: ChordsInfo::of(&settings),
        stats_out: args.stats_out.clone(),
        frame_report: args.frame_report.clone(),
        exit_after_frames: args.exit_after_frames,
        started,
        input,
        strip,
        panel,
        rescue,
        log_dir,
    }));
    if let Err(e) = window::add_menu_item(hwnd) {
        crate::logging::line(&format!("window menu item failed: {e}"));
    }
    window::with_app(|app| {
        app.start_stats();
        app.begin(effects);
    });
    let show = if args.no_activate {
        SW_SHOWNOACTIVATE
    } else {
        SW_SHOW
    };
    // SAFETY: our window.
    let _ = unsafe { ShowWindow(hwnd, show) };
    main_loop();
    if let Some(keys) = keys {
        keys.stop();
    }
    let code = match window::uninstall() {
        Some(app) => app.finish(),
        None => fail("the window state vanished"),
    };
    if let Some(clip_thread) = clip_thread {
        clip_thread.stop();
    }
    code
}

/// What starts one session: the same settings for every session, a fresh
/// keymap snapshot, the window's size now, and a waker that names the
/// session. The window's notes for the session go in `launched`.
fn starter(
    hwnd: HWND,
    settings: Settings,
    rules: Rc<Rules>,
    log_dir: PathBuf,
    launched: LaunchBook,
    gpu_share: SharedGpu,
) -> Starter<SessionHandle> {
    Box::new(move |launch: SessionLaunch| {
        let connection = rules.connection(&launch.target);
        let monitor_refresh_hz = window::monitor_info(hwnd).refresh_hz;
        let spec = SshSpec {
            ssh: settings.ssh.clone(),
            target: launch.target.clone(),
            server_path: settings.server_path.clone(),
            mode: rules.desktop_mode(&launch.target),
            max_fps: connection.max_fps.server_arg(monitor_refresh_hz),
            log_dir: log_dir.clone(),
            log_tag: Some(launch.session.get()),
        };
        validate(&spec).map_err(std::io::Error::other)?;
        let initial = request_for_scale(
            window::picture_size(hwnd),
            window::window_dpi(hwnd),
            connection.effective_scale(),
        );
        let keymap = KeymapTracker::default().start(&current_klid().unwrap_or_default());
        let waker = Arc::new(PostWaker::new(hwnd, launch.session));
        let opts = Options {
            spec,
            panel: panel_size(hwnd),
            initial,
            colour: connection.colour(),
            input: settings.input_options(keymap.text),
            gpu_decode: connection.gpu_decode,
        };
        let handle = start_with_gpu(
            opts,
            Arc::clone(&waker) as Arc<dyn Waker>,
            launch.clip,
            Some(gpu_share.clone()),
        )?;
        launched.borrow_mut().insert(
            launch.session,
            Launched {
                initial,
                target: launch.target.to_string(),
                waker,
                running: connection.running(monitor_refresh_hz),
            },
        );
        Ok(handle)
    })
}

/// The clipboard: the Windows thread, the hub that joins it to every
/// session, and the clipboard side the set uses. `None` for `--no-clipboard`
/// or when the thread does not start (the client then runs without a shared
/// clipboard).
fn start_clipboard(
    settings: &Settings,
    e2e_dir: Option<PathBuf>,
) -> Option<(Box<dyn ClipSide>, RunningClip)> {
    if !settings.share_clipboard {
        crate::clip_log::emit(crate::clip_log::Event::Disabled);
        return None;
    }
    let (hub, to_hub) = match ClipHub::new() {
        Ok(made) => made,
        Err(e) => {
            crate::clip_log::emit(crate::clip_log::Event::StartFailed {
                component: crate::clip_log::StartComponent::Hub,
                kind: e.kind(),
            });
            return None;
        }
    };
    let (running, host) = if let Some(dir) = e2e_dir.clone() {
        match crate::e2e_clip::E2eClip::start(dir, to_hub) {
            Ok((clip, host)) => (RunningClip::Files(clip), host),
            Err(e) => {
                crate::clip_log::emit(crate::clip_log::Event::StartFailed {
                    component: crate::clip_log::StartComponent::Windows,
                    kind: e.kind(),
                });
                return None;
            }
        }
    } else {
        match clip_win::start(to_hub, settings.clipboard_history) {
            Ok((clip, host)) => (RunningClip::Windows(clip), host),
            Err(e) => {
                crate::clip_log::emit(crate::clip_log::Event::StartFailed {
                    component: crate::clip_log::StartComponent::Windows,
                    kind: e.kind(),
                });
                return None;
            }
        }
    };
    hub.attach_windows(host);
    let spool_base = match e2e_dir {
        Some(dir) => dir.join("spool"),
        None => std::env::var_os("LOCALAPPDATA")
            .map_or_else(std::env::temp_dir, PathBuf::from)
            .join("gliff-windows")
            .join("clipboard"),
    };
    let rescan = running.rescan();
    Some((
        Box::new(HubClip {
            hub,
            spool_base,
            rescan,
        }),
        running,
    ))
}

/// The clipboard thread: the Windows clipboard, or the file bridge.
enum RunningClip {
    Windows(ClipWin),
    Files(crate::e2e_clip::E2eClip),
}

impl RunningClip {
    fn rescan(&self) -> Box<dyn Fn() + Send> {
        match self {
            Self::Windows(clip) => Box::new(clip.rescan_fn()),
            Self::Files(clip) => Box::new(clip.rescan_fn()),
        }
    }

    fn stop(self) {
        match self {
            Self::Windows(clip) => clip.stop(),
            Self::Files(clip) => clip.stop(),
        }
    }
}

/// Messages first, then the session, then sleep on messages and (while a
/// present is wanted) the swap chain's waitable.
fn main_loop() {
    let mut msg = MSG::default();
    let started = std::time::Instant::now();
    let mut passes = crate::change::Passes::default();
    loop {
        if let Some(n) = passes.pass(started.elapsed().as_millis() as u64)
            && n > crate::change::BUSY_PASSES
        {
            crate::logging::line(&format!(
                "ui loop: busy, {n} passes in {} s (it should sleep)",
                crate::change::PASS_WINDOW_MS / 1000
            ));
        }
        // SAFETY: a live MSG; all windows of this thread.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_QUIT {
                return;
            }
            // SAFETY: a message just retrieved.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let handle = window::with_app(|app| {
            app.pump();
            app.wait_handle()
        })
        .flatten();
        let handles: Vec<HANDLE> = handle.into_iter().collect();
        // SAFETY: the handles are the presenter's live waitable, owned by
        // the installed App, which only this thread touches.
        let woke = unsafe {
            MsgWaitForMultipleObjectsEx(
                Some(&handles),
                IDLE_WAIT_MS,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            )
        };
        if !handles.is_empty() && woke == WAIT_OBJECT_0 {
            window::with_app(App::on_waitable);
        }
    }
}

fn create_window() -> windows::core::Result<(HWND, crate::caption::CaptionAppearance)> {
    let appearance = crate::caption_win::prepare_process();
    // SAFETY: plain Win32 setup; every pointer is to a live local or a
    // static string, and the window procedure is ours.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let dpi = GetDpiForSystem();
        let (hicon, hicon_sm) = crate::app_icon::load(dpi);
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(window::wndproc),
            hInstance: instance.into(),
            hIcon: hicon,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIconSm: hicon_sm,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            return Err(windows::core::Error::from_thread());
        }
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: INITIAL_CLIENT.0 * dpi as i32 / 96,
            bottom: INITIAL_CLIENT.1 * dpi as i32 / 96 + Metrics::at(dpi).strip_height,
        };
        AdjustWindowRectExForDpi(
            &mut rect,
            WS_OVERLAPPEDWINDOW,
            false,
            WINDOW_EX_STYLE::default(),
            dpi,
        )?;
        let name = windows::core::HSTRING::from(crate::tabs::APP_TITLE);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS_NAME,
            &name,
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            rect.right - rect.left,
            rect.bottom - rect.top,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        crate::app_icon::apply(hwnd, (hicon, hicon_sm));
        crate::caption_win::apply_prepared(hwnd, appearance);
        Ok((hwnd, appearance))
    }
}

/// The monitor's full size, advertised as the panel.
fn panel_size(hwnd: HWND) -> (u32, u32) {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: our window; a live MONITORINFO with cbSize set.
    let ok = unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY);
        GetMonitorInfoW(monitor, &mut info).as_bool()
    };
    if !ok {
        return (0, 0);
    }
    let r = info.rcMonitor;
    (
        u32::try_from(r.right - r.left).unwrap_or(0),
        u32::try_from(r.bottom - r.top).unwrap_or(0),
    )
}

/// Writes a failed per-monitor v2 request to the client log.
///
/// A success writes nothing. The process still starts.
fn log_dpi(dpi: &Result<(), String>) {
    if let Err(line) = crate::dpi::report(dpi.as_ref().map(|_| ()).map_err(String::as_str)) {
        crate::logging::line(&line);
    }
}

/// The log folder for a start that failed before settings were loaded:
/// `--log-dir` when it was given, otherwise the same default `main` uses
/// for a helper.
fn early_log_dir(args: &Args) -> PathBuf {
    args.log_dir.clone().unwrap_or_else(|| {
        std::env::var_os("LOCALAPPDATA")
            .map_or_else(std::env::temp_dir, PathBuf::from)
            .join("gliff-windows")
            .join("logs")
    })
}

fn fail(message: &str) -> ExitCode {
    crate::logging::line(&client_exit_line(
        &ClientExit::Failed(message.to_owned()),
        Some(1),
        None,
    ));
    eprintln!("gliff-windows: {message}");
    ExitCode::from(1)
}

/// Stops the launch when the instance lock cannot be created or checked.
///
/// Writes the client exit line for `message`, shows that text, and returns
/// exit code 1.
fn lock_stopped(message: &str) -> ExitCode {
    crate::logging::line(&client_exit_line(
        &ClientExit::Failed(message.to_owned()),
        Some(1),
        None,
    ));
    show_lock_error(message);
    ExitCode::from(1)
}

/// Shows `message` in an error box titled `gliff`, with an OK button.
fn show_lock_error(message: &str) {
    let text = windows::core::HSTRING::from(message);
    // SAFETY: `text` outlives the call. No owner window exists yet.
    let _ = unsafe {
        MessageBoxW(
            None,
            &text,
            w!("gliff"),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        )
    };
}
