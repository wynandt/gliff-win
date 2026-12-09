use std::fs;
use std::path::Path;
use std::path::PathBuf;

use super::Button;
use super::GUIDE_FILE;
use super::Guide;
use super::Phase;
use super::SshFailure;
use super::classify;
use super::from_spawn_error;
use super::log_line;
use super::message;
use crate::connect::ServerVersion;
use crate::history::HostTarget;

fn target() -> HostTarget {
    "me@lab-pc".parse().expect("a target")
}

fn every_failure() -> Vec<SshFailure> {
    vec![
        SshFailure::ClientMissing,
        SshFailure::NameNotFound,
        SshFailure::Refused,
        SshFailure::Unreachable,
        SshFailure::HostUnknown,
        SshFailure::HostKeyChanged,
        SshFailure::KeyRefused,
        SshFailure::KeyFilePermissions,
        SshFailure::TooManyKeys,
        SshFailure::ServerMissing,
        SshFailure::ServerOld {
            found: ServerVersion::new(0, 3, 9),
        },
        SshFailure::UnsupportedMaxFps,
        SshFailure::ProtocolMismatch,
        SshFailure::Other {
            last_line: "something odd".into(),
        },
    ]
}

#[test]
fn every_failure_has_two_plain_sentences_and_one_button() {
    let all = every_failure();
    assert_eq!(all.len(), SshFailure::COUNT);
    for failure in all {
        let m = message(&failure, &target());
        assert!(m.what.ends_with('.'), "{failure:?}: {m:?}");
        assert!(!m.to_do.is_empty(), "{failure:?}: {m:?}");
        assert!(!m.text().contains("Permission denied"), "{failure:?}");
        assert!(!m.text().contains("0x"), "no error code: {failure:?}");
    }
}

#[test]
fn a_message_names_the_machine_but_not_the_user() {
    let named = [
        SshFailure::NameNotFound,
        SshFailure::Refused,
        SshFailure::Unreachable,
        SshFailure::HostUnknown,
        SshFailure::HostKeyChanged,
        SshFailure::KeyRefused,
        SshFailure::TooManyKeys,
        SshFailure::ServerMissing,
        SshFailure::UnsupportedMaxFps,
        SshFailure::ProtocolMismatch,
        SshFailure::Other {
            last_line: String::new(),
        },
    ];
    for failure in named {
        let text = message(&failure, &target()).text();
        assert!(text.contains("lab-pc"), "{failure:?}: {text}");
        assert!(!text.contains("me@"), "{failure:?}: {text}");
    }
}

#[test]
fn a_changed_identity_offers_no_way_to_continue() {
    let m = message(&SshFailure::HostKeyChanged, &target());
    assert_eq!(m.button, Button::Close);
    assert_eq!(m.guide, Some(Guide::ChangedIdentity));
    assert!(m.to_do.contains("attack"));
}

#[test]
fn the_server_messages_say_which_version_is_needed() {
    let old = message(
        &SshFailure::ServerOld {
            found: ServerVersion::new(0, 3, 9),
        },
        &target(),
    );
    assert!(old.what.contains("0.3.9"), "{old:?}");
    assert!(old.what.contains("0.4.1"), "{old:?}");
    let missing = message(&SshFailure::ServerMissing, &target());
    assert!(missing.to_do.contains("0.4.1"), "{missing:?}");
    assert_eq!(missing.button, Button::CheckAgain);
}

#[test]
fn a_missing_server_names_the_flag_and_the_config_key_not_a_settings_window() {
    let missing = message(&SshFailure::ServerMissing, &target());
    assert!(missing.to_do.contains("--server-path"), "{missing:?}");
    assert!(missing.to_do.contains("server_path"), "{missing:?}");
    assert!(missing.to_do.contains("config.toml"), "{missing:?}");
    assert!(!missing.to_do.contains("Settings"), "{missing:?}");
    assert!(!missing.to_do.contains("Server path"), "{missing:?}");
}

#[test]
fn an_unknown_failure_shows_the_last_line_without_file_paths() {
    let failure = classify(
        "/home/user/.ssh/config: line 2: Bad configuration option: x\n\
         /home/user/.ssh/config: terminating, 1 bad configuration options\n",
        Some(255),
        Phase::Session,
    );
    let m = message(&failure, &target());
    assert_eq!(m.button, Button::Details);
    assert_eq!(
        m.to_do,
        "ssh said: (a file): terminating, 1 bad configuration options"
    );
    let windows = message(
        &SshFailure::Other {
            last_line: r#"Could not open "C:\Users\user\.ssh\config": denied"#.into(),
        },
        &target(),
    );
    assert!(!windows.to_do.contains("Users"), "{windows:?}");
    assert!(windows.to_do.contains("(a file)"), "{windows:?}");
}

#[test]
fn text_from_the_server_is_cleaned_and_bounded() {
    let hostile = format!("Received disconnect: \u{1b}[2J\u{7}{}", "x".repeat(500));
    let failure = classify(&hostile, Some(255), Phase::Session);
    let SshFailure::Other { last_line } = &failure else {
        panic!("{failure:?}");
    };
    assert!(!last_line.contains('\u{1b}') && !last_line.contains('\u{7}'));
    assert!(last_line.chars().count() <= 203, "{}", last_line.len());
}

#[test]
fn ssh_warnings_do_not_decide_the_class() {
    let text = "Warning: Identity file /home/user/.ssh/id_x not accessible: No such file or directory.\n\
                ssh: connect to host lab-pc port 22: Connection refused\n";
    assert_eq!(
        classify(text, Some(255), Phase::Session),
        SshFailure::Refused
    );
}

#[test]
fn windows_ssh_with_no_words_for_a_failed_connect_is_an_unreachable_machine() {
    let text = "ssh: connect to host 2001:db8::1 port 22: Unknown error\r\n";
    assert_eq!(
        classify(text, Some(255), Phase::Session),
        SshFailure::Unreachable
    );
    let other = "ssh: something else: Unknown error\r\n";
    assert!(matches!(
        classify(other, Some(255), Phase::Session),
        SshFailure::Other { .. }
    ));
}

#[test]
fn crlf_line_ends_do_not_change_the_class_or_the_words() {
    let text = "Warning: Identity file C:\\k not accessible: No such file or directory.\r\n\
                ssh: connect to host lab-pc port 22: Connection refused\r\n";
    assert_eq!(
        classify(text, Some(255), Phase::Session),
        SshFailure::Refused
    );
    let other = classify("ssh: odd\r\nlast words\r\n", Some(255), Phase::Session);
    assert_eq!(
        other,
        SshFailure::Other {
            last_line: "last words".to_owned()
        }
    );
}

#[test]
fn a_changed_host_key_is_not_taken_for_an_unknown_one() {
    let text = "@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@\n\
                Host key verification failed.\n";
    assert_eq!(
        classify(text, Some(255), Phase::Session),
        SshFailure::HostKeyChanged
    );
}

#[test]
fn an_unusable_key_file_is_not_taken_for_a_refused_key() {
    let text = "WARNING: UNPROTECTED PRIVATE KEY FILE!\n\
                user@h: Permission denied (publickey).\n";
    assert_eq!(
        classify(text, Some(255), Phase::Session),
        SshFailure::KeyFilePermissions
    );
}

#[test]
fn only_a_remote_shell_exit_means_the_server_is_missing() {
    let text = "bash: line 1: gliff-server: command not found\n";
    assert_eq!(
        classify(text, Some(127), Phase::Session),
        SshFailure::ServerMissing
    );
    assert!(matches!(
        classify(text, Some(1), Phase::Session),
        SshFailure::Other { .. }
    ));
    let own = "Load key \"k\": No such file or directory\n";
    for exit in [Some(255), None] {
        assert!(
            matches!(
                classify(own, exit, Phase::Session),
                SshFailure::Other { .. }
            ),
            "{exit:?}"
        );
    }
}

#[test]
fn exit_127_with_no_text_is_a_missing_server_only_for_a_session() {
    assert_eq!(
        classify("", Some(127), Phase::Session),
        SshFailure::ServerMissing
    );
    assert!(matches!(
        classify("", Some(127), Phase::VersionCheck),
        SshFailure::Other { .. }
    ));
}

#[test]
fn the_windows_shell_saying_ssh_is_not_a_command_is_a_missing_client() {
    let text = "'ssh' is not recognized as an internal or external command,\n\
                operable program or batch file.\n";
    assert_eq!(
        classify(text, None, Phase::Session),
        SshFailure::ClientMissing
    );
}

#[test]
fn clap_rejecting_max_fps_is_classified_as_unsupported_max_fps() {
    let text = "error: unexpected argument '--max-fps' found\n\n\
                Usage: gliff-server [OPTIONS]\n\n\
                For more information, try '--help'.\n";
    assert_eq!(
        classify(text, Some(2), Phase::Session),
        SshFailure::UnsupportedMaxFps
    );
    let m = message(&SshFailure::UnsupportedMaxFps, &target());
    assert!(
        m.what.contains("lab-pc") && m.what.contains("--max-fps"),
        "{m:?}"
    );
    assert!(
        m.to_do.contains("60 fps")
            && m.to_do.contains("--max-fps")
            && m.to_do.contains("config.toml"),
        "{m:?}"
    );
}

#[test]
fn a_program_that_is_not_there_is_a_missing_client() {
    let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
    assert_eq!(from_spawn_error(&missing), SshFailure::ClientMissing);
    let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    assert!(matches!(
        from_spawn_error(&denied),
        SshFailure::Other { .. }
    ));
}

#[test]
fn the_log_line_has_the_class_the_exit_and_the_words() {
    let line = log_line(
        &SshFailure::KeyRefused,
        &target(),
        Some(255),
        "ssh-stderr-3.log",
    );
    assert!(
        line.starts_with("ssh failed: key_refused (ssh exit 255): "),
        "{line}"
    );
    assert!(line.contains("lab-pc did not accept a key"), "{line}");
    assert!(
        line.ends_with("(ssh's own text: ssh-stderr-3.log)"),
        "{line}"
    );
    let killed = log_line(&SshFailure::Unreachable, &target(), None, "x.log");
    assert!(killed.contains("ssh exit none"), "{killed}");
}

fn anchor_of(heading: &str) -> String {
    heading
        .trim_start_matches('#')
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-' || *c == ' ')
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

#[test]
fn every_guide_link_points_at_a_heading_of_the_guide() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(GUIDE_FILE);
    let guide = std::fs::read_to_string(&path).expect("the key guide");
    let anchors: Vec<String> = guide
        .lines()
        .filter(|line| line.starts_with('#'))
        .map(anchor_of)
        .collect();
    for guide_page in [
        Guide::TrustMachine,
        Guide::SetUpKey,
        Guide::KeyFileRights,
        Guide::PickOneKey,
        Guide::ChangedIdentity,
    ] {
        assert!(
            anchors.iter().any(|a| a == guide_page.anchor()),
            "{guide_page:?} -> {} in {anchors:?}",
            guide_page.anchor()
        );
    }
}

#[test]
fn a_connection_that_never_happened_beats_a_key_warning_before_it() {
    let text = "Load key \"/home/user/.ssh/id\": bad permissions\n\
                ssh: connect to host lab-pc port 22: Connection refused\n";
    assert_eq!(
        classify(text, Some(255), Phase::Session),
        SshFailure::Refused
    );
}

#[test]
fn text_that_redirects_or_hides_other_text_is_not_shown() {
    let text = "Received disconnect: \u{202E}evil\u{200B}\u{2028}line\u{2069}\n";
    let SshFailure::Other { last_line } = classify(text, Some(255), Phase::Session) else {
        panic!("expected Other");
    };
    assert_eq!(last_line, "Received disconnect: evilline");
}

#[test]
fn the_unreachable_sentence_uses_the_ssh_connect_timeout() {
    let msg = message(&SshFailure::Unreachable, &target());
    assert!(
        msg.what
            .contains(&format!("{} seconds", super::CONNECT_TIMEOUT_SECS)),
        "title must follow CONNECT_TIMEOUT_SECS: {}",
        msg.what
    );
}

#[test]
fn check_again_starts_the_tab_again_and_the_version_check_entry_point_is_gone() {
    let root = repo_root();
    let window =
        fs::read_to_string(root.join("crates/gliff-windows/src/window.rs")).expect("window.rs");
    let arm = check_again_arm(&window);
    assert!(
        arm.contains("tabs.reconnect"),
        "Check again starts the tab again: {arm}"
    );
    assert!(
        !arm.contains("check_server"),
        "Check again asks the server for its version: {arm}"
    );

    let mut named = Vec::new();
    for rel in ["crates/gliff-windows/src", "crates/gwin-verify/src"] {
        collect_version_check(&root.join(rel), &root, &mut named);
    }
    assert!(
        named.is_empty(),
        "the version-check entry point remains: {named:?}"
    );
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository root from the gliff-windows manifest")
}

fn check_again_arm(window: &str) -> &str {
    const ARM: &str = "Button::TryAgain | Button::CheckAgain =>";
    let start = window
        .find(ARM)
        .expect("Check again is grouped with Try again");
    let rest = &window[start + ARM.len()..];
    let end = rest.find("Button::").expect("the next button arm");
    &rest[..end]
}

fn collect_version_check(dir: &Path, root: &Path, named: &mut Vec<String>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => panic!("read {}: {err}", dir.display()),
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => panic!("read {}: {err}", dir.display()),
        };
        let path = entry.path();
        if path.is_dir() {
            collect_version_check(&path, root, named);
            continue;
        }
        if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
            continue;
        }
        if path.file_name().and_then(|name| name.to_str()) == Some("tests.rs") {
            continue;
        }
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) => panic!("read {}: {err}", path.display()),
        };
        if text.contains("check_server") {
            let shown = path.strip_prefix(root).unwrap_or(&path);
            named.push(shown.display().to_string());
        }
    }
}
