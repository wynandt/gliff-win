//! The session's one key owner: a raw Windows key goes in, evdev events come
//! out. Pure. The steps are the AltGr filter, the policy for keys that stay
//! on Windows (injected keys and media keys), the table, the release chord,
//! and the held-key state.

use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use crate::altgr::AltGrFilter;
use crate::altgr::InlineFiltered;
use crate::altgr::Origin;
use crate::altgr::RawKey;
use crate::keymap::Chord;
use crate::keymap::Evdev;
use crate::keymap::KeyEvent;
use crate::keymap::KeyState;
use crate::keymap::Prefix;
use crate::keymap::Press;
use crate::keymap::RepeatMode;
use crate::keymap::evdev;

/// What to do with keys that another program injected (decision 11).
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum InjectedKeys {
    /// Forward them like typed keys (password-manager auto-type).
    Forward,
    /// Leave them to Windows.
    Local,
}

/// What to do with volume and media keys (decision 7 default: stay local).
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum MediaKeys {
    /// They change the Windows volume and are not forwarded.
    Local,
    /// They go to the remote machine.
    Forward,
}

/// How Super+L reaches the remote machine (`--super-l`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum SuperL {
    /// Opt in: turn Windows locking off while the window has the keyboard,
    /// so the real Win+L is forwarded. Windows locking, including the
    /// Ctrl+Alt+Del Lock entry and the Start menu, is off meanwhile.
    Registry,
    /// The stand-in chord only (`--super-l-chord`, Ctrl+Alt+L by default); the
    /// registry is not touched. The default.
    Chord,
    /// Nothing: Windows locks as usual.
    Off,
}

/// Which keys the grab forwards, shared by the hook (to decide what to
/// swallow) and the pipeline (to decide what to send).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyPolicy {
    pub injected: InjectedKeys,
    pub media: MediaKeys,
}

impl Default for KeyPolicy {
    fn default() -> Self {
        Self {
            injected: InjectedKeys::Forward,
            media: MediaKeys::Local,
        }
    }
}

/// `VK_VOLUME_MUTE` to `VK_MEDIA_PLAY_PAUSE`.
const MEDIA_VKS: std::ops::RangeInclusive<u16> = 0xad..=0xb3;

impl KeyPolicy {
    /// False when `key` stays on Windows: the hook passes it on and the
    /// pipeline ignores it.
    pub fn forwards(&self, key: &RawKey) -> bool {
        if key.injected && self.injected == InjectedKeys::Local {
            return false;
        }
        if MEDIA_VKS.contains(&key.vk) && self.media == MediaKeys::Local {
            return false;
        }
        true
    }
}

/// Shown session negotiated `lock-state`: Caps Lock and Num Lock stay on
/// Windows. The hook reads this; each session's pipeline has its own flag.
static PASS_LOCK_TOGGLES: AtomicBool = AtomicBool::new(false);

/// `on` while the shown session's server listed `lock-state`.
pub fn set_pass_lock_toggles(on: bool) {
    PASS_LOCK_TOGGLES.store(on, Ordering::Relaxed);
}

/// Whether the shown session lets Caps Lock and Num Lock toggle Windows.
pub fn pass_lock_toggles() -> bool {
    PASS_LOCK_TOGGLES.load(Ordering::Relaxed)
}

/// Caps Lock or Num Lock. Pause shares Num Lock's scan code and is not one.
pub fn is_lock_toggle(key: &RawKey) -> bool {
    matches!(
        evdev(key.vk, key.scan, key.prefix),
        Some(Evdev::CAPS_LOCK | Evdev::NUM_LOCK)
    )
}

/// The key stays on Windows: the shown session syncs locks, and the remote
/// does not already hold this key from a press that started earlier.
pub fn lock_toggle_stays_local(pass: bool, key: &RawKey, remote_holds: bool) -> bool {
    pass && !remote_holds && is_lock_toggle(key)
}

/// A window key message (`lparam` as Windows packs the scan code and the
/// extended bit) for Caps Lock or Num Lock.
pub fn message_is_lock_toggle(vk: u16, lparam: isize) -> bool {
    is_lock_toggle(&RawKey {
        vk,
        scan: ((lparam >> 16) & 0xff) as u16,
        prefix: if (lparam >> 24) & 1 == 1 {
            Prefix::E0
        } else {
            Prefix::None
        },
        press: Press::Down,
        time_ms: 0,
        origin: Origin::LegacyMessage,
        injected: false,
    })
}

/// What the command line decides about keys, handed to the session.
#[derive(Clone, Debug)]
pub struct InputOptions {
    /// The XKB keymap text for `Hello` (empty: the server keeps its own).
    pub keymap: String,
    pub release_chord: Chord,
    /// The Super+L stand-in chord, when it is on.
    pub stand_in: Option<Chord>,
    pub policy: KeyPolicy,
}

impl Default for InputOptions {
    fn default() -> Self {
        Self {
            keymap: String::new(),
            release_chord: Chord::ctrl_alt_home(),
            stand_in: None,
            policy: KeyPolicy::default(),
        }
    }
}

impl InputOptions {
    pub fn pipeline(&self) -> KeyPipeline {
        let pipeline = KeyPipeline::new(self.release_chord.clone(), self.policy);
        match &self.stand_in {
            Some(chord) => pipeline.with_stand_in(chord.clone()),
            None => pipeline,
        }
    }
}

/// What the session does with a pushed key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyOutcome {
    /// Send these events.
    Send(Vec<KeyEvent>),
    /// The release chord completed: send these Ups (every held key) and give
    /// the keyboard back to Windows.
    ReleaseGrab(Vec<KeyEvent>),
    /// Nothing to send.
    Nothing,
}

/// See the module documentation.
#[derive(Debug)]
pub struct KeyPipeline {
    altgr: AltGrFilter,
    keys: KeyState,
    chord: Chord,
    policy: KeyPolicy,
    stand_in: Option<Chord>,
    /// The server listed `lock-state`. Caps Lock and Num Lock are not sent.
    lock_sync: bool,
    /// Whether the server listed `client-repeat` and wants Windows auto-repeat
    /// Down events for already-held non-modifier, non-lock keys.
    repeat_mode: RepeatMode,
    /// Keys held before `HelloAck` whose initial Down was never sent to the
    /// remote. Their repeats and final Up are swallowed so a key held across
    /// the handshake neither starts repeating mid-hold nor sends a stray Up.
    pre_ack_held: BTreeSet<Evdev>,
    /// The key whose Down completed the stand-in chord and has not had its
    /// Up yet, so its auto-repeats do not send Super+L again.
    stand_in_trigger: Option<Evdev>,
}

impl KeyPipeline {
    pub fn new(chord: Chord, policy: KeyPolicy) -> Self {
        Self {
            altgr: AltGrFilter::default(),
            keys: KeyState::default(),
            chord,
            policy,
            stand_in: None,
            lock_sync: false,
            repeat_mode: RepeatMode::Remote,
            pre_ack_held: BTreeSet::new(),
            stand_in_trigger: None,
        }
    }

    /// The server listed `lock-state`. Later Caps Lock and Num Lock events
    /// are dropped, and any already held are forgotten so a later release
    /// does not send their key-up.
    pub fn set_lock_sync(&mut self, on: bool) {
        if on {
            self.keys.forget(Evdev::CAPS_LOCK);
            self.keys.forget(Evdev::NUM_LOCK);
            self.pre_ack_held.remove(&Evdev::CAPS_LOCK);
            self.pre_ack_held.remove(&Evdev::NUM_LOCK);
        }
        self.lock_sync = on;
    }

    pub fn lock_sync(&self) -> bool {
        self.lock_sync
    }

    /// Sets how repeated Down events for already-held keys are handled.
    pub fn set_repeat_mode(&mut self, mode: RepeatMode) {
        self.repeat_mode = mode;
    }

    /// How repeated Down events for already-held keys are handled.
    #[cfg(test)]
    pub fn repeat_mode(&self) -> RepeatMode {
        self.repeat_mode
    }

    /// Moves every key currently held into the pre-`HelloAck` suppressed set,
    /// because its initial Down was never sent to the remote. Further repeats
    /// and the eventual Up are dropped until the key is released and pressed
    /// again after the handshake.
    pub fn suppress_pre_ack_keys(&mut self) {
        self.altgr.reset();
        self.stand_in_trigger = None;
        for event in self.keys.release_all() {
            self.pre_ack_held.insert(event.key);
        }
    }

    /// Turns on the Super+L stand-in chord (see [`Self::stand_in`]).
    pub fn with_stand_in(mut self, chord: Chord) -> Self {
        self.stand_in = Some(chord);
        self
    }

    pub fn push(&mut self, key: RawKey) -> KeyOutcome {
        let (events, released) = self.push_mapped(key, |event| event);
        if released {
            KeyOutcome::ReleaseGrab(events)
        } else if events.is_empty() {
            KeyOutcome::Nothing
        } else {
            KeyOutcome::Send(events)
        }
    }

    /// Runs `key` through the pipeline and maps each emitted [`KeyEvent`] in
    /// place, returning `(mapped, released_grab)` without an intermediate
    /// `Vec<KeyEvent>`.
    pub(crate) fn push_mapped<T>(
        &mut self,
        key: RawKey,
        map: impl FnMut(KeyEvent) -> T,
    ) -> (Vec<T>, bool) {
        if !self.policy.forwards(&key) {
            return (Vec::new(), false);
        }
        match self.altgr.push_inline(key) {
            InlineFiltered::Hold | InlineFiltered::Forward(_, 0) => (Vec::new(), false),
            InlineFiltered::Forward(keys, len) => self.run_mapped(&keys[..len], map),
        }
    }

    /// Call on a timer while [`Self::is_holding`]: forwards a Ctrl whose
    /// AltGr never came.
    pub fn tick(&mut self, now_ms: u32) -> KeyOutcome {
        match self.altgr.expire(now_ms) {
            Some(key) => self.run(&[key]),
            None => KeyOutcome::Nothing,
        }
    }

    /// Mapped counterpart of [`Self::tick`].
    pub(crate) fn tick_mapped<T>(
        &mut self,
        now_ms: u32,
        map: impl FnMut(KeyEvent) -> T,
    ) -> (Vec<T>, bool) {
        match self.altgr.expire(now_ms) {
            Some(key) => self.run_mapped(&[key], map),
            None => (Vec::new(), false),
        }
    }

    pub fn is_holding(&self) -> bool {
        self.altgr.is_holding()
    }

    /// How many keys are held down on the remote side of the pipeline.
    pub fn keys_down(&self) -> usize {
        self.keys.len()
    }

    /// Forwards a Ctrl still waiting for an AltGr, now. A pointer button or a
    /// wheel step calls this first: the remote must see the Ctrl before the
    /// click it modifies, not after the filter's deadline.
    pub fn flush_held(&mut self) -> Vec<KeyEvent> {
        match self.altgr.flush().map(|key| self.run(&[key])) {
            Some(KeyOutcome::Send(events) | KeyOutcome::ReleaseGrab(events)) => events,
            Some(KeyOutcome::Nothing) | None => Vec::new(),
        }
    }

    /// An Up for every held key (focus loss, lock, desktop switch, Bye).
    pub fn release_all(&mut self) -> Vec<KeyEvent> {
        self.altgr.reset();
        self.stand_in_trigger = None;
        self.pre_ack_held.clear();
        self.keys.release_all()
    }

    /// An Up for every modifier the user does not hold, for a remote that
    /// may have missed one while it stalled. Nothing here changes what the
    /// pipeline holds.
    pub fn unheld_modifier_ups(&self) -> Vec<KeyEvent> {
        MODIFIERS
            .into_iter()
            .filter(|&key| !self.keys.is_held(key))
            .map(|key| KeyEvent {
                key,
                press: Press::Up,
            })
            .collect()
    }

    /// An Up for every modifier the user does not hold, as the keyboard
    /// hook saw it (`user_holds`), after the hook was installed again: the
    /// remote may have missed an Up, and so may this pipeline. A modifier the
    /// pipeline still holds although the user let go of it (its Up never
    /// reached a hook or the window: Windows took it for a shortcut such as
    /// Win+L) is released here, with the remote; otherwise the remote holds
    /// it until the user presses that key again.
    pub fn release_modifiers_not_held(&mut self, user_holds: &[Evdev]) -> Vec<KeyEvent> {
        MODIFIERS
            .into_iter()
            .filter(|key| !user_holds.contains(key))
            .map(|key| {
                let up = KeyEvent {
                    key,
                    press: Press::Up,
                };
                self.pre_ack_held.remove(&key);
                let _ = self.keys.apply(up);
                up
            })
            .collect()
    }

    fn run(&mut self, raw: &[RawKey]) -> KeyOutcome {
        let (sent, released) = self.run_mapped(raw, |event| event);
        if released {
            KeyOutcome::ReleaseGrab(sent)
        } else if sent.is_empty() {
            KeyOutcome::Nothing
        } else {
            KeyOutcome::Send(sent)
        }
    }

    fn run_mapped<T>(
        &mut self,
        raw: &[RawKey],
        mut map: impl FnMut(KeyEvent) -> T,
    ) -> (Vec<T>, bool) {
        let mut sent = Vec::new();
        for &key in raw {
            let Some(code) = evdev(key.vk, key.scan, key.prefix) else {
                continue;
            };
            if self.lock_sync && matches!(code, Evdev::CAPS_LOCK | Evdev::NUM_LOCK) {
                continue;
            }
            if !self.pre_ack_held.is_empty() && self.pre_ack_held.contains(&code) {
                if key.press == Press::Up {
                    self.pre_ack_held.remove(&code);
                }
                continue;
            }
            let event = KeyEvent {
                key: code,
                press: key.press,
            };
            if self.chord.completes(&self.keys, event) {
                sent.extend(self.keys.release_all().into_iter().map(&mut map));
                return (sent, true);
            }
            if self.stand_in_swallows(event) {
                continue;
            }
            if self
                .stand_in
                .as_ref()
                .is_some_and(|c| c.completes(&self.keys, event))
            {
                self.stand_in_trigger = Some(event.key);
                sent.extend(self.super_l().into_iter().map(&mut map));
                continue;
            }
            let repeat = if self.repeat_mode == RepeatMode::Client && repeats_on_client(code) {
                RepeatMode::Client
            } else {
                RepeatMode::Remote
            };
            if let Some(ev) = self.keys.apply_with(event, repeat) {
                sent.push(map(ev));
            }
        }
        (sent, false)
    }
}

impl KeyPipeline {
    /// True for the auto-repeats and the Up of the stand-in chord's trigger,
    /// which the remote never saw go down.
    fn stand_in_swallows(&mut self, event: KeyEvent) -> bool {
        if self.stand_in_trigger != Some(event.key) {
            return false;
        }
        if event.press == Press::Up {
            self.stand_in_trigger = None;
        }
        true
    }

    /// The stand-in chord: release the modifiers the remote holds, send
    /// Super+L, and press the modifiers again, so the remote's idea of the
    /// keyboard is what it was before.
    fn super_l(&mut self) -> Vec<KeyEvent> {
        let held = self.keys.held_among(&MODIFIERS);
        let event = |key, press| KeyEvent { key, press };
        let mut out: Vec<KeyEvent> = held.iter().map(|&k| event(k, Press::Up)).collect();
        out.extend([
            event(Evdev::LEFT_META, Press::Down),
            event(Evdev::KEY_L, Press::Down),
            event(Evdev::KEY_L, Press::Up),
            event(Evdev::LEFT_META, Press::Up),
        ]);
        out.extend(held.iter().map(|&k| event(k, Press::Down)));
        out
    }
}

/// Every modifier, both sides.
const MODIFIERS: [Evdev; 8] = [
    Evdev::LEFT_CTRL,
    Evdev::RIGHT_CTRL,
    Evdev::LEFT_SHIFT,
    Evdev::RIGHT_SHIFT,
    Evdev::LEFT_ALT,
    Evdev::RIGHT_ALT,
    Evdev::LEFT_META,
    Evdev::RIGHT_META,
];

/// True when `code` should forward Windows auto-repeat Down events under
/// `client-repeat`. Modifiers and lock keys never repeat on XKB, whereas
/// Windows still sends typematic `WM_KEYDOWN` repeats for them; forwarding
/// those would bounce held modifiers or toggle locks on the remote keyboard.
fn repeats_on_client(code: Evdev) -> bool {
    !MODIFIERS.contains(&code)
        && !matches!(
            code,
            Evdev::CAPS_LOCK | Evdev::NUM_LOCK | Evdev::SCROLL_LOCK
        )
}

#[cfg(test)]
mod tests;
