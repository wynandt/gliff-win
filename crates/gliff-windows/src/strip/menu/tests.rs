use super::Command;
use super::Entry;
use super::Mark;
use super::RecentChoice;
use super::RecentRow;
use super::chevron_list;
use super::dot_command;
use super::radio_groups;
use super::recent_menu;
use super::run;
use super::tab_menu;
use crate::cli::Screen;
use crate::history::HostTarget;
use crate::machine_choices::Connection;
use crate::machine_choices::Origin;
use crate::machine_choices::Running;
use crate::machine_choices::Scale;
use crate::settings::MaxFps;
use crate::strip::DotState;
use crate::tabs::Effect;
use crate::tabs::Status;
use crate::tabs::Tabs;

fn reconnecting() -> Status {
    Status::Reconnecting {
        attempt: 2,
        of: 5,
        why: "gone".into(),
        at: None,
    }
}

fn plain() -> Connection {
    Connection {
        screen: Screen::Mirror,
        screen_origin: Origin::Default,
        screen_lock: None,
        scale: Scale::Auto,
        scale_origin: Origin::Default,
        max_fps: MaxFps::default(),
        max_fps_origin: Origin::Default,
        max_fps_lock: None,
        share_clipboard: true,
        share_origin: Origin::Default,
        share_lock: None,
        sharp_colour: false,
        sharp_origin: Origin::Default,
        gpu_decode: false,
        gpu_origin: Origin::Default,
        send_win_l: false,
        send_win_l_origin: Origin::Default,
        send_win_l_lock: None,
    }
}

fn labels(status: &Status) -> Vec<&'static str> {
    tab_menu(status, &plain(), None, None, 60.0)
        .into_iter()
        .map(|e| match e {
            Entry::Item { label, .. } | Entry::Submenu { label, .. } => label,
            Entry::Separator => "-",
            Entry::Choice { .. } | Entry::Note(_) => "?",
        })
        .collect()
}

fn commands(status: &Status) -> Vec<Command> {
    tab_menu(status, &plain(), None, None, 60.0)
        .into_iter()
        .filter_map(|e| match e {
            Entry::Item { command, .. } => Some(command),
            _ => None,
        })
        .collect()
}

fn connection_rows(connection: &Connection) -> Vec<String> {
    rows_for(&Status::Streaming, connection, None)
}

fn rows_unusable(connection: &Connection, reason: &str) -> Vec<String> {
    rows_from(tab_menu(
        &Status::Streaming,
        connection,
        None,
        Some(reason),
        60.0,
    ))
}

fn rows_for(status: &Status, connection: &Connection, live: Option<&Running>) -> Vec<String> {
    rows_for_hz(status, connection, live, 60.0)
}

fn rows_for_hz(
    status: &Status,
    connection: &Connection,
    live: Option<&Running>,
    refresh_hz: f64,
) -> Vec<String> {
    rows_from(tab_menu(status, connection, live, None, refresh_hz))
}

fn rows_from(entries: Vec<Entry>) -> Vec<String> {
    let rows = entries
        .into_iter()
        .find_map(|e| match e {
            Entry::Submenu {
                label: "Connection settings",
                rows,
            } => Some(rows),
            _ => None,
        })
        .expect("a Connection settings submenu");
    rows.into_iter()
        .map(|row| match row {
            Entry::Note(text) => format!("# {text}"),
            Entry::Separator => "-".to_owned(),
            Entry::Item { label, .. } => format!("=> {label}"),
            Entry::Choice {
                label,
                mark,
                selected,
                enabled,
                ..
            } => {
                let box_ = match (mark, selected) {
                    (Mark::Radio, true) => "(o)",
                    (Mark::Radio, false) => "( )",
                    (Mark::Check, true) => "[x]",
                    (Mark::Check, false) => "[ ]",
                };
                format!("{}{box_} {label}", if enabled { "" } else { "~" })
            }
            other => panic!("unexpected row {other:?}"),
        })
        .collect()
}

fn choice_commands(connection: &Connection) -> Vec<Command> {
    let entries = tab_menu(&Status::Streaming, connection, None, None, 60.0);
    let rows = entries.into_iter().find_map(|e| match e {
        Entry::Submenu { rows, .. } => Some(rows),
        _ => None,
    });
    rows.expect("a submenu")
        .into_iter()
        .filter_map(|e| match e {
            Entry::Choice { command, .. } => Some(command),
            _ => None,
        })
        .collect()
}

#[test]
fn a_stopped_tab_can_be_connected_copied_and_forgotten() {
    assert_eq!(
        labels(&Status::Stopped),
        [
            "Connect",
            "-",
            "Copy address",
            "Connection settings",
            "-",
            "Forget"
        ]
    );
}

#[test]
fn a_tab_with_a_session_can_be_restarted_or_disconnected() {
    for status in [Status::Connecting, Status::Streaming, reconnecting()] {
        assert_eq!(
            labels(&status),
            [
                "Reconnect",
                "Disconnect",
                "-",
                "Copy address",
                "Connection settings",
                "-",
                "Disconnect and forget"
            ],
            "{status:?}"
        );
    }
}

#[test]
fn a_tab_that_gave_up_can_be_reconnected_but_has_nothing_to_disconnect() {
    let status = Status::GaveUp("no route".into());
    assert_eq!(
        labels(&status),
        [
            "Reconnect",
            "-",
            "Copy address",
            "Connection settings",
            "-",
            "Forget"
        ]
    );
    assert!(!commands(&status).contains(&Command::Disconnect));
}

#[test]
fn the_dot_button_stops_a_running_tab_and_forgets_the_rest() {
    for status in [Status::Connecting, Status::Streaming, reconnecting()] {
        assert_eq!(dot_command(&status), Command::Disconnect, "{status:?}");
    }
    for status in [Status::Stopped, Status::GaveUp("x".into())] {
        assert_eq!(dot_command(&status), Command::Forget, "{status:?}");
    }
}

#[test]
fn commands_become_calls_on_the_tabs() {
    let mut tabs = Tabs::new();
    tabs.open(&"u@one".parse().expect("a host"));
    tabs.open(&"u@two".parse().expect("a host"));
    let first = tabs.iter().next().expect("a tab").id();
    let second = tabs.iter().nth(1).expect("a tab").id();
    assert_eq!(tabs.tab(second).expect("tab").status(), &Status::Connecting);
    let old = tabs.tab(second).expect("tab").session().expect("a session");

    let effects = run(Command::Disconnect, second, &mut tabs);
    assert!(effects.contains(&Effect::Persist));
    assert_eq!(tabs.tab(second).expect("tab").status(), &Status::Stopped);
    tabs.closed(old);

    let effects = run(Command::Connect, second, &mut tabs);
    assert!(
        effects.iter().any(|e| matches!(e, Effect::Start { .. })),
        "{effects:?}"
    );
    assert_eq!(tabs.tab(second).expect("tab").status(), &Status::Connecting);

    assert!(run(Command::CopyAddress, first, &mut tabs).is_empty());
    for command in [
        Command::ShowAs(Screen::Own),
        Command::Scale(Scale::Percent160),
        Command::ShareClipboard(false),
    ] {
        assert!(run(command, first, &mut tabs).is_empty(), "{command:?}");
    }
    assert_eq!(tabs.len(), 2, "a choice does not touch the tabs");
    run(Command::Forget, first, &mut tabs);
    assert_eq!(tabs.len(), 1);
}

#[test]
fn the_chevron_lists_every_tab_with_its_dot_chord_and_check() {
    let mut tabs = Tabs::new();
    for n in 1..=11 {
        tabs.open(&format!("u@h{n}").parse().expect("a host"));
    }
    let rows: Vec<_> = tabs
        .iter()
        .map(|t| (t.id(), t.target().to_string(), DotState::Live))
        .collect();
    let shown = rows[1].0;
    let list = chevron_list(&rows, Some(shown));
    assert_eq!(list.len(), 11);
    assert_eq!(list[0].label, "\u{25CF} u@h1\tCtrl+Alt+1");
    assert_eq!(list[8].label, "\u{25CF} u@h9\tCtrl+Alt+9");
    assert_eq!(list[9].label, "\u{25CF} u@h10");
    assert_eq!(
        list.iter()
            .filter(|r| r.checked)
            .map(|r| r.id)
            .collect::<Vec<_>>(),
        [shown]
    );
}

#[test]
fn every_dot_has_its_own_menu_character() {
    let mut seen: Vec<char> = [
        DotState::Stopped,
        DotState::Connecting,
        DotState::Live,
        DotState::Reconnecting,
        DotState::Failed,
    ]
    .into_iter()
    .map(super::dot_char)
    .collect();
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), 5);
}

mod recent {
    use super::*;

    fn host(text: &str) -> HostTarget {
        text.parse().expect("a host")
    }

    fn item(label: &str, choice: RecentChoice) -> RecentRow {
        RecentRow::Item {
            label: label.to_owned(),
            choice: Some(choice),
        }
    }

    #[test]
    fn hosts_come_first_then_forget_and_clear_history() {
        let hosts = [host("user@203.0.113.1"), host("b@example.net")];
        assert_eq!(
            recent_menu(&hosts, true),
            vec![
                item("user@203.0.113.1", RecentChoice::Pick(hosts[0].clone())),
                item("b@example.net", RecentChoice::Pick(hosts[1].clone())),
                RecentRow::Separator,
                RecentRow::Submenu {
                    label: "Forget".to_owned(),
                    rows: vec![
                        item("user@203.0.113.1", RecentChoice::Forget(hosts[0].clone())),
                        item("b@example.net", RecentChoice::Forget(hosts[1].clone())),
                    ],
                },
                item("Clear history", RecentChoice::Clear),
            ]
        );
    }

    #[test]
    fn with_no_hosts_the_menu_says_so_and_offers_nothing() {
        assert_eq!(
            recent_menu(&[], true),
            vec![RecentRow::Item {
                label: "No recent hosts".to_owned(),
                choice: None,
            }]
        );
    }

    #[test]
    fn with_remembering_off_the_menu_says_that_instead() {
        assert_eq!(
            recent_menu(&[host("user@203.0.113.1")], false),
            vec![RecentRow::Item {
                label: "Recent hosts are off".to_owned(),
                choice: None,
            }]
        );
    }
}

#[test]
fn every_tab_menu_has_connection_settings_between_copy_address_and_forget() {
    for status in [
        Status::Stopped,
        Status::Connecting,
        Status::Streaming,
        reconnecting(),
        Status::GaveUp("x".into()),
    ] {
        let labels = labels(&status);
        let at = labels
            .iter()
            .position(|l| *l == "Connection settings")
            .unwrap_or_else(|| panic!("no submenu for {status:?}"));
        assert_eq!(labels[at - 1], "Copy address");
        assert_eq!(labels[at + 1], "-");
    }
}

#[test]
fn the_submenu_shows_the_machines_choices_and_when_they_apply() {
    assert_eq!(
        connection_rows(&plain()),
        [
            "# Show as",
            "(o) Mirror the remote screen",
            "( ) Own screen",
            "-",
            "# Scale",
            "~(o) Auto",
            "~( ) 125%",
            "~( ) 160%",
            "~( ) 200%",
            "-",
            "# Max frame rate",
            "(o) 60 fps",
            "( ) 120 fps",
            "( ) 144 fps",
            "( ) 240 fps",
            "( ) Match monitor",
            "-",
            "[x] Share clipboard",
            "[ ] Sharp colour",
            "[ ] GPU decode",
            "-",
            "[ ] Send Win+L to this machine",
            "# Applies at once. Windows lock shortcuts are off while this window has the keyboard",
            "-",
            "# Applies the next time this tab connects",
        ]
    );
    let own = Connection {
        screen: Screen::Own,
        screen_origin: Origin::Machine,
        scale: Scale::Percent160,
        scale_origin: Origin::Machine,
        max_fps: MaxFps::Monitor,
        max_fps_origin: Origin::Machine,
        share_clipboard: false,
        share_origin: Origin::Machine,
        sharp_colour: true,
        sharp_origin: Origin::Machine,
        gpu_decode: true,
        gpu_origin: Origin::Machine,
        ..plain()
    };
    let rows = connection_rows(&own);
    assert_eq!(rows[1], "( ) Mirror the remote screen");
    assert_eq!(rows[2], "(o) Own screen");
    assert_eq!(rows[4], "# Scale");
    assert_eq!(rows[5], "( ) Auto");
    assert_eq!(rows[6], "( ) 125%");
    assert_eq!(rows[7], "(o) 160%");
    assert_eq!(rows[8], "( ) 200%");
    assert_eq!(rows[10], "# Max frame rate");
    assert_eq!(rows[11], "( ) 60 fps");
    assert_eq!(rows[12], "( ) 120 fps");
    assert_eq!(rows[13], "( ) 144 fps");
    assert_eq!(rows[14], "( ) 240 fps");
    assert_eq!(rows[15], "(o) Match monitor");
    assert_eq!(rows[17], "[ ] Share clipboard");
    assert_eq!(rows[18], "[x] Sharp colour");
    assert_eq!(rows[19], "[x] GPU decode");
}

#[test]
fn a_row_asks_for_the_other_value_than_the_one_it_shows() {
    assert_eq!(
        choice_commands(&plain()),
        [
            Command::ShowAs(Screen::Mirror),
            Command::ShowAs(Screen::Own),
            Command::Scale(Scale::Auto),
            Command::Scale(Scale::Percent125),
            Command::Scale(Scale::Percent160),
            Command::Scale(Scale::Percent200),
            Command::MaxFps(MaxFps::Fixed(60)),
            Command::MaxFps(MaxFps::Fixed(120)),
            Command::MaxFps(MaxFps::Fixed(144)),
            Command::MaxFps(MaxFps::Fixed(240)),
            Command::MaxFps(MaxFps::Monitor),
            Command::ShareClipboard(false),
            Command::SharpColour(true),
            Command::GpuDecode(true),
            Command::SendWinL(true),
        ]
    );
    let off = Connection {
        share_clipboard: false,
        ..plain()
    };
    assert_eq!(choice_commands(&off)[11], Command::ShareClipboard(true));
}

#[test]
fn a_locked_row_is_greyed_and_gives_its_reason() {
    let locked = Connection {
        screen: Screen::Own,
        screen_origin: Origin::Flag,
        screen_lock: Some("Locked: this window was started with --headless, which applies to every machine.".to_owned()),
        scale: Scale::Auto,
        scale_origin: Origin::Default,
        max_fps: MaxFps::Fixed(120),
        max_fps_origin: Origin::Flag,
        max_fps_lock: Some("Locked: this window was started with --max-fps, which applies to every machine.".to_owned()),
        share_clipboard: false,
        share_origin: Origin::Flag,
        share_lock: Some("Locked: this window was started with --no-clipboard, which turns the clipboard off for every machine.".to_owned()),
        sharp_colour: false,
        sharp_origin: Origin::Default,
        gpu_decode: false,
        gpu_origin: Origin::Default,
        send_win_l: false,
        send_win_l_origin: Origin::Flag,
        send_win_l_lock: Some(
            "Locked: this window was started with --super-l, which applies to every machine."
                .to_owned(),
        ),
    };
    assert_eq!(
        connection_rows(&locked),
        [
            "# Show as",
            "~( ) Mirror the remote screen",
            "~(o) Own screen",
            "# Locked: this window was started with --headless, which applies to every machine.",
            "-",
            "# Scale",
            "(o) Auto",
            "( ) 125%",
            "( ) 160%",
            "( ) 200%",
            "-",
            "# Max frame rate",
            "~( ) 60 fps",
            "~(o) 120 fps",
            "~( ) 144 fps",
            "~( ) 240 fps",
            "~( ) Match monitor",
            "# Locked: this window was started with --max-fps, which applies to every machine.",
            "-",
            "~[ ] Share clipboard",
            "# Locked: this window was started with --no-clipboard, which turns the clipboard off for every machine.",
            "[ ] Sharp colour",
            "[ ] GPU decode",
            "-",
            "~[ ] Send Win+L to this machine",
            "# Locked: this window was started with --super-l, which applies to every machine.",
            "-",
            "# Applies the next time this tab connects",
        ]
    );
    let screen_only = Connection {
        share_lock: None,
        share_clipboard: true,
        ..locked
    };
    let rows = connection_rows(&screen_only);
    assert!(rows.contains(&"[x] Share clipboard".to_owned()), "{rows:?}");
    let unusable = "Not available: the registry refused it. Win+L locks Windows.";
    let chosen = Connection {
        send_win_l: true,
        send_win_l_origin: Origin::Machine,
        send_win_l_lock: None,
        ..plain()
    };
    let rows = rows_unusable(&chosen, unusable);
    let at = rows
        .iter()
        .position(|row| row == "[x] Send Win+L to this machine")
        .expect("the Win+L row, ticked and usable");
    assert_eq!(rows[at + 1], format!("# {unusable}"));
    let rows = rows_unusable(&screen_only, unusable);
    assert!(
        rows.contains(
            &"# Locked: this window was started with --super-l, which applies to every machine."
                .to_owned()
        ),
        "{rows:?}"
    );
}

fn started_like_plain() -> Running {
    plain().running(60.0)
}

fn own_screen() -> Connection {
    Connection {
        screen: Screen::Own,
        screen_origin: Origin::Machine,
        ..plain()
    }
}

#[test]
fn a_changed_choice_on_a_running_tab_offers_to_reconnect_instead_of_the_old_line() {
    let sharp = Connection {
        sharp_colour: true,
        sharp_origin: Origin::Machine,
        ..plain()
    };
    for (status, chosen) in [
        (Status::Connecting, own_screen()),
        (Status::Streaming, own_screen()),
        (Status::Streaming, sharp),
    ] {
        let rows = rows_for(&status, &chosen, Some(&started_like_plain()));
        assert_eq!(
            rows.last().map(String::as_str),
            Some("=> Reconnect now to apply"),
            "{status:?}: {rows:?}"
        );
        assert!(
            !rows.iter().any(|r| r.contains("Applies the next time")),
            "{status:?}: {rows:?}"
        );
    }
}

#[test]
fn the_reconnect_row_does_what_the_reconnect_item_does() {
    let entries = tab_menu(
        &Status::Streaming,
        &own_screen(),
        Some(&started_like_plain()),
        None,
        60.0,
    );
    let rows = entries
        .iter()
        .find_map(|e| match e {
            Entry::Submenu { rows, .. } => Some(rows),
            _ => None,
        })
        .expect("a submenu");
    assert_eq!(
        rows.last(),
        Some(&Entry::Item {
            command: Command::Reconnect,
            label: "Reconnect now to apply",
        })
    );
    assert_eq!(commands(&Status::Streaming)[0], Command::Reconnect);
}

#[test]
fn reconnect_now_to_apply_restarts_the_running_session() {
    let mut tabs = Tabs::new();
    let open = tabs.open(&"u@one".parse().expect("a host"));
    let id = tabs.iter().next().expect("a tab").id();
    let old = tabs.tab(id).expect("tab").session().expect("a session");
    tabs.connected(old, std::time::Instant::now());
    assert!(open.iter().any(|e| matches!(e, Effect::Start { .. })));
    assert_eq!(tabs.tab(id).expect("tab").status(), &Status::Streaming);

    let entries = tab_menu(
        tabs.tab(id).expect("tab").status(),
        &own_screen(),
        Some(&started_like_plain()),
        None,
        60.0,
    );
    let reconnect = entries
        .into_iter()
        .find_map(|e| match e {
            Entry::Submenu { rows, .. } => rows.into_iter().last(),
            _ => None,
        })
        .expect("a reconnect row");
    let Entry::Item {
        command,
        label: "Reconnect now to apply",
    } = reconnect
    else {
        panic!("expected Reconnect now to apply row, got {reconnect:?}");
    };

    let effects = run(command, id, &mut tabs);
    assert_eq!(
        effects,
        vec![
            Effect::InputTo(None),
            Effect::ReleaseInput(old),
            Effect::ClipRevoke(old),
            Effect::ClipCancel(old),
            Effect::PresentNothing,
            Effect::ClipGone(old),
            Effect::Stop(old),
        ]
    );
    assert_eq!(tabs.shown(), Some(id));
    assert_eq!(tabs.tab(id).expect("tab").session(), None);

    let restart = tabs.closed(old);
    let new = tabs
        .tab(id)
        .expect("tab")
        .session()
        .expect("a fresh session after close");
    assert_ne!(new, old);
    assert_eq!(
        restart,
        vec![
            Effect::Start {
                tab: id,
                session: new,
                target: "u@one".parse().expect("a host"),
                cause: crate::tabs::Cause::User,
            },
            Effect::InputTo(Some(new)),
            Effect::Present(new),
        ]
    );
    assert_eq!(tabs.tab(id).expect("tab").status(), &Status::Connecting);
    assert_eq!(tabs.shown(), Some(id));
}

#[test]
fn with_nothing_pending_the_static_line_stays() {
    let rows = rows_for(&Status::Streaming, &plain(), Some(&started_like_plain()));
    assert_eq!(
        rows.last().map(String::as_str),
        Some("# Applies the next time this tab connects")
    );
    let live = own_screen().running(60.0);
    let rows = rows_for(&Status::Streaming, &own_screen(), Some(&live));
    assert_eq!(
        rows.last().map(String::as_str),
        Some("# Applies the next time this tab connects")
    );
}

#[test]
fn a_tab_with_no_live_session_keeps_the_static_line() {
    for status in [Status::Stopped, reconnecting(), Status::GaveUp("x".into())] {
        let rows = rows_for(&status, &own_screen(), Some(&started_like_plain()));
        assert_eq!(
            rows.last().map(String::as_str),
            Some("# Applies the next time this tab connects"),
            "{status:?}"
        );
    }
    let rows = rows_for(&Status::Streaming, &own_screen(), None);
    assert_eq!(
        rows.last().map(String::as_str),
        Some("# Applies the next time this tab connects")
    );
}

#[test]
fn scale_radios_are_enabled_in_own_screen_mode_and_greyed_out_in_mirror_mode() {
    let mirror_rows = connection_rows(&plain());
    assert!(
        mirror_rows.windows(5).any(|w| {
            w == [
                "# Scale",
                "~(o) Auto",
                "~( ) 125%",
                "~( ) 160%",
                "~( ) 200%",
            ]
        }),
        "expected four greyed-out Scale radios in Mirror mode: {mirror_rows:?}"
    );

    let mirror_saved = Connection {
        scale: Scale::Percent160,
        scale_origin: Origin::Machine,
        ..plain()
    };
    let mirror_saved_rows = connection_rows(&mirror_saved);
    assert!(
        mirror_saved_rows.windows(5).any(|w| {
            w == [
                "# Scale",
                "~( ) Auto",
                "~( ) 125%",
                "~(o) 160%",
                "~( ) 200%",
            ]
        }),
        "expected saved Scale to stay marked but greyed out in Mirror mode: {mirror_saved_rows:?}"
    );

    for (scale, expected) in [
        (
            Scale::Auto,
            ["# Scale", "(o) Auto", "( ) 125%", "( ) 160%", "( ) 200%"],
        ),
        (
            Scale::Percent125,
            ["# Scale", "( ) Auto", "(o) 125%", "( ) 160%", "( ) 200%"],
        ),
        (
            Scale::Percent160,
            ["# Scale", "( ) Auto", "( ) 125%", "(o) 160%", "( ) 200%"],
        ),
        (
            Scale::Percent200,
            ["# Scale", "( ) Auto", "( ) 125%", "( ) 160%", "(o) 200%"],
        ),
    ] {
        let own = Connection {
            scale,
            scale_origin: Origin::Machine,
            ..own_screen()
        };
        let rows = connection_rows(&own);
        assert!(
            rows.windows(5).any(|w| w == expected),
            "scale {scale:?}: {rows:?}"
        );
    }
}

#[test]
fn a_changed_scale_offers_reconnect_in_own_screen_but_not_in_mirror() {
    let live_own = own_screen().running(60.0);
    let changed_own = Connection {
        scale: Scale::Percent160,
        scale_origin: Origin::Machine,
        ..own_screen()
    };
    let rows = rows_for(&Status::Streaming, &changed_own, Some(&live_own));
    assert_eq!(
        rows.last().map(String::as_str),
        Some("=> Reconnect now to apply")
    );

    let live_mirror = plain().running(60.0);
    let mirror_with_saved_scale = Connection {
        scale: Scale::Percent200,
        scale_origin: Origin::Machine,
        ..plain()
    };
    let rows = rows_for(
        &Status::Streaming,
        &mirror_with_saved_scale,
        Some(&live_mirror),
    );
    assert_eq!(
        rows.last().map(String::as_str),
        Some("# Applies the next time this tab connects")
    );
}

#[test]
fn radio_groups_identifies_show_as_and_scale_independently() {
    let submenu_rows = |connection: &Connection| -> Vec<Entry> {
        tab_menu(&Status::Streaming, connection, None, None, 60.0)
            .into_iter()
            .find_map(|e| match e {
                Entry::Submenu {
                    label: "Connection settings",
                    rows,
                } => Some(rows),
                _ => None,
            })
            .expect("Connection settings submenu")
    };
    let own = Connection {
        scale: Scale::Percent160,
        scale_origin: Origin::Machine,
        max_fps: MaxFps::Fixed(144),
        max_fps_origin: Origin::Machine,
        ..own_screen()
    };
    assert_eq!(
        radio_groups(&submenu_rows(&own)),
        vec![(1, 2, 2), (5, 8, 7), (11, 15, 13)]
    );

    let locked = Connection {
        screen_lock: Some("Locked: --headless".to_owned()),
        scale: Scale::Percent200,
        scale_origin: Origin::Machine,
        max_fps: MaxFps::Monitor,
        max_fps_origin: Origin::Machine,
        ..own_screen()
    };
    assert_eq!(
        radio_groups(&submenu_rows(&locked)),
        vec![(1, 2, 2), (6, 9, 9), (12, 16, 16)]
    );

    let custom = Connection {
        max_fps: MaxFps::Fixed(165),
        max_fps_origin: Origin::File,
        ..plain()
    };
    let custom_rows = connection_rows(&custom);
    assert!(
        custom_rows.contains(&"# Current setting: 165 fps".to_owned()),
        "{custom_rows:?}"
    );
    assert_eq!(
        radio_groups(&submenu_rows(&custom)),
        vec![(1, 2, 1), (5, 8, 5)]
    );
}

#[test]
fn a_changed_max_fps_offers_reconnect_in_both_modes() {
    let live_mirror = plain().running(60.0);
    let changed_mirror = Connection {
        max_fps: MaxFps::Fixed(120),
        max_fps_origin: Origin::Machine,
        ..plain()
    };
    assert_eq!(
        rows_for(&Status::Streaming, &changed_mirror, Some(&live_mirror))
            .last()
            .map(String::as_str),
        Some("=> Reconnect now to apply")
    );

    let live_own = own_screen().running(60.0);
    let changed_own = Connection {
        max_fps: MaxFps::Monitor,
        max_fps_origin: Origin::Machine,
        ..own_screen()
    };
    assert_eq!(
        rows_for_hz(&Status::Streaming, &changed_own, Some(&live_own), 60.0)
            .last()
            .map(String::as_str),
        Some("# Applies the next time this tab connects")
    );
    assert_eq!(
        rows_for_hz(&Status::Streaming, &changed_own, Some(&live_own), 144.0)
            .last()
            .map(String::as_str),
        Some("=> Reconnect now to apply")
    );
}
