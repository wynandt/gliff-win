use super::Action;
use super::DISMISS;
use super::ENABLE;
use super::LockFacts;
use super::Metrics;
use super::NOTE;
use super::Prompt;
use super::RECENT_MS;
use super::TITLE;
use super::layout;
use super::ops;
use super::should_arm;
use crate::grab_state::HookMode;
use crate::palette::Palette;
use crate::strip::Measure;

struct Fixed;

impl Measure for Fixed {
    fn text_width(&self, text: &str, size: i32) -> i32 {
        i32::try_from(text.len()).unwrap_or(0) * size / 2
    }
}

fn facts() -> LockFacts {
    LockFacts {
        send_win_l: false,
        cli_locked: false,
        dismissed: false,
        grabbed: true,
    }
}

#[test]
fn a_lock_while_grabbed_with_send_win_l_off_arms_the_prompt() {
    assert!(should_arm(facts()));
}

#[test]
fn a_lock_without_a_grab_does_not_show_the_banner() {
    let mut prompt = Prompt::new(false);
    prompt.locked(
        LockFacts {
            grabbed: false,
            ..facts()
        },
        2,
    );
    prompt.unlocked();
    prompt.focus(true);
    assert!(!prompt.showing());
}

#[test]
fn send_win_l_cli_lock_or_a_prior_dismissal_does_not_arm() {
    assert!(!should_arm(LockFacts {
        send_win_l: true,
        ..facts()
    }));
    assert!(!should_arm(LockFacts {
        cli_locked: true,
        ..facts()
    }));
    assert!(!should_arm(LockFacts {
        dismissed: true,
        ..facts()
    }));
    assert!(!should_arm(LockFacts {
        grabbed: false,
        ..facts()
    }));
}

#[test]
fn the_banner_shows_only_after_unlock_and_focus() {
    let mut prompt = Prompt::new(false);
    prompt.grab(HookMode::Grab, 10);
    prompt.locked(facts(), 30);
    assert!(!prompt.showing());
    prompt.unlocked();
    assert!(!prompt.showing(), "unlock without focus stays hidden");
    prompt.focus(true);
    assert!(prompt.showing());
}

#[test]
fn a_recent_grab_still_counts_when_the_lock_finds_the_hook_already_off() {
    let mut prompt = Prompt::new(false);
    prompt.grab(HookMode::Grab, 100);
    prompt.grab(HookMode::Off, 150);
    prompt.locked(
        LockFacts {
            grabbed: false,
            ..facts()
        },
        200,
    );
    prompt.unlocked();
    prompt.focus(true);
    assert!(prompt.showing());
}

#[test]
fn a_grab_older_than_the_recent_window_does_not_arm() {
    let mut prompt = Prompt::new(false);
    prompt.grab(HookMode::Grab, 0);
    prompt.grab(HookMode::Off, 10);
    prompt.locked(
        LockFacts {
            grabbed: false,
            ..facts()
        },
        RECENT_MS + 11,
    );
    prompt.unlocked();
    prompt.focus(true);
    assert!(!prompt.showing());
}

#[test]
fn a_long_grab_that_ends_just_before_lock_still_arms() {
    let mut prompt = Prompt::new(false);
    let end_ms = RECENT_MS * 3;
    prompt.grab(HookMode::Grab, 0);
    prompt.grab(HookMode::Off, end_ms);
    prompt.locked(
        LockFacts {
            grabbed: false,
            ..facts()
        },
        end_ms + 50,
    );
    prompt.unlocked();
    prompt.focus(true);
    assert!(prompt.showing());
}

#[test]
fn repeated_off_updates_do_not_extend_the_recent_grab_window() {
    let mut prompt = Prompt::new(false);
    let end_ms = RECENT_MS * 3;
    prompt.grab(HookMode::Grab, 0);
    prompt.grab(HookMode::Off, end_ms);
    prompt.grab(HookMode::Off, end_ms + RECENT_MS);
    prompt.locked(
        LockFacts {
            grabbed: false,
            ..facts()
        },
        end_ms + RECENT_MS + 1,
    );
    prompt.unlocked();
    prompt.focus(true);
    assert!(!prompt.showing());
}

#[test]
fn prompt_locked_matches_should_arm_for_every_fact_combination() {
    for bits in 0u8..16 {
        let f = LockFacts {
            send_win_l: bits & 1 != 0,
            cli_locked: bits & 2 != 0,
            dismissed: bits & 4 != 0,
            grabbed: bits & 8 != 0,
        };
        let mut prompt = Prompt::new(false);
        prompt.locked(f, 100);
        prompt.unlocked();
        prompt.focus(true);
        assert_eq!(prompt.showing(), should_arm(f), "facts={f:?}");
    }
}

fn showing() -> Prompt {
    let mut prompt = Prompt::new(false);
    prompt.grab(HookMode::Grab, 1);
    prompt.locked(facts(), 2);
    prompt.unlocked();
    prompt.focus(true);
    prompt
}

#[test]
fn enable_hides_the_banner_and_does_not_mark_a_dismissal() {
    let mut prompt = showing();
    prompt.enable();
    assert!(!prompt.showing());
    assert!(!prompt.dismissed());
}

#[test]
fn dismiss_hides_the_banner_and_never_shows_it_again() {
    let mut prompt = showing();
    prompt.dismiss();
    assert!(!prompt.showing());
    assert!(prompt.dismissed());
    prompt.grab(HookMode::Grab, 1);
    prompt.locked(facts(), 2);
    prompt.unlocked();
    prompt.focus(true);
    assert!(!prompt.showing());
}

#[test]
fn a_loaded_dismissal_never_arms() {
    let mut prompt = Prompt::new(true);
    prompt.grab(HookMode::Grab, 1);
    prompt.locked(facts(), 2);
    prompt.unlocked();
    prompt.focus(true);
    assert!(!prompt.showing());
}

#[test]
fn turning_send_win_l_on_hides_an_armed_or_showing_prompt() {
    let mut prompt = Prompt::new(false);
    prompt.grab(HookMode::Grab, 1);
    prompt.locked(facts(), 2);
    prompt.send_win_l_changed(true);
    prompt.unlocked();
    prompt.focus(true);
    assert!(!prompt.showing());
}

#[test]
fn send_win_l_already_on_at_lock_does_not_arm() {
    let mut prompt = Prompt::new(false);
    prompt.grab(HookMode::Grab, 1);
    prompt.locked(
        LockFacts {
            send_win_l: true,
            ..facts()
        },
        2,
    );
    prompt.unlocked();
    prompt.focus(true);
    assert!(!prompt.showing());
}

#[test]
fn cli_lock_at_lock_does_not_arm() {
    let mut prompt = Prompt::new(false);
    prompt.grab(HookMode::Grab, 1);
    prompt.locked(
        LockFacts {
            cli_locked: true,
            ..facts()
        },
        2,
    );
    prompt.unlocked();
    prompt.focus(true);
    assert!(!prompt.showing());
}

#[test]
fn the_banner_layout_holds_the_title_note_and_both_buttons() {
    let metrics = Metrics::at(96);
    let layout = layout(&metrics, 640, &Fixed);
    assert!(layout.height > 0);
    assert!(
        layout
            .enable
            .contains(layout.enable.left + 1, layout.enable.top + 1)
    );
    assert_eq!(
        layout.hit(layout.enable.left + 1, layout.enable.top + 1),
        Some(Action::Enable)
    );
    assert_eq!(
        layout.hit(layout.dismiss.left + 1, layout.dismiss.top + 1),
        Some(Action::Dismiss)
    );
    assert_eq!(layout.hit(0, 0), None);
    let drawn = ops(&layout, &Palette::DARK, None);
    let texts: Vec<_> = drawn
        .iter()
        .filter_map(|op| match op {
            crate::strip::draw::Op::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(texts.contains(&TITLE), "{texts:?}");
    assert!(texts.contains(&NOTE), "{texts:?}");
    assert!(texts.contains(&ENABLE), "{texts:?}");
    assert!(texts.contains(&DISMISS), "{texts:?}");
}
