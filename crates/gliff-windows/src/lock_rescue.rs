//! The one-time prompt after Win+L locked Windows while *Send Win+L* was off.
//!
//! Pure: no Win32 and no files. The window feeds session, grab and focus
//! events; this module decides whether the banner is showing. Drawing
//! is [`layout`] and [`ops`]. Persistence of a dismissal is a flag the window
//! loads and saves.

use crate::grab_state::HookMode;
use crate::palette::Palette;
use crate::strip::Measure;
use crate::strip::Rect;
use crate::strip::draw::Op;

/// How long a grab still counts as recent, in milliseconds.
pub const RECENT_MS: u32 = 2_000;

/// What the banner says.
pub const TITLE: &str = "Win+L locked Windows.";
/// The short note under the title.
pub const NOTE: &str = "Enable Send Win+L to pause Windows lock while this window has the keyboard. Ctrl+Alt+L still sends Super+L.";
/// The one-click enable button.
pub const ENABLE: &str = "Enable";
/// The dismiss button. Same outcome as keeping the stand-in chord.
pub const DISMISS: &str = "Keep Ctrl+Alt+L";

/// Facts the window knows when Windows locks the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LockFacts {
    /// *Send Win+L* is on for the shown tab.
    pub send_win_l: bool,
    /// `--super-l` locked the switch for this window.
    pub cli_locked: bool,
    /// The user already dismissed the prompt.
    pub dismissed: bool,
    /// The keyboard hook was grabbing, or had grabbed within [`RECENT_MS`].
    pub grabbed: bool,
}

/// What a click on the banner does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Enable,
    Dismiss,
}

/// Where the prompt is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    /// Windows locked while the trigger held; wait for unlock and focus.
    Armed,
    Showing,
    Settled,
}

/// The prompt's state. One window has one of these.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    phase: Phase,
    grabbed: bool,
    last_grab_ms: Option<u32>,
    unlocked: bool,
    focused: bool,
    dismissed: bool,
}

impl Default for Prompt {
    fn default() -> Self {
        Self::new(false)
    }
}

impl Prompt {
    /// `dismissed` is the value loaded from `config.toml`.
    pub fn new(dismissed: bool) -> Self {
        Self {
            phase: if dismissed {
                Phase::Settled
            } else {
                Phase::Idle
            },
            grabbed: false,
            last_grab_ms: None,
            unlocked: true,
            focused: false,
            dismissed,
        }
    }

    /// Whether the banner is on screen.
    pub fn showing(&self) -> bool {
        self.phase == Phase::Showing
    }

    /// Whether a dismissal has been recorded (loaded or chosen this run).
    pub fn dismissed(&self) -> bool {
        self.dismissed
    }

    /// The hook mode now, at `now_ms` since the window started.
    pub fn grab(&mut self, mode: HookMode, now_ms: u32) {
        let grabbed = mode == HookMode::Grab;
        if grabbed || self.grabbed {
            self.last_grab_ms = Some(now_ms);
        }
        self.grabbed = grabbed;
    }

    /// Windows locked the session.
    pub fn locked(&mut self, facts: LockFacts, now_ms: u32) {
        self.unlocked = false;
        if self.phase == Phase::Settled {
            return;
        }
        let resolved = LockFacts {
            dismissed: facts.dismissed || self.dismissed,
            grabbed: facts.grabbed || self.grabbed || recent(self.last_grab_ms, now_ms),
            ..facts
        };
        if should_arm(resolved) {
            self.phase = Phase::Armed;
        }
    }

    /// Windows unlocked the session.
    pub fn unlocked(&mut self) {
        self.unlocked = true;
        self.maybe_show();
    }

    /// The window gained (`true`) or lost the keyboard focus.
    pub fn focus(&mut self, focused: bool) {
        self.focused = focused;
        self.maybe_show();
    }

    /// *Send Win+L* was turned on: hide the banner and do not offer it again
    /// this run. Turning it off later does not revive an armed prompt.
    pub fn send_win_l_changed(&mut self, on: bool) {
        if on && matches!(self.phase, Phase::Armed | Phase::Showing) {
            self.phase = Phase::Settled;
        }
    }

    /// The user clicked **Enable**.
    pub fn enable(&mut self) {
        if self.phase == Phase::Showing {
            self.phase = Phase::Settled;
        }
    }

    /// The user clicked **Keep Ctrl+Alt+L**. The caller persists the dismissal.
    pub fn dismiss(&mut self) {
        if self.phase == Phase::Showing {
            self.dismissed = true;
            self.phase = Phase::Settled;
        }
    }

    fn maybe_show(&mut self) {
        if self.phase == Phase::Armed && self.unlocked && self.focused {
            self.phase = Phase::Showing;
        }
    }
}

fn recent(then: Option<u32>, now_ms: u32) -> bool {
    then.is_some_and(|then| now_ms.wrapping_sub(then) <= RECENT_MS)
}

/// Whether a lock should arm the prompt, from facts alone. Tests use this
/// for the trigger table; [`Prompt::locked`] uses the same rule after it
/// fills in recent grab state. A grab while *Send Win+L* is off is enough:
/// Windows takes Win+L before the hook, so a Win key may already be up.
pub fn should_arm(facts: LockFacts) -> bool {
    !facts.send_win_l && !facts.cli_locked && !facts.dismissed && facts.grabbed
}

/// Every size of the banner, in device pixels at one scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metrics {
    pub dpi: u32,
    pub pad: i32,
    pub gap: i32,
    pub title: i32,
    pub note: i32,
    pub label: i32,
    pub button_height: i32,
    pub button_pad: i32,
    pub button_min: i32,
    pub radius: i32,
}

impl Metrics {
    pub fn at(dpi: u32) -> Self {
        let dpi = dpi.max(48);
        let px = |logical: i32| (logical * dpi as i32 + 48) / 96;
        let title = px(14);
        let note = px(12);
        let button_height = px(28);
        let pad = px(10);
        Self {
            dpi,
            pad,
            gap: px(8),
            title,
            note,
            label: px(13),
            button_height,
            button_pad: px(12),
            button_min: px(72),
            radius: px(4),
        }
    }
}

/// Where the banner's pieces go. Coordinates are relative to the banner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub width: i32,
    pub height: i32,
    pub title: Rect,
    pub note: Rect,
    pub enable: Rect,
    pub dismiss: Rect,
    enable_label: Rect,
    dismiss_label: Rect,
    metrics: Metrics,
}

impl Layout {
    /// What is at (`x`, `y`) on the banner.
    pub fn hit(&self, x: i32, y: i32) -> Option<Action> {
        if self.enable.contains(x, y) {
            Some(Action::Enable)
        } else if self.dismiss.contains(x, y) {
            Some(Action::Dismiss)
        } else {
            None
        }
    }
}

/// Lays the banner out in a strip of `width` device pixels.
pub fn layout(m: &Metrics, width: i32, measure: &dyn Measure) -> Layout {
    let width = width.max(1);
    let title_h = m.title * 5 / 4;
    let note_h = m.note * 5 / 4;
    let title = Rect {
        left: m.pad,
        top: m.pad,
        right: (width - m.pad).max(m.pad),
        bottom: m.pad + title_h,
    };
    let note = Rect {
        left: m.pad,
        top: title.bottom + m.gap / 2,
        right: (width - m.pad).max(m.pad),
        bottom: title.bottom + m.gap / 2 + note_h,
    };
    let button_w =
        |text: &str| (measure.text_width(text, m.label) + 2 * m.button_pad).max(m.button_min);
    let enable_w = button_w(ENABLE);
    let dismiss_w = button_w(DISMISS);
    let top = note.bottom + m.pad;
    let enable = Rect {
        left: m.pad,
        top,
        right: m.pad + enable_w,
        bottom: top + m.button_height,
    };
    let dismiss = Rect {
        left: enable.right + m.gap,
        top,
        right: enable.right + m.gap + dismiss_w,
        bottom: top + m.button_height,
    };
    let label_in = |r: Rect, text: &str| {
        let w = measure.text_width(text, m.label);
        let left = r.left + (r.width() - w) / 2;
        Rect {
            left,
            top: r.top,
            right: left + w,
            bottom: r.bottom,
        }
    };
    Layout {
        width,
        height: dismiss.bottom + m.pad,
        title,
        note,
        enable,
        dismiss,
        enable_label: label_in(enable, ENABLE),
        dismiss_label: label_in(dismiss, DISMISS),
        metrics: *m,
    }
}

/// What the banner looks like, `hover` being what the pointer is on.
pub fn ops(layout: &Layout, pal: &Palette, hover: Option<Action>) -> Vec<Op> {
    let m = &layout.metrics;
    let mut out = vec![Op::Rect {
        rect: Rect {
            left: 0,
            top: 0,
            right: layout.width,
            bottom: layout.height,
        },
        radius: 0,
        fill: pal.strip,
    }];
    out.push(Op::Text {
        rect: layout.title,
        text: TITLE.to_owned(),
        size: m.title,
        color: pal.text,
        bold: true,
    });
    out.push(Op::Text {
        rect: layout.note,
        text: NOTE.to_owned(),
        size: m.note,
        color: pal.text_dim,
        bold: false,
    });
    let button = |out: &mut Vec<Op>, rect: Rect, label: Rect, words: &str, fill| {
        out.push(Op::Rect {
            rect,
            radius: m.radius,
            fill,
        });
        out.push(Op::Text {
            rect: label,
            text: words.to_owned(),
            size: m.label,
            color: pal.text,
            bold: true,
        });
    };
    button(
        &mut out,
        layout.enable,
        layout.enable_label,
        ENABLE,
        if hover == Some(Action::Enable) {
            pal.primary_hover
        } else {
            pal.primary
        },
    );
    button(
        &mut out,
        layout.dismiss,
        layout.dismiss_label,
        DISMISS,
        if hover == Some(Action::Dismiss) {
            pal.go_hover
        } else {
            pal.go
        },
    );
    out
}

#[cfg(test)]
mod tests;
