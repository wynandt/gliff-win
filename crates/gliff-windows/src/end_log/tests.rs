use std::io::Write;

use super::ClientExit;
use super::RunTally;
use super::TAIL_NOT_READ;
use super::client_exit_line;
use super::read_stderr_tail;
use super::run_tally;
use super::session_end_line;
use super::stderr_tail;
use crate::connect::SshFailure;
use crate::session::EndReason;
use crate::session::driver::SessionEnd;
use crate::session::machine::SessionStats;
use crate::test_dir::TestDir;

fn ended(reason: Option<EndReason>, ssh_exit: Option<i32>, errors: Vec<String>) -> SessionEnd {
    SessionEnd {
        reason,
        ssh_exit,
        errors,
        stats: SessionStats::default(),
        slot_dropped: 0,
        stderr_log: None,
    }
}

#[test]
fn every_client_exit_has_its_words_and_the_code() {
    let cases = [
        (
            ClientExit::WindowClosed { waited_out: false },
            Some(0),
            "client exit: the window was closed; exit code 0",
        ),
        (
            ClientExit::WindowClosed { waited_out: true },
            Some(1),
            "client exit: the window was closed; a session did not say Bye within 3 s; exit code 1",
        ),
        (
            ClientExit::WindowGone,
            Some(1),
            "client exit: the window was destroyed without a close request; exit code 1",
        ),
        (
            ClientExit::WindowsEnding,
            None,
            "client exit: Windows is signing out or shutting down; exit code not known",
        ),
        (
            ClientExit::HandedOver,
            Some(0),
            "client exit: another client was running; the machines were handed to it; exit code 0",
        ),
        (
            ClientExit::AlreadyRunning,
            Some(0),
            "client exit: another client was running; nothing to hand over; exit code 0",
        ),
        (
            ClientExit::Failed("refusing to start: bad\nconfig\u{1b}".to_owned()),
            Some(1),
            "client exit: error: refusing to start: badconfig; exit code 1",
        ),
    ];
    for (exit, code, want) in cases {
        assert_eq!(client_exit_line(&exit, code, None), want);
    }
}

#[test]
fn a_tally_is_appended_only_when_one_is_given() {
    let exit = ClientExit::WindowClosed { waited_out: false };
    let tally = RunTally {
        clean: 1,
        unclean: 1,
        start_failures: 2,
    };
    assert_eq!(
        client_exit_line(&exit, Some(1), Some(tally)),
        "client exit: the window was closed; exit code 1; sessions: 1 clean, 1 not clean, 2 failed to start"
    );
    assert!(
        !client_exit_line(&exit, Some(0), None).contains("sessions:"),
        "no tally means no session counts"
    );
}

#[test]
fn a_run_tally_counts_a_clean_bye_apart_from_every_other_end() {
    let ends = [
        ended(Some(EndReason::Bye), Some(0), Vec::new()),
        ended(Some(EndReason::Bye), Some(3), Vec::new()),
        ended(
            Some(EndReason::Link("closed".to_owned())),
            Some(1),
            Vec::new(),
        ),
        ended(None, None, vec!["session thread panicked".to_owned()]),
    ];
    assert_eq!(
        run_tally(2, &ends),
        RunTally {
            clean: 1,
            unclean: 3,
            start_failures: 2,
        }
    );
    assert_eq!(
        run_tally(0, &[]),
        RunTally {
            clean: 0,
            unclean: 0,
            start_failures: 0,
        }
    );
}

#[test]
fn a_session_line_names_each_reason_the_ssh_exit_and_the_errors() {
    let bye = session_end_line(
        Some(2),
        &ended(Some(EndReason::Bye), Some(0), Vec::new()),
        None,
    );
    assert_eq!(bye, "session 2: ended: the client said Bye; ssh exit 0");
    assert!(!bye.contains("ssh stderr tail"));

    let incompatible = session_end_line(
        Some(3),
        &ended(
            Some(EndReason::Incompatible("no chroma".to_owned())),
            Some(0),
            Vec::new(),
        ),
        None,
    );
    assert_eq!(
        incompatible,
        "session 3: ended: the server is incompatible: no chroma; ssh exit 0"
    );

    let host_ended = session_end_line(
        Some(5),
        &ended(
            Some(EndReason::EndedByHost(
                "The host ended the session".to_owned(),
            )),
            Some(0),
            Vec::new(),
        ),
        None,
    );
    assert_eq!(
        host_ended,
        "session 5: ended: the host ended the session: The host ended the session; ssh exit 0"
    );

    let server = session_end_line(
        None,
        &ended(
            Some(EndReason::ServerError {
                code: 300,
                message: "capture died".to_owned(),
            }),
            None,
            vec!["write: broken".to_owned(), "wait: late".to_owned()],
        ),
        Some("out of memory"),
    );
    assert_eq!(
        server,
        "session: ended: the server sent error 300: capture died; ssh exit none; \
         errors: write: broken; wait: late; ssh stderr tail: out of memory"
    );

    let link = session_end_line(
        Some(1),
        &ended(
            Some(EndReason::Link("read: closed\nmore".to_owned())),
            Some(1),
            Vec::new(),
        ),
        None,
    );
    assert_eq!(
        link,
        "session 1: ended: the link was lost: read: closedmore; ssh exit 1"
    );

    let ssh = session_end_line(
        Some(4),
        &ended(
            Some(EndReason::Ssh(SshFailure::HostKeyChanged)),
            Some(255),
            Vec::new(),
        ),
        None,
    );
    assert_eq!(
        ssh,
        "session 4: ended: ssh failed: host_key_changed; ssh exit 255"
    );
}

#[test]
fn a_thread_that_ended_before_the_protocol_names_the_panic() {
    let line = session_end_line(
        None,
        &ended(None, None, vec!["session thread panicked".to_owned()]),
        None,
    );
    assert_eq!(
        line,
        "session: ended: the session thread ended before the protocol ran; ssh exit none; \
         errors: session thread panicked"
    );
    assert!(!line.contains("ssh stderr tail"));
}

#[test]
fn an_empty_tail_is_left_off_the_session_line() {
    let line = session_end_line(
        Some(1),
        &ended(Some(EndReason::Bye), Some(3), Vec::new()),
        Some("  \n"),
    );
    assert_eq!(line, "session 1: ended: the client said Bye; ssh exit 3");
}

#[test]
fn a_stderr_tail_keeps_the_last_six_lines_and_cuts_a_long_one() {
    let seven: String = (1..=7).map(|n| format!("line {n}\n")).collect();
    assert_eq!(
        stderr_tail(&seven).as_deref(),
        Some("line 2 | line 3 | line 4 | line 5 | line 6 | line 7")
    );

    let long = "!".repeat(300);
    let cut = stderr_tail(&long).expect("a long line still yields a tail");
    assert_eq!(cut, format!("{}...", "!".repeat(200)));
    assert!(!cut.contains(&"!".repeat(201)));
}

#[test]
fn a_stderr_tail_drops_control_characters_and_keeps_crlf_lines() {
    let marked = "hello\u{1b}[31mworld\r\nnext\r\n";
    assert_eq!(
        stderr_tail(marked).as_deref(),
        Some("hello[31mworld | next")
    );
    assert_eq!(stderr_tail("only\0\x1bdone").as_deref(), Some("onlydone"));
}

#[test]
fn a_fingerprint_a_path_and_a_key_blob_do_not_survive_the_tail() {
    let text = "\
The fingerprint for the ED25519 key sent by the remote host is
SHA256:kewFiRGj02X1n6KzFRID5mmHmKrpaXNy/Wgiqp4o4rw.
Offending ED25519 key in /home/user/.ssh/known_hosts:4
MD5:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:00
ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl
Host key verification failed.
";
    let tail = stderr_tail(text).expect("tail");
    assert!(tail.contains("SHA256:(hidden)"), "{tail}");
    assert!(tail.contains("MD5:(hidden)"), "{tail}");
    assert!(tail.contains("(a file)"), "{tail}");
    assert!(tail.contains("(hidden)"), "{tail}");
    assert!(tail.contains("Host key verification failed."), "{tail}");
    assert!(!tail.contains("kewFiRGj02X1n6KzFRID5mmHmKrpaXNy"), "{tail}");
    assert!(!tail.contains("/home/user"), "{tail}");
    assert!(!tail.contains("AAAAC3Nza"), "{tail}");
    assert!(!tail.contains("11:22:33:44"), "{tail}");
}

#[test]
fn the_host_changed_corpus_leaks_no_path() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/ssh_corpus/openssh-10.0p2-linux/host_changed.stderr");
    let text = std::fs::read_to_string(&path).expect("corpus");
    let tail = stderr_tail(&text).expect("corpus tail");
    assert!(tail.contains("(a file)"), "{tail}");
    assert!(!tail.contains("/home/"), "{tail}");
    assert!(!tail.contains("kh_other"), "{tail}");
    assert!(tail.contains("Host key verification failed."), "{tail}");
}

#[test]
fn a_file_larger_than_the_read_keeps_only_the_tail_and_drops_the_cut_line() {
    let dir = TestDir::new();
    let path = dir.path().join("stderr.log");
    let mut file = std::fs::File::create(&path).expect("create");
    let early = "secret-early-marker\n";
    file.write_all(early.as_bytes()).expect("write marker");
    let filler = "filler line that must not be the tail\n";
    while file.metadata().expect("len").len() < 20 * 1024 {
        file.write_all(filler.as_bytes()).expect("write filler");
    }
    let xs = "X".repeat(16 * 1024 + 32);
    file.write_all(xs.as_bytes()).expect("write partial");
    file.write_all(b"\nonly-complete\n").expect("write tail");
    drop(file);

    let tail = read_stderr_tail(&path).expect("tail of a long file");
    assert_eq!(tail, "only-complete");
    assert!(!tail.contains("secret-early-marker"), "{tail}");
    assert!(!tail.contains('X'), "{tail}");
    assert!(!tail.contains("filler"), "{tail}");
}

#[test]
fn a_secret_at_the_cut_is_hidden_whole_not_cut_into_a_prefix() {
    let pad = "x ".repeat(92);
    let key = "AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
    let tail = stderr_tail(&format!("{pad}{key}")).expect("a tail");
    assert!(!tail.contains("AAAAC3Nza"), "{tail}");
    assert!(tail.ends_with("(hidden)"), "{tail}");
    let md5 = "MD5:16:27:ac:a5:76:28:2d:36:63:1b:56:4d:eb:df:a6:48";
    let tail = stderr_tail(&format!("{}{md5}", "x ".repeat(98))).expect("a tail");
    assert!(!tail.contains("16:27"), "{tail}");
}

#[test]
fn every_fingerprint_form_is_hidden() {
    let cases = [
        "sha256:kewFiRGj02X1n6KzFRID5mmHmKrpaXNy/Wgiqp4o4rw",
        "SHA256:kewFiRGj02X1n6KzFRID5mmHmKrpaXNy_Wgiqp4o4rw-",
        "SHA512:abcd",
        "key 16:27:ac:a5:76:28:2d:36:63:1b:56:4d:eb:df:a6:48",
        "digest 1627ACA576282D36631B564DEBDFA648",
        "token=3F5A9C0E1B2D4F6A8C0E2B4D6F8A0C2E4B6D8F0A2C4E6B8D0F2A4C6E8B0D2F4A",
    ];
    for case in cases {
        let tail = stderr_tail(case).expect("a tail");
        for secret in [
            "kewFiRGj",
            "Wgiqp4o4rw",
            "abcd",
            "16:27",
            "1627ACA5",
            "3F5A9C0E",
        ] {
            assert!(!tail.contains(secret), "{case} -> {tail}");
        }
    }
}

#[test]
fn secret_values_and_private_key_blocks_are_hidden() {
    let text = "\
debug1: password=hunter2 passphrase: s3cret PASS=abc
Authorization: Bearer ghp_abcdefghijklmnopqrstuvwxyz
token ghp_shorttoken
debug1: channel 0: setting env API_TOKEN = \"tok en\"
-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW
QyNTUxOQAAACDjKqp5Fc65tE
-----END OPENSSH PRIVATE KEY-----
~alice and ~/.ssh/id_rsa
";
    let tail = stderr_tail(text).expect("a tail");
    for secret in [
        "hunter2", "s3cret", "abc", "ghp_", "tok en", "QyNTUx", "b3Blbn", "alice",
    ] {
        assert!(!tail.contains(secret), "{secret} in {tail}");
    }
    assert!(tail.contains("(private key hidden)"), "{tail}");
    let open_block =
        stderr_tail("-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA\n").expect("a tail");
    assert_eq!(open_block, "(private key hidden)");
}

#[test]
fn invisible_and_control_characters_cannot_fake_or_hide_a_log_line() {
    let text = "real\r2026-01-01T00:00:00Z client exit: forged \u{1b}[2J\u{1b}]0;t\u{7} \u{9b}31m \0 a\u{202e}b\u{2066}c\u{2069}\u{61c}d\u{200e}\u{feff}\u{2028}\u{85}e";
    let tail = stderr_tail(text).expect("a tail");
    assert!(
        !tail
            .chars()
            .any(|c| c.is_control() || crate::connect::diag::is_invisible_format(c)),
        "{tail:?}"
    );
    let line = session_end_line(
        Some(9),
        &ended(
            Some(EndReason::ServerError {
                code: 300,
                message: text.to_owned(),
            }),
            Some(0),
            vec![text.to_owned()],
        ),
        Some(text),
    );
    assert!(
        !line
            .chars()
            .any(|c| c.is_control() || crate::connect::diag::is_invisible_format(c)),
        "{line:?}"
    );
}

#[test]
fn server_link_and_error_text_get_the_same_scrub_as_the_tail() {
    let text = "Offering SHA256:kewFiRGj02X1n6KzFRID5mmHmKrpaXNy/Wgiqp4o4rw from C:\\Users\\alice\\.ssh\\id_ed25519 password=hunter2";
    for reason in [
        EndReason::ServerError {
            code: 300,
            message: text.to_owned(),
        },
        EndReason::EndedByHost(text.to_owned()),
        EndReason::Link(text.to_owned()),
        EndReason::Incompatible(text.to_owned()),
    ] {
        let line = session_end_line(
            Some(1),
            &ended(Some(reason), Some(255), vec![text.to_owned()]),
            None,
        );
        for secret in ["kewFiRGj", "alice", "hunter2"] {
            assert!(!line.contains(secret), "{line}");
        }
    }
    let exit = client_exit_line(&ClientExit::Failed(text.to_owned()), Some(1), None);
    assert!(
        !exit.contains("alice") && !exit.contains("hunter2"),
        "{exit}"
    );
}

#[cfg(unix)]
#[test]
fn a_link_in_place_of_the_stderr_file_is_not_read() {
    let dir = TestDir::new();
    let secret = dir.path().join("secret.txt");
    std::fs::write(&secret, "line one\nnot for the log\n").expect("write secret");
    let link = dir.path().join("ssh-stderr-1.log");
    std::os::unix::fs::symlink(&secret, &link).expect("symlink");
    assert_eq!(read_stderr_tail(&link).as_deref(), Some(TAIL_NOT_READ));
    let folder = dir.path().join("ssh-stderr-2.log");
    std::fs::create_dir(&folder).expect("a folder");
    assert_eq!(read_stderr_tail(&folder).as_deref(), Some(TAIL_NOT_READ));
}

#[test]
fn a_hard_link_in_place_of_the_stderr_file_is_not_read() {
    let dir = TestDir::new();
    let secret = dir.path().join("secret.txt");
    std::fs::write(&secret, "line one\nnot for the log\n").expect("write secret");
    assert_eq!(
        read_stderr_tail(&secret).as_deref(),
        Some("line one | not for the log")
    );
    let hard = dir.path().join("ssh-stderr-1.log");
    std::fs::hard_link(&secret, &hard).expect("hard link");
    assert_eq!(read_stderr_tail(&hard).as_deref(), Some(TAIL_NOT_READ));
    assert_eq!(read_stderr_tail(&dir.path().join("missing.log")), None);
    let line = session_end_line(
        Some(1),
        &ended(None, Some(255), vec![]),
        read_stderr_tail(&hard).as_deref(),
    );
    assert!(
        line.ends_with("; ssh stderr tail: (not read: the file is not a plain file)"),
        "{line}"
    );
    assert!(!line.contains("not for the log"), "{line}");
}

#[test]
fn a_private_key_inside_one_line_is_hidden_whole() {
    let text = "error: -----BEGIN OPENSSH PRIVATE KEY-----?b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAE?-----END OPENSSH PRIVATE KEY-----?after";
    let line = session_end_line(
        Some(1),
        &ended(Some(EndReason::Link(text.to_owned())), Some(255), vec![]),
        None,
    );
    assert!(!line.contains("b3BlbnNz"), "{line}");
    assert!(line.contains("error: (private key hidden)?after"), "{line}");
    let open = one_line_of("x -----BEGIN RSA PRIVATE KEY-----?MIIEpAIBAAKCAQEA");
    assert_eq!(open, "x (private key hidden)");
}

fn one_line_of(text: &str) -> String {
    super::one_line(text)
}
