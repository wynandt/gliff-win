//! What the tab menu and the chevron list hold, as plain data. The window
//! builds a native popup menu from it and turns the chosen entry back into a
//! call on [`Tabs`].

use super::DotState;
use crate::cli::Screen;
use crate::history::HostTarget;
use crate::machine_choices::Connection;
use crate::machine_choices::Running;
use crate::machine_choices::Scale;
use crate::settings::MaxFps;
use crate::tabs::Status;
use crate::tabs::TabId;
use crate::tabs::Tabs;

/// A command of a tab's menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Start a tab that has no session.
    Connect,
    /// Start a new session now: the tab has one, or is waiting to retry, or
    /// gave up.
    Reconnect,
    /// End the session and keep the tab.
    Disconnect,
    /// Put the tab's address on the clipboard. The window does this; the
    /// model of the tabs has nothing to change.
    CopyAddress,
    /// Remove the tab, ending its session first.
    Forget,
    /// Choose how the machine is shown. The window saves the choice; the
    /// model of the tabs has nothing to change.
    ShowAs(Screen),
    /// Choose the Own screen display scale. Saved at once. On a live Own
    /// screen session it is sent as a Resize on that session; a hidden tab
    /// uses it the next time it is shown. A tab with no session uses it at
    /// the next connect.
    Scale(Scale),
    /// Choose the maximum frame rate ceiling (`--max-fps`). Saved at once;
    /// applies at the next connect.
    MaxFps(MaxFps),
    /// Choose whether the machine's clipboard is shared. The value is the
    /// new choice.
    ShareClipboard(bool),
    /// Choose whether the machine's session asks for full-resolution colour
    /// (Dual420). The value is the new choice.
    SharpColour(bool),
    /// Choose whether the machine's session tries the GPU decoder first.
    /// The value is the new choice.
    GpuDecode(bool),
    /// Choose whether a real Win+L goes to every machine (the Windows lock
    /// shortcuts are off while the window has the keyboard). Applies at
    /// once and is saved as `super_l` in `[settings]`. The value is the new
    /// choice.
    SendWinL(bool),
}

/// How a row of a choice is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// One of several: a dot when it is the choice.
    Radio,
    /// On or off: a check when on.
    Check,
}

/// One row of a menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Item {
        command: Command,
        label: &'static str,
    },
    /// A row that opens a menu of its own.
    Submenu {
        label: &'static str,
        rows: Vec<Entry>,
    },
    /// A row of a choice. A row that is not `enabled` is greyed, and does
    /// nothing.
    Choice {
        command: Command,
        label: &'static str,
        mark: Mark,
        selected: bool,
        enabled: bool,
    },
    /// Text that is greyed and does nothing: a heading or a reason.
    Note(String),
    Separator,
}

fn item(command: Command, label: &'static str) -> Entry {
    Entry::Item { command, label }
}

/// Whether the tab has a session or wants one.
fn running(status: &Status) -> bool {
    matches!(
        status,
        Status::Connecting | Status::Streaming | Status::Reconnecting { .. }
    )
}

/// The menu of a tab with this status.
///
/// `live` is what the tab's session started with. When the tab has a session
/// and the saved choices would run differently now, the settings submenu ends
/// with a row that reconnects at once, in place of the line that says the
/// choice applies at the next connect.
///
/// `win_l_unusable` says why this window cannot hand Win+L to any machine
/// now; the Win+L row keeps its tick (so it can be turned off) and says so.
pub fn tab_menu(
    status: &Status,
    connection: &Connection,
    live: Option<&Running>,
    win_l_unusable: Option<&str>,
    monitor_refresh_hz: f64,
) -> Vec<Entry> {
    let pending = live.is_some_and(|live| {
        matches!(status, Status::Connecting | Status::Streaming)
            && connection.pending(live, monitor_refresh_hz)
    });
    let mut entries = match status {
        Status::Stopped => vec![item(Command::Connect, "Connect")],
        Status::GaveUp(_) => vec![item(Command::Reconnect, "Reconnect")],
        _ => vec![
            item(Command::Reconnect, "Reconnect"),
            item(Command::Disconnect, "Disconnect"),
        ],
    };
    entries.push(Entry::Separator);
    entries.push(item(Command::CopyAddress, "Copy address"));
    entries.push(Entry::Submenu {
        label: "Connection settings",
        rows: connection_rows(connection, pending, win_l_unusable),
    });
    entries.push(Entry::Separator);
    entries.push(item(
        Command::Forget,
        if running(status) {
            "Disconnect and forget"
        } else {
            "Forget"
        },
    ));
    entries
}

/// The rows of a tab's Connection settings submenu: how the machine is
/// shown, its Own screen scale, its maximum frame rate, whether its clipboard
/// is shared, whether it asks for sharp colour and the GPU decoder, and
/// whether Win+L goes to it. A choice a flag has made for every machine is
/// greyed, with the reason under it; Scale is greyed out in Mirror mode; a
/// Win+L route this window cannot use (`win_l_unusable`) is said under its
/// row. The last row is the Reconnect command when a change `pending` waits
/// for the next connect, and a line that says when it applies otherwise.
fn connection_rows(
    connection: &Connection,
    pending: bool,
    win_l_unusable: Option<&str>,
) -> Vec<Entry> {
    let mut rows = vec![Entry::Note("Show as".to_owned())];
    for (screen, label) in [
        (Screen::Mirror, "Mirror the remote screen"),
        (Screen::Own, "Own screen"),
    ] {
        rows.push(Entry::Choice {
            command: Command::ShowAs(screen),
            label,
            mark: Mark::Radio,
            selected: connection.screen == screen,
            enabled: connection.screen_lock.is_none(),
        });
    }
    if let Some(reason) = &connection.screen_lock {
        rows.push(Entry::Note(reason.clone()));
    }
    rows.push(Entry::Separator);
    rows.push(Entry::Note("Scale".to_owned()));
    for scale in Scale::ALL {
        rows.push(Entry::Choice {
            command: Command::Scale(scale),
            label: scale.label(),
            mark: Mark::Radio,
            selected: connection.scale == scale,
            enabled: connection.screen == Screen::Own,
        });
    }
    rows.push(Entry::Separator);
    rows.push(Entry::Note("Max frame rate".to_owned()));
    for (max_fps, label) in MaxFps::MENU_CHOICES {
        rows.push(Entry::Choice {
            command: Command::MaxFps(max_fps),
            label,
            mark: Mark::Radio,
            selected: connection.max_fps == max_fps,
            enabled: connection.max_fps_lock.is_none(),
        });
    }
    if let MaxFps::Fixed(hz) = connection.max_fps
        && !MaxFps::MENU_CHOICES
            .iter()
            .any(|(choice, _)| *choice == connection.max_fps)
    {
        rows.push(Entry::Note(format!("Current setting: {hz} fps")));
    }
    if let Some(reason) = &connection.max_fps_lock {
        rows.push(Entry::Note(reason.clone()));
    }
    rows.push(Entry::Separator);
    rows.push(Entry::Choice {
        command: Command::ShareClipboard(!connection.share_clipboard),
        label: "Share clipboard",
        mark: Mark::Check,
        selected: connection.share_clipboard,
        enabled: connection.share_lock.is_none(),
    });
    if let Some(reason) = &connection.share_lock {
        rows.push(Entry::Note(reason.clone()));
    }
    rows.push(Entry::Choice {
        command: Command::SharpColour(!connection.sharp_colour),
        label: "Sharp colour",
        mark: Mark::Check,
        selected: connection.sharp_colour,
        enabled: true,
    });
    rows.push(Entry::Choice {
        command: Command::GpuDecode(!connection.gpu_decode),
        label: "GPU decode",
        mark: Mark::Check,
        selected: connection.gpu_decode,
        enabled: true,
    });
    rows.push(Entry::Separator);
    rows.push(Entry::Choice {
        command: Command::SendWinL(!connection.send_win_l),
        label: "Send Win+L",
        mark: Mark::Check,
        selected: connection.send_win_l,
        enabled: connection.send_win_l_lock.is_none(),
    });
    rows.push(Entry::Note(
        connection
            .send_win_l_lock
            .clone()
            .or_else(|| win_l_unusable.map(str::to_owned))
            .unwrap_or_else(|| {
                "Applies at once to every machine. Windows lock shortcuts are off while this window has the keyboard"
                    .to_owned()
            }),
    ));
    rows.push(Entry::Separator);
    rows.push(if pending {
        item(Command::Reconnect, "Reconnect now to apply")
    } else {
        Entry::Note("Applies the next time this tab connects".to_owned())
    });
    rows
}

/// What the button in a tab's slot does: it stops a tab that has a session
/// or wants one, and forgets one that has not. The middle button of the mouse
/// does the same on the whole tab.
pub fn dot_command(status: &Status) -> Command {
    if running(status) {
        Command::Disconnect
    } else {
        Command::Forget
    }
}

/// Runs a command on the tabs; the effects are for the caller to carry out.
/// `CopyAddress`, `ShowAs`, `Scale`, `MaxFps`, `ShareClipboard`,
/// `SharpColour`, `GpuDecode` and `SendWinL` have none: the caller saves the
/// choice, and for Scale sends it on a live Own screen session.
pub fn run(command: Command, id: TabId, tabs: &mut Tabs) -> Vec<crate::tabs::Effect> {
    match command {
        Command::Connect | Command::Reconnect => tabs.reconnect(id),
        Command::Disconnect => tabs.stop(id),
        Command::Forget => tabs.forget(id),
        Command::CopyAddress
        | Command::ShowAs(_)
        | Command::Scale(_)
        | Command::MaxFps(_)
        | Command::ShareClipboard(_)
        | Command::SharpColour(_)
        | Command::GpuDecode(_)
        | Command::SendWinL(_) => Vec::new(),
    }
}

/// Each contiguous run of [`Mark::Radio`] entries in `entries` that has a
/// selected row, as `(first, last, picked)` zero-based menu positions for
/// Win32 `CheckMenuRadioItem`.
pub fn radio_groups(entries: &[Entry]) -> Vec<(u32, u32, u32)> {
    let mut groups = Vec::new();
    let mut group: Option<(u32, u32, Option<u32>)> = None;
    for (place, entry) in (0u32..).zip(entries) {
        match entry {
            Entry::Choice {
                mark: Mark::Radio,
                selected,
                ..
            } => match &mut group {
                Some((_, last, picked)) => {
                    *last = place;
                    if *selected {
                        *picked = Some(place);
                    }
                }
                None => {
                    group = Some((place, place, selected.then_some(place)));
                }
            },
            _ => {
                if let Some((first, last, Some(picked))) = group.take() {
                    groups.push((first, last, picked));
                }
            }
        }
    }
    if let Some((first, last, Some(picked))) = group {
        groups.push((first, last, picked));
    }
    groups
}

/// A row of the chevron's list: every tab, so one scrolled out of view can
/// be reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListRow {
    pub id: TabId,
    /// The dot as a character, then the name, then (for tabs 1 to 9) a tab
    /// and the chord.
    pub label: String,
    /// The shown tab carries a check.
    pub checked: bool,
}

/// The character that stands for a dot in a menu, which cannot draw one.
pub fn dot_char(dot: DotState) -> char {
    match dot {
        DotState::Stopped => '\u{25CB}',
        DotState::Connecting => '\u{25CC}',
        DotState::Live => '\u{25CF}',
        DotState::Reconnecting => '\u{25D0}',
        DotState::Failed => '\u{2715}',
    }
}

/// The chevron's list for tabs in the strip's order.
pub fn chevron_list(tabs: &[(TabId, String, DotState)], shown: Option<TabId>) -> Vec<ListRow> {
    tabs.iter()
        .enumerate()
        .map(|(i, (id, name, dot))| {
            let mut label = format!("{} {}", dot_char(*dot), name);
            if i < 9 {
                label.push_str(&format!("\tCtrl+Alt+{}", i + 1));
            }
            ListRow {
                id: *id,
                label,
                checked: shown == Some(*id),
            }
        })
        .collect()
}

/// What a pick in the recent-hosts menu does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecentChoice {
    /// Put this host in the field.
    Pick(HostTarget),
    /// Drop this host from the history.
    Forget(HostTarget),
    /// Drop the whole history.
    Clear,
}

/// A row of the recent-hosts menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecentRow {
    /// A row; with no choice it is greyed.
    Item {
        label: String,
        choice: Option<RecentChoice>,
    },
    Separator,
    /// A row that opens a menu of its own.
    Submenu {
        label: String,
        rows: Vec<RecentRow>,
    },
}

/// The menu of the list button: the hosts, most recent first, then a Forget
/// submenu with one row per host and Clear history. `remember` is the
/// privacy switch: with it off nothing is kept, and the menu says so.
pub fn recent_menu(hosts: &[HostTarget], remember: bool) -> Vec<RecentRow> {
    let note = |text: &str| {
        vec![RecentRow::Item {
            label: text.to_owned(),
            choice: None,
        }]
    };
    if !remember {
        return note("Recent hosts are off");
    }
    if hosts.is_empty() {
        return note("No recent hosts");
    }
    let row = |host: &HostTarget, choice: RecentChoice| RecentRow::Item {
        label: host.to_string(),
        choice: Some(choice),
    };
    let mut rows: Vec<RecentRow> = hosts
        .iter()
        .map(|host| row(host, RecentChoice::Pick(host.clone())))
        .collect();
    rows.push(RecentRow::Separator);
    rows.push(RecentRow::Submenu {
        label: "Forget".to_owned(),
        rows: hosts
            .iter()
            .map(|host| row(host, RecentChoice::Forget(host.clone())))
            .collect(),
    });
    rows.push(RecentRow::Item {
        label: "Clear history".to_owned(),
        choice: Some(RecentChoice::Clear),
    });
    rows
}

#[cfg(test)]
mod tests;
