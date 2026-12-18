#![cfg(unix)]

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use gliff_windows::altgr::Origin;
use gliff_windows::altgr::RawKey;
use gliff_windows::cli::DesktopMode;
use gliff_windows::input::InputOptions;
use gliff_windows::keymap::Prefix;
use gliff_windows::keymap::Press;
use gliff_windows::session::Colour;
use gliff_windows::session::ResizeReq;
use gliff_windows::session::UiCmd;
use gliff_windows::session::driver::Options;
use gliff_windows::session::driver::SessionHandle;
use gliff_windows::session::driver::Waker;
use gliff_windows::session::driver::start;
use gliff_windows::ssh::SshSpec;
use serde_json::Value;
use serde_json::json;

const FAKE_SSH: &str = env!("CARGO_BIN_EXE_gwin-fake-ssh");

struct Quiet;

impl Waker for Quiet {
    fn frame(&self) {}
    fn event(&self) {}
}

fn ssh_with_env(dir: &Path, log: &Path, extra_env: &str) -> PathBuf {
    let wrapper = dir.join("ssh");
    std::fs::write(
        &wrapper,
        format!(
            "#!/usr/bin/env bash\nGWIN_FAKE_INPUT_LOG={} {extra_env} exec {FAKE_SSH} \"$@\"\n",
            log.display()
        ),
    )
    .expect("write ssh wrapper");
    let mut perms = std::fs::metadata(&wrapper).expect("stat").permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    std::fs::set_permissions(&wrapper, perms).expect("chmod");
    wrapper
}

fn session_with_env(name: &str, extra_env: &str) -> (SessionHandle, PathBuf) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("loopback-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("log dir");
    let log = dir.join("input.jsonl");
    let opts = Options {
        spec: SshSpec {
            ssh: ssh_with_env(&dir, &log, extra_env),
            target: "verify@loopback".parse().expect("a target"),
            server_path: "gliff-server".to_owned(),
            mode: DesktopMode::Headless,
            max_fps: None,
            log_dir: dir,
            log_tag: None,
        },
        panel: (1920, 1080),
        initial: ResizeReq {
            width: 640,
            height: 400,
            scale: 1.0,
        },
        colour: Colour::Standard,
        input: InputOptions::default(),
        gpu_decode: false,
    };
    (start(opts, Arc::new(Quiet)).expect("start"), log)
}

fn session(name: &str) -> (SessionHandle, PathBuf) {
    session_with_env(name, "")
}

fn streaming(handle: &SessionHandle) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while handle.stats().frames < 3 {
        assert!(
            Instant::now() < deadline,
            "no pictures: {:?}",
            handle.stats()
        );
        let _ = handle.slot().take();
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn lines(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .expect("the remote input log")
        .lines()
        .map(|l| serde_json::from_str(l).expect("a JSON line"))
        .collect()
}

fn key_with_prefix(vk: u16, scan: u16, prefix: Prefix, press: Press, time_ms: u32) -> UiCmd {
    UiCmd::Key(RawKey {
        vk,
        scan,
        prefix,
        press,
        time_ms,
        origin: Origin::Hook,
        injected: false,
    })
}

fn key(vk: u16, scan: u16, press: Press, time_ms: u32) -> UiCmd {
    key_with_prefix(vk, scan, Prefix::None, press, time_ms)
}

fn of(lines: &[Value], ev: &str) -> Vec<Value> {
    lines.iter().filter(|l| l["ev"] == ev).cloned().collect()
}

#[test]
fn keys_and_a_resize_reach_the_remote_side_and_nothing_is_held_at_bye() {
    let (handle, log) = session("keys");
    streaming(&handle);
    let mut t = 1000;
    for (vk, scan) in [
        (0x47, 0x22),
        (0x4c, 0x26),
        (0x49, 0x17),
        (0x46, 0x21),
        (0x46, 0x21),
    ] {
        for press in [Press::Down, Press::Up] {
            handle.send(key(vk, scan, press, t));
            t += 20;
        }
    }
    handle.send(UiCmd::Resize(ResizeReq {
        width: 800,
        height: 600,
        scale: 1.0,
    }));
    handle.send(key(0xa0, 0x2a, Press::Down, t));
    handle.send(UiCmd::ReleaseInput);
    let released = Instant::now() + Duration::from_secs(5);
    while !lines(&log)
        .iter()
        .any(|l| l["ev"] == "key" && l["code"] == 42 && l["down"] == false)
    {
        assert!(
            Instant::now() < released,
            "no Shift Up before Bye: {:?}",
            lines(&log)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    handle.send(key(0x41, 0x1e, Press::Down, t + 20));
    std::thread::sleep(Duration::from_millis(200));
    handle.send(UiCmd::Bye);
    let end = handle.join();
    assert_eq!(end.ssh_exit, Some(0), "{end:?}");

    let seen = lines(&log);
    assert_eq!(seen[0]["ev"], "hello", "{seen:?}");
    let keys: Vec<(u64, bool)> = of(&seen, "key")
        .iter()
        .map(|l| (l["code"].as_u64().expect("code"), l["down"] == true))
        .collect();
    let mut want = Vec::new();
    for code in [34, 38, 23, 33, 33] {
        want.push((code, true));
        want.push((code, false));
    }
    want.push((42, true));
    want.push((42, false));
    want.push((30, true));
    want.push((30, false));
    assert_eq!(keys, want, "{seen:?}");
    assert!(
        of(&seen, "resize")
            .iter()
            .any(|l| l["width"] == 800 && l["height"] == 600),
        "the Resize reached the remote side: {seen:?}"
    );
    let bye = seen.last().expect("a last line");
    assert_eq!(bye["ev"], "bye", "{seen:?}");
    assert_eq!(bye["held_keys"], json!([]));
    assert_eq!(bye["held_buttons"], json!([]));
}

#[test]
fn a_server_that_advertises_lock_state_gets_the_locks_and_not_the_lock_keys() {
    let (handle, log) = session("locks");
    streaming(&handle);
    handle.send(UiCmd::Locks {
        caps: false,
        num: true,
    });
    let mut t = 3000;
    for (vk, scan, prefix) in [
        (0x90u16, 0x45u16, Prefix::E0),
        (0x90, 0x45, Prefix::None),
        (0x14, 0x3a, Prefix::None),
        (0x41, 0x1e, Prefix::None),
    ] {
        for press in [Press::Down, Press::Up] {
            handle.send(key_with_prefix(vk, scan, prefix, press, t));
            t += 20;
        }
    }
    handle.send(UiCmd::Locks {
        caps: true,
        num: true,
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while !lines(&log)
        .iter()
        .any(|l| l["ev"] == "key" && l["code"] == 30 && l["down"] == false)
    {
        assert!(
            Instant::now() < deadline,
            "the letter never arrived: {:?}",
            lines(&log)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    handle.send(UiCmd::Bye);
    let end = handle.join();
    assert_eq!(end.ssh_exit, Some(0), "{end:?}");

    let seen = lines(&log);
    assert_eq!(
        of(&seen, "locks"),
        vec![
            json!({"ev": "locks", "caps": false, "num": true}),
            json!({"ev": "locks", "caps": true, "num": true}),
        ],
        "the fake server advertises lock-state, so the Windows state is sent \
         at session start and again when it changes: {seen:?}"
    );
    let codes: Vec<u64> = of(&seen, "key")
        .iter()
        .map(|l| l["code"].as_u64().expect("code"))
        .collect();
    assert_eq!(
        codes,
        vec![30, 30],
        "Num Lock (69) and Caps Lock (58) are not forwarded: {seen:?}"
    );
}

#[test]
fn a_server_that_advertises_client_repeat_receives_repeated_letter_downs() {
    let (handle, log) = session_with_env(
        "client-repeat",
        "GWIN_FAKE_SERVER_FEATURES=lock-state,client-repeat",
    );
    streaming(&handle);
    handle.send(key(0xa0, 0x2a, Press::Down, 1000));
    handle.send(key(0xa0, 0x2a, Press::Down, 1030));
    handle.send(key(0x41, 0x1e, Press::Down, 1040));
    handle.send(key(0x41, 0x1e, Press::Down, 1070));
    handle.send(key(0x41, 0x1e, Press::Down, 1100));
    handle.send(key(0x41, 0x1e, Press::Up, 1130));
    handle.send(key(0xa0, 0x2a, Press::Up, 1150));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !lines(&log)
        .iter()
        .any(|l| l["ev"] == "key" && l["code"] == 42 && l["down"] == false)
    {
        assert!(
            Instant::now() < deadline,
            "the Shift Up never arrived: {:?}",
            lines(&log)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    handle.send(UiCmd::Bye);
    let end = handle.join();
    assert_eq!(end.ssh_exit, Some(0), "{end:?}");

    let seen = lines(&log);
    assert_eq!(
        seen[0]["features"],
        json!(["lock-state", "client-repeat"]),
        "Hello advertises client-repeat on the wire: {seen:?}"
    );
    let keys: Vec<(u64, bool)> = of(&seen, "key")
        .iter()
        .map(|l| (l["code"].as_u64().expect("code"), l["down"] == true))
        .collect();
    assert_eq!(
        keys,
        vec![
            (42, true),
            (30, true),
            (30, true),
            (30, true),
            (30, false),
            (42, false),
        ],
        "letter repeats are forwarded while modifier repeats stay suppressed: {seen:?}"
    );
    let bye = seen.last().expect("a last line");
    assert_eq!(bye["ev"], "bye", "{seen:?}");
    assert_eq!(bye["held_keys"], json!([]));
}

#[test]
fn a_server_without_client_repeat_drops_repeated_letter_downs() {
    let (handle, log) = session_with_env("legacy-repeat", "GWIN_FAKE_SERVER_FEATURES=lock-state");
    streaming(&handle);
    handle.send(key(0x41, 0x1e, Press::Down, 2000));
    handle.send(key(0x41, 0x1e, Press::Down, 2030));
    handle.send(key(0x41, 0x1e, Press::Down, 2060));
    handle.send(key(0x41, 0x1e, Press::Up, 2090));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !lines(&log)
        .iter()
        .any(|l| l["ev"] == "key" && l["code"] == 30 && l["down"] == false)
    {
        assert!(
            Instant::now() < deadline,
            "the letter Up never arrived: {:?}",
            lines(&log)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    handle.send(UiCmd::Bye);
    let end = handle.join();
    assert_eq!(end.ssh_exit, Some(0), "{end:?}");

    let seen = lines(&log);
    assert_eq!(
        seen[0]["features"],
        json!(["lock-state", "client-repeat"]),
        "Hello still advertises client-repeat to an older server: {seen:?}"
    );
    let keys: Vec<(u64, bool)> = of(&seen, "key")
        .iter()
        .map(|l| (l["code"].as_u64().expect("code"), l["down"] == true))
        .collect();
    assert_eq!(
        keys,
        vec![(30, true), (30, false)],
        "a server omitting client-repeat drops repeated Downs: {seen:?}"
    );
    let bye = seen.last().expect("a last line");
    assert_eq!(bye["ev"], "bye", "{seen:?}");
    assert_eq!(bye["held_keys"], json!([]));
}

#[test]
fn the_version_check_runs_through_the_loopback() {
    let out = std::process::Command::new(FAKE_SSH)
        .args(["-T", "--", "verify@loopback", "gliff-server", "--version"])
        .output()
        .expect("run gwin-fake-ssh");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "gliff-server 0.4.1"
    );
}
