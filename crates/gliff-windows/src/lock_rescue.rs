//! The one-time prompt after Win+L locked Windows while *Send Win+L* was off.
//!
//! Pure: no Win32 and no files. The window feeds session, grab and focus
//! events; this module decides whether the box is showing. Drawing
//! is [`layout`] and [`ops`]. Persistence of a dismissal is a flag the window
//! loads and saves.

use crate::grab_state::HookMode;
use crate::palette::Palette;
use crate::strip::Measure;
use crate::strip::Rect;
use crate::strip::draw::Op;

/// How long a grab still counts as recent, in milliseconds.
pub const RECENT_MS: u32 = 2_000;

/// What the box says.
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

/// What a click on the box does.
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

    /// Whether the box is on screen.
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

    /// *Send Win+L* was turned on: hide the box and do not offer it again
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

/// Every size of the box, in device pixels at one scale.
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
    /// The corner radius of the box itself.
    pub box_radius: i32,
    /// Room kept at the sides of the picture when the box can spare it.
    pub margin: i32,
    /// The widest the box gets on a large picture.
    pub max_width: i32,
    /// The outline that sets the box off from the picture.
    pub border: i32,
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
            box_radius: px(6),
            margin: px(16),
            max_width: px(420),
            border: px(2).max(1),
        }
    }

    /// The height of one line of text of `size`.
    fn line(size: i32) -> i32 {
        size * 5 / 4
    }
}

/// One wrapped line of the title or the note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub rect: Rect,
    pub text: String,
}

/// Where the box sits in the picture, and where its pieces go.
/// Piece coordinates are relative to the box. `left` and `top` are the
/// box's place in the picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub titles: Vec<Line>,
    pub notes: Vec<Line>,
    pub enable: Rect,
    pub dismiss: Rect,
    enable_label: Rect,
    dismiss_label: Rect,
    metrics: Metrics,
}

impl Layout {
    /// What is at (`x`, `y`) on the box.
    pub fn hit(&self, x: i32, y: i32) -> Option<Action> {
        if self.enable.contains(x, y) {
            Some(Action::Enable)
        } else if self.dismiss.contains(x, y) {
            Some(Action::Dismiss)
        } else {
            None
        }
    }

    /// What is at (`x`, `y`) in the picture.
    pub fn hit_picture(&self, x: i32, y: i32) -> Option<Action> {
        self.hit(x - self.left, y - self.top)
    }
}

/// Bold text is a little wider than the measure, which has one weight.
fn bold_width(measure: &dyn Measure, text: &str, size: i32) -> i32 {
    measure.text_width(text, size) * 17 / 16
}

/// Breaks `text` at spaces so no line is wider than `column`. A word wider
/// than the column stays whole on its own line.
fn wrap(text: &str, column: i32, width_of: &dyn Fn(&str) -> i32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(last) if width_of(&format!("{last} {word}")) <= column => {
                last.push(' ');
                last.push_str(word);
            }
            _ => lines.push(word.to_owned()),
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn button_width(m: &Metrics, measure: &dyn Measure, text: &str) -> i32 {
    (measure.text_width(text, m.label) + 2 * m.button_pad).max(m.button_min)
}

fn label_in(measure: &dyn Measure, r: Rect, text: &str, size: i32) -> Rect {
    let w = measure.text_width(text, size).min(r.width().max(0));
    let left = r.left + (r.width() - w) / 2;
    Rect {
        left,
        top: r.top,
        right: left + w,
        bottom: r.bottom,
    }
}

fn place_lines(
    texts: Vec<String>,
    left: i32,
    mut top: i32,
    line_h: i32,
    max_right: i32,
    width_of: &dyn Fn(&str) -> i32,
) -> (Vec<Line>, i32) {
    let mut lines = Vec::new();
    for text in texts {
        let w = width_of(&text).max(1);
        lines.push(Line {
            rect: Rect {
                left,
                top,
                right: (left + w).min(max_right).max(left + 1),
                bottom: top + line_h,
            },
            text,
        });
        top += line_h;
    }
    (lines, top)
}

/// Lays the box out in a picture of `picture_width` by `picture_height`.
pub fn layout(
    m: &Metrics,
    picture_width: i32,
    picture_height: i32,
    measure: &dyn Measure,
) -> Layout {
    let picture_width = picture_width.max(1);
    let picture_height = picture_height.max(1);
    let margin = m
        .margin
        .min(picture_width / 8)
        .min(picture_height / 8)
        .max(0);
    let room = (picture_width - 2 * margin).max(1).min(picture_width);
    let width = m.max_width.min(room).max(1);
    let pad = m
        .pad
        .min((width / 6).max(1))
        .min((picture_height / 8).max(1));
    let inner = (width - 2 * pad).max(1);
    let title_width = |t: &str| bold_width(measure, t, m.title);
    let note_width = |t: &str| measure.text_width(t, m.note);
    let titles = wrap(TITLE, inner, &title_width);
    let notes = wrap(NOTE, inner, &note_width);
    let enable_w = button_width(m, measure, ENABLE).min(inner);
    let dismiss_w = button_width(m, measure, DISMISS).min(inner);
    let stacked = enable_w + m.gap + dismiss_w > inner;
    let title_h = Metrics::line(m.title);
    let note_h = Metrics::line(m.note);
    let buttons_h = if stacked {
        m.button_height * 2 + m.gap
    } else {
        m.button_height
    };
    let content_h = pad
        + titles.len() as i32 * title_h
        + m.gap / 2
        + notes.len() as i32 * note_h
        + pad
        + buttons_h
        + pad;
    let height = content_h.min(picture_height).max(1);
    let left = ((picture_width - width) / 2).max(0);
    let top = ((picture_height - height) / 2).max(0);

    let text_right = pad + inner;
    let (title_lines, mut y) = place_lines(titles, pad, pad, title_h, text_right, &title_width);
    y += m.gap / 2;
    let (note_lines, mut y) = place_lines(notes, pad, y, note_h, text_right, &note_width);
    y += pad;
    let button_top = y.min((height - pad - buttons_h).max(0));
    let (enable, dismiss) = if stacked {
        let enable = Rect {
            left: pad,
            top: button_top,
            right: pad + enable_w.max(inner),
            bottom: button_top + m.button_height,
        };
        let dismiss_top = enable.bottom + m.gap;
        let dismiss = Rect {
            left: pad,
            top: dismiss_top,
            right: pad + dismiss_w.max(inner),
            bottom: dismiss_top + m.button_height,
        };
        (enable, dismiss)
    } else {
        let enable = Rect {
            left: pad,
            top: button_top,
            right: pad + enable_w,
            bottom: button_top + m.button_height,
        };
        let dismiss = Rect {
            left: enable.right + m.gap,
            top: button_top,
            right: enable.right + m.gap + dismiss_w,
            bottom: button_top + m.button_height,
        };
        (enable, dismiss)
    };
    Layout {
        left,
        top,
        width,
        height,
        titles: title_lines,
        notes: note_lines,
        enable,
        dismiss,
        enable_label: label_in(measure, enable, ENABLE, m.label),
        dismiss_label: label_in(measure, dismiss, DISMISS, m.label),
        metrics: *m,
    }
}

/// What the box looks like, `hover` being what the pointer is on.
pub fn ops(layout: &Layout, pal: &Palette, hover: Option<Action>) -> Vec<Op> {
    let m = &layout.metrics;
    let whole = Rect {
        left: 0,
        top: 0,
        right: layout.width,
        bottom: layout.height,
    };
    let inset = m.border.min(layout.width / 4).min(layout.height / 4).max(1);
    let mut out = vec![
        Op::Rect {
            rect: whole,
            radius: m.box_radius,
            fill: pal.accent,
        },
        Op::Rect {
            rect: Rect {
                left: whole.left + inset,
                top: whole.top + inset,
                right: (whole.right - inset).max(whole.left + inset),
                bottom: (whole.bottom - inset).max(whole.top + inset),
            },
            radius: (m.box_radius - inset).max(0),
            fill: pal.strip,
        },
    ];
    for line in &layout.titles {
        out.push(Op::Text {
            rect: line.rect,
            text: line.text.clone(),
            size: m.title,
            color: pal.text,
            bold: true,
        });
    }
    for line in &layout.notes {
        out.push(Op::Text {
            rect: line.rect,
            text: line.text.clone(),
            size: m.note,
            color: pal.text_dim,
            bold: false,
        });
    }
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
