//! What each key did, as Windows and the remote machine saw it.
//!
//! The hook swallows keys while a grab is on. A swallowed Down never reaches
//! Windows, so Windows must also never get that key's Up, or it counts a key
//! that was never pressed as released; and a key Windows *did* see go down
//! (the hook was not looking, or let it through) must get its Up, or Windows
//! counts it as held for good: a Win or Ctrl that stays "down" turns the next
//! plain key into a shortcut.
//!
//! The ledger keeps two facts per key: whether Windows saw its Down, and
//! whether the remote machine did. It outlives a hook reinstall, so a key that
//! went down in the gap still gets its Up. It also keeps the last key message
//! the window took for each key, so a hook call Windows gave up on does not
//! send that key again when it finishes. Pure.
//!
//! The ledger holds key codes in memory only. [`describe_down`] is the one
//! way it is written to the log, and it writes a count and the names of the
//! four modifier groups, never which other keys are down.

use crate::chord_watch::SEEDABLE;
use crate::keymap::Evdev;
use crate::keymap::Press;

/// Virtual-key codes are one byte.
const KEYS: usize = 256;

/// How long after a key message a later event of the key makes it out of
/// date (see [`Physical::saw_later`]), in milliseconds. Bounded, so an event
/// from long ago does not look later once the clock wraps.
const LATER_MS: i32 = 60_000;

#[derive(Debug, Clone, Copy, Default)]
struct Slot {
    /// Windows saw this key's Down and has not seen its Up.
    windows: bool,
    /// The remote machine saw this key's Down and has not seen its Up.
    remote: bool,
}

/// Where the next event of a key goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// An ordinary key of the grab: swallow it and send it to the remote.
    Remote,
    /// Windows saw this key go down, so the event goes to Windows. `remote`
    /// says the remote saw the Down too, so it gets the event as well.
    Windows { remote: bool },
}

#[derive(Debug)]
pub struct KeyLedger {
    slots: [Slot; KEYS],
    /// The last key message the window took for each key, by [`KeyId`]:
    /// its key time and press. In memory only, never logged.
    taken: [Option<(u32, Press)>; 2 * KEYS],
}

impl KeyLedger {
    /// An empty ledger, usable in a `static`.
    pub const fn new() -> Self {
        Self {
            slots: [Slot {
                windows: false,
                remote: false,
            }; KEYS],
            taken: [None; 2 * KEYS],
        }
    }

    /// A grab starts: the keys Windows holds down now are the Windows-side
    /// keys, and the remote has seen nothing. Replaces everything.
    pub fn seed(&mut self, held: impl IntoIterator<Item = u16>) {
        self.clear();
        for vk in held {
            if let Some(slot) = self.slots.get_mut(usize::from(vk)) {
                slot.windows = true;
            }
        }
    }

    /// The hook was installed again in the middle of a grab: the keys Windows
    /// holds down now join the Windows-side keys, and what the remote saw
    /// stays as it was.
    pub fn reinstall(&mut self, held: impl IntoIterator<Item = u16>) {
        for vk in held {
            if let Some(slot) = self.slots.get_mut(usize::from(vk)) {
                slot.windows = true;
            }
        }
    }

    /// Windows saw this event (the hook passed it, or a window message
    /// brought it, or the hook replayed it). A Down makes the key a
    /// Windows-side key; its Up ends that.
    pub fn windows_saw(&mut self, vk: u16, press: Press) {
        if let Some(slot) = self.slots.get_mut(usize::from(vk)) {
            slot.windows = press == Press::Down;
        }
    }

    /// The hook handed this key's Down to the remote and has not handed it
    /// the Up.
    pub fn remote_holds(&self, vk: u16) -> bool {
        self.slots
            .get(usize::from(vk))
            .is_some_and(|slot| slot.remote)
    }

    /// The hook handed this event to the remote's session. A Down is held on
    /// the remote until its Up.
    pub fn remote_saw(&mut self, vk: u16, press: Press) {
        if let Some(slot) = self.slots.get_mut(usize::from(vk)) {
            slot.remote = press == Press::Down;
        }
    }

    /// A key message reached the window while the hook was thought silent, and
    /// the window sent it to the remote (`sent`). Windows saw it either way.
    /// A [`KeyId`], not the message's own virtual key: the message names the
    /// generic Shift, Ctrl or Alt, the hook the left or right one, and both
    /// must land on the same slot or the Up the hook sees later finds no Down.
    /// `time_ms` is the message's key time.
    pub fn legacy(&mut self, key: KeyId, press: Press, sent: bool, time_ms: u32) {
        if let Some(taken) = self.taken.get_mut(key.index()) {
            *taken = Some((time_ms, press));
        }
        let vk = key.vk();
        self.windows_saw(vk, press);
        if sent || press == Press::Up {
            self.remote_saw(vk, press);
        }
    }

    /// Whether the window already took this hook event: Windows gave up on a
    /// slow hook callback and sent the event to the window as a key message
    /// (see [`Self::legacy`]), and the callback has only now got to it.
    /// That is the event the window took (same time, same press) or an older
    /// one of the key: the hook gets a key's events in order.
    pub fn window_took(&self, key: KeyId, press: Press, time_ms: u32) -> bool {
        let Some((taken, taken_press)) = self.taken.get(key.index()).copied().flatten() else {
            return false;
        };
        let after = taken.wrapping_sub(time_ms) as i32;
        (after == 0 && taken_press == press) || (1..LATER_MS).contains(&after)
    }

    /// Where this event goes. An Up of a Windows-side key ends its time on
    /// both sides.
    pub fn route(&mut self, vk: u16, press: Press) -> Route {
        let Some(slot) = self.slots.get_mut(usize::from(vk)) else {
            return Route::Remote;
        };
        if !slot.windows {
            return Route::Remote;
        }
        let remote = slot.remote;
        if press == Press::Up {
            slot.windows = false;
            slot.remote = false;
        }
        Route::Windows { remote }
    }

    /// The keys the remote still holds; forgets them. For a grab that ended:
    /// the caller tells the session to let go of them.
    pub fn take_remote_held(&mut self) -> Vec<u16> {
        let mut held = Vec::new();
        for (vk, slot) in self.slots.iter_mut().enumerate() {
            if slot.remote {
                slot.remote = false;
                held.push(vk as u16);
            }
        }
        held
    }

    /// The grab ended: Windows owns the keyboard, and what it saw before is
    /// no longer a reason to route anything. The remote's keys stay, for
    /// [`Self::take_remote_held`].
    pub fn forget_windows(&mut self) {
        for slot in &mut self.slots {
            slot.windows = false;
        }
    }

    pub fn clear(&mut self) {
        self.slots = [Slot::default(); KEYS];
    }

    /// How many keys Windows saw go down and has not seen come up.
    pub fn windows_len(&self) -> usize {
        self.slots.iter().filter(|s| s.windows).count()
    }

    /// The keys Windows saw go down and has not seen come up, for the log
    /// (through [`describe_down`], which names no key but the modifiers).
    pub fn windows_held(&self) -> Vec<u16> {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.windows)
            .map(|(vk, _)| vk as u16)
            .collect()
    }
}

/// One key of the keyboard, named the same way by the hook and by a key
/// message: the left and right Shift, Ctrl and Alt apart (a key message
/// names the generic one), and the extended keys apart from the keypad keys
/// that share their virtual key (Enter, the arrows, Insert, Delete, ...).
/// A modifier's side is its virtual key alone: Windows sets the extended
/// flag on the Shift it fakes around keypad keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyId {
    vk: u16,
    extended: bool,
}

impl KeyId {
    /// From the hook: its virtual key already tells left from right.
    pub fn of_hook(vk: u16, extended: bool) -> Self {
        let extended = extended && !(0xa0..=0xa5).contains(&vk);
        Self { vk, extended }
    }

    /// From a key message's virtual key and `lparam` (scan code in bits
    /// 16-23, extended flag in bit 24).
    pub fn of_message(vk: u16, lparam: isize) -> Self {
        let scan = (lparam >> 16) & 0xff;
        let extended = (lparam >> 24) & 1 == 1;
        let vk = match vk {
            0x10 if scan == 0x36 => 0xa1,
            0x10 => 0xa0,
            0x11 if extended => 0xa3,
            0x11 => 0xa2,
            0x12 if extended => 0xa5,
            0x12 => 0xa4,
            other => other,
        };
        Self::of_hook(vk, extended)
    }

    /// The virtual key, left and right apart: what the hook would have
    /// named this key. [`Physical`] and [`KeyLedger`] count keys by it, so a
    /// key message's generic Shift, Ctrl or Alt must go through
    /// [`KeyId::of_message`] first, or its Up never meets the hook's Down.
    pub fn vk(self) -> u16 {
        self.vk
    }

    fn index(self) -> usize {
        usize::from(self.vk) + if self.extended { KEYS } else { 0 }
    }
}

/// What the hook last saw of a key's real state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Seen {
    /// The hook never saw this key move.
    #[default]
    Unknown,
    Up,
    Down,
}

/// The keys as the user holds them, as far as the keyboard hook (and the
/// window's own key messages) have seen: every event but this client's own
/// injected ones, in every mode and whether or not the hook swallowed it.
/// Windows' own state (`GetAsyncKeyState`) cannot say whether a modifier is
/// held or stuck; this can, for what the hook saw. Pure, memory only.
#[derive(Debug, Clone)]
pub struct Physical {
    keys: [Seen; KEYS],
    /// The time of each key's last event, by [`KeyId`]. In memory only,
    /// never logged.
    times: [Option<u32>; 2 * KEYS],
}

impl Physical {
    pub const fn new() -> Self {
        Self {
            keys: [Seen::Unknown; KEYS],
            times: [None; 2 * KEYS],
        }
    }

    pub fn saw(&mut self, vk: u16, press: Press) {
        if let Some(key) = self.keys.get_mut(usize::from(vk)) {
            *key = if press == Press::Down {
                Seen::Down
            } else {
                Seen::Up
            };
        }
    }

    /// The hook handled an event of this key at `time_ms`, its key time:
    /// the clock of a key message's `GetMessageTime`.
    pub fn moved(&mut self, key: KeyId, time_ms: u32) {
        if let Some(time) = self.times.get_mut(key.index()) {
            *time = Some(time_ms);
        }
    }

    /// Whether the hook handled an event of this key after `time_ms`: a key
    /// message from then that the window handles only now is out of date.
    pub fn saw_later(&self, key: KeyId, time_ms: u32) -> bool {
        let last = self.times.get(key.index()).copied().flatten();
        last.is_some_and(|last| (1..LATER_MS).contains(&(last.wrapping_sub(time_ms) as i32)))
    }

    /// Forgets every key, for a hook installed after a time with no hook at
    /// all: what the hook saw before then is out of date (the user may have
    /// let go of keys it never saw come up). Each key is as if never seen,
    /// which is what a key the hook has not met since it came back is.
    pub fn forget(&mut self) {
        self.keys = [Seen::Unknown; KEYS];
    }

    /// The keys the hook saw go down and not come up, for the log.
    pub fn down_keys(&self) -> Vec<u16> {
        (0..KEYS as u16)
            .filter(|&vk| self.seen(vk) == Seen::Down)
            .collect()
    }

    /// The modifiers the hook saw go down and not come up, as the remote
    /// names them: what the session must not release after a reinstall.
    pub fn held_modifiers(&self) -> Vec<Evdev> {
        SEEDABLE
            .into_iter()
            .filter(|&(vk, _)| self.seen(vk) == Seen::Down)
            .map(|(_, key)| key)
            .collect()
    }

    pub fn seen(&self, vk: u16) -> Seen {
        self.keys.get(usize::from(vk)).copied().unwrap_or_default()
    }

    /// Which of the keys Windows says are down may be released as stuck at
    /// the end of a grab: all but those the hook saw the user press and not
    /// let go of. A key whose Down the hook never saw is let go of.
    pub fn stuck_at_grab_end(&self, windows_down: bool, vk: u16) -> bool {
        windows_down && self.seen(vk) != Seen::Down
    }

    /// Which may be released when the hook is installed again in the middle
    /// of a grab: only those the hook saw come up while Windows still counts
    /// them as down. A key the hook never saw move may be one the user holds
    /// since before the grab.
    pub fn stuck_at_reinstall(&self, windows_down: bool, vk: u16) -> bool {
        windows_down && self.seen(vk) == Seen::Up
    }
}

impl Default for Physical {
    fn default() -> Self {
        Self::new()
    }
}

impl Default for KeyLedger {
    fn default() -> Self {
        Self::new()
    }
}

/// The four modifier groups, in the order the log names them.
const GROUPS: [&str; 4] = ["Win", "Ctrl", "Alt", "Shift"];

/// Which of [`GROUPS`] a virtual key belongs to, generic or left/right.
fn group_of(vk: u16) -> Option<usize> {
    match vk {
        0x5b | 0x5c => Some(0),
        0x11 | 0xa2 | 0xa3 => Some(1),
        0x12 | 0xa4 | 0xa5 => Some(2),
        0x10 | 0xa0 | 0xa1 => Some(3),
        _ => None,
    }
}

/// What the client may write to its log about one key: its modifier group,
/// or "another key" for every other key, and whether it went down or up.
/// No other key is ever named.
pub fn describe_key(vk: u16, press: Press) -> String {
    let name = group_of(vk)
        .and_then(|group| GROUPS.get(group).copied())
        .unwrap_or("another key");
    let press = if press == Press::Down { "Down" } else { "Up" };
    format!("{name} {press}")
}

/// What the client may write to its log about the keys that are down: how
/// many, and which of the four modifier groups (Win, Ctrl, Alt, Shift) are
/// among them. Never any other key, and never an order: the groups come in
/// a fixed order whatever order the keys went down in.
///
/// The generic Shift, Ctrl and Alt codes (Windows reports them beside the left
/// and right ones) add their group but are not counted as keys of their own.
pub fn describe_down(held: impl IntoIterator<Item = u16>) -> String {
    let mut count = 0usize;
    let mut groups = [false; 4];
    for vk in held {
        if let Some(group) = group_of(vk) {
            groups[group] = true;
        }
        if !matches!(vk, 0x10..=0x12) {
            count += 1;
        }
    }
    let names: Vec<&str> = GROUPS
        .into_iter()
        .zip(groups)
        .filter_map(|(name, held)| held.then_some(name))
        .collect();
    let noun = if count == 1 { "key" } else { "keys" };
    if names.is_empty() {
        format!("{count} {noun} down")
    } else {
        format!("{count} {noun} down ({})", names.join(", "))
    }
}

#[cfg(test)]
mod tests;
