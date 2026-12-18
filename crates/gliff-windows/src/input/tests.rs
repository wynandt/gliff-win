use super::InjectedKeys;
use super::KeyOutcome;
use super::KeyPipeline;
use super::KeyPolicy;
use super::MediaKeys;
use crate::altgr::Origin;
use crate::altgr::RawKey;
use crate::keymap::Chord;
use crate::keymap::Evdev;
use crate::keymap::KeyEvent;
use crate::keymap::Prefix;
use crate::keymap::Press;
use crate::keymap::RepeatMode;

fn raw(vk: u16, scan: u16, prefix: Prefix, press: Press, t: u32) -> RawKey {
    RawKey {
        vk,
        scan,
        prefix,
        press,
        time_ms: t,
        origin: Origin::Hook,
        injected: false,
    }
}

fn ev(code: u16, press: Press) -> KeyEvent {
    KeyEvent {
        key: Evdev(code),
        press,
    }
}

fn pipeline() -> KeyPipeline {
    KeyPipeline::new(Chord::ctrl_alt_home(), KeyPolicy::default())
}

fn a(press: Press, t: u32) -> RawKey {
    raw(0x41, 0x1e, Prefix::None, press, t)
}

fn lalt(press: Press, t: u32) -> RawKey {
    raw(0xa4, 0x38, Prefix::None, press, t)
}

fn lctrl(press: Press, t: u32) -> RawKey {
    raw(0xa2, 0x1d, Prefix::None, press, t)
}

fn home(press: Press, t: u32) -> RawKey {
    raw(0x24, 0x47, Prefix::E0, press, t)
}

#[test]
fn a_plain_key_goes_through() {
    let mut p = pipeline();
    assert_eq!(
        p.push(a(Press::Down, 1)),
        KeyOutcome::Send(vec![ev(30, Press::Down)])
    );
    assert_eq!(
        p.push(a(Press::Up, 2)),
        KeyOutcome::Send(vec![ev(30, Press::Up)])
    );
}

fn lwin(press: Press, t: u32) -> RawKey {
    raw(0x5b, 0x5b, Prefix::E0, press, t)
}

const LEFT_META: u16 = 125;
const EVERY_MODIFIER: [u16; 8] = [29, 97, 42, 54, 56, 100, 125, 126];

#[test]
fn a_win_the_user_let_go_of_unseen_is_released_after_a_reinstall() {
    let mut p = pipeline();
    assert_eq!(
        p.push(lwin(Press::Down, 1)),
        KeyOutcome::Send(vec![ev(LEFT_META, Press::Down)])
    );
    let ups = p.release_modifiers_not_held(&[]);
    assert!(
        ups.contains(&ev(LEFT_META, Press::Up)),
        "the remote is told Super is up: {ups:?}"
    );
    assert_eq!(
        p.release_all(),
        Vec::new(),
        "and the pipeline no longer holds it"
    );
    assert_eq!(
        p.push(lwin(Press::Down, 2)),
        KeyOutcome::Send(vec![ev(LEFT_META, Press::Down)]),
        "the next Win press reaches the remote again"
    );
}

#[test]
fn a_modifier_the_user_holds_is_kept_after_a_reinstall() {
    let mut p = pipeline();
    p.push(lwin(Press::Down, 1));
    p.push(raw(0xa0, 0x2a, Prefix::None, Press::Down, 2));
    let ups = p.release_modifiers_not_held(&[Evdev::LEFT_META, Evdev::LEFT_SHIFT]);
    let expected: Vec<KeyEvent> = EVERY_MODIFIER
        .into_iter()
        .filter(|code| ![LEFT_META, 42].contains(code))
        .map(|code| ev(code, Press::Up))
        .collect();
    assert_eq!(ups, expected);
    assert_eq!(
        p.push(a(Press::Down, 3)),
        KeyOutcome::Send(vec![ev(30, Press::Down)])
    );
    let mut held = p.release_all();
    held.sort_by_key(|e| e.key);
    assert_eq!(
        held,
        vec![
            ev(30, Press::Up),
            ev(42, Press::Up),
            ev(LEFT_META, Press::Up)
        ],
        "Win and Shift are still held, for the user holds them"
    );
}

#[test]
fn auto_repeat_is_not_sent_twice() {
    let mut p = pipeline();
    p.push(a(Press::Down, 1));
    assert_eq!(
        p.push(a(Press::Down, 40)),
        KeyOutcome::Nothing,
        "a repeated Down"
    );
}

#[test]
fn unmapped_keys_are_dropped() {
    let mut p = pipeline();
    assert_eq!(
        p.push(raw(0xa0, 0x2a, Prefix::E0, Press::Down, 1)),
        KeyOutcome::Nothing,
        "the fake shift"
    );
}

#[test]
fn release_chord_sends_every_up_and_not_the_trigger() {
    let mut p = pipeline();
    assert_eq!(
        p.push(lctrl(Press::Down, 1)),
        KeyOutcome::Nothing,
        "Ctrl waits for a possible AltGr"
    );
    assert_eq!(
        p.push(lalt(Press::Down, 20)),
        KeyOutcome::Send(vec![ev(29, Press::Down), ev(56, Press::Down)]),
        "a left Alt is no AltGr, so the Ctrl goes first"
    );
    let out = p.push(home(Press::Down, 200));
    assert_eq!(
        out,
        KeyOutcome::ReleaseGrab(vec![ev(29, Press::Up), ev(56, Press::Up)]),
        "Ctrl and Alt are released and Home is never sent"
    );
    assert_eq!(
        p.push(home(Press::Up, 210)),
        KeyOutcome::Nothing,
        "Home's Up is dropped too"
    );
}

#[test]
fn shift_escape_chord_works_when_chosen() {
    let mut p = KeyPipeline::new("shift+esc".parse().expect("chord"), KeyPolicy::default());
    p.push(raw(0xa0, 0x2a, Prefix::None, Press::Down, 1));
    let out = p.push(raw(0x1b, 0x01, Prefix::None, Press::Down, 2));
    assert_eq!(
        out,
        KeyOutcome::ReleaseGrab(vec![ev(42, Press::Up)]),
        "Shift released, Esc held back"
    );
}

#[test]
fn with_the_shift_esc_option_ctrl_alt_home_is_an_ordinary_chord() {
    let mut p = KeyPipeline::new("shift+esc".parse().expect("chord"), KeyPolicy::default());
    p.push(lctrl(Press::Down, 1));
    p.push(lalt(Press::Down, 30));
    p.tick(50);
    let out = p.push(home(Press::Down, 60));
    assert!(
        matches!(out, KeyOutcome::Send(_)),
        "Home is forwarded: {out:?}"
    );
}

#[test]
fn altgr_sends_only_the_right_alt() {
    let mut p = pipeline();
    assert_eq!(p.push(lctrl(Press::Down, 100)), KeyOutcome::Nothing);
    let out = p.push(raw(0xa5, 0x38, Prefix::E0, Press::Down, 100));
    assert_eq!(
        out,
        KeyOutcome::Send(vec![ev(100, Press::Down)]),
        "KEY_RIGHTALT only"
    );
}

#[test]
fn a_lone_ctrl_arrives_after_the_tick() {
    let mut p = pipeline();
    p.push(lctrl(Press::Down, 100));
    assert!(p.is_holding(), "waiting for the AltGr that may follow");
    assert_eq!(p.tick(105), KeyOutcome::Nothing, "too early");
    assert_eq!(p.tick(111), KeyOutcome::Send(vec![ev(29, Press::Down)]));
    assert!(!p.is_holding(), "no longer waiting");
}

#[test]
fn release_all_sends_ups_for_what_was_sent_and_drops_a_held_ctrl() {
    let mut p = pipeline();
    p.push(a(Press::Down, 1));
    p.push(lctrl(Press::Down, 5));
    assert_eq!(
        p.release_all(),
        vec![ev(30, Press::Up)],
        "the held Ctrl was never sent, so no Up"
    );
    assert!(!p.is_holding(), "reset");
    assert!(p.release_all().is_empty(), "nothing left");
}

#[test]
fn injected_keys_follow_the_option() {
    let mut injected = a(Press::Down, 1);
    injected.injected = true;
    let mut p = pipeline();
    assert_eq!(
        p.push(injected),
        KeyOutcome::Send(vec![ev(30, Press::Down)]),
        "forward is the default"
    );
    let local = KeyPolicy {
        injected: InjectedKeys::Local,
        media: MediaKeys::Local,
    };
    assert!(
        !local.forwards(&injected),
        "local leaves injected keys to Windows"
    );
    assert!(
        local.forwards(&a(Press::Down, 1)),
        "typed keys are still forwarded"
    );
    let mut p = KeyPipeline::new(Chord::ctrl_alt_home(), local);
    assert_eq!(
        p.push(injected),
        KeyOutcome::Nothing,
        "and the pipeline ignores them"
    );
}

#[test]
fn media_keys_stay_local_unless_asked() {
    let volume_up = raw(0xaf, 0x30, Prefix::E0, Press::Down, 1);
    assert!(
        !KeyPolicy::default().forwards(&volume_up),
        "local by default"
    );
    let forward = KeyPolicy {
        injected: InjectedKeys::Forward,
        media: MediaKeys::Forward,
    };
    assert!(forward.forwards(&volume_up), "--forward-media-keys");
    for vk in [0xad, 0xae, 0xb0, 0xb1, 0xb2, 0xb3] {
        assert!(
            !KeyPolicy::default().forwards(&raw(vk, 0, Prefix::E0, Press::Down, 1)),
            "vk {vk:#x}"
        );
    }
    assert!(
        KeyPolicy::default().forwards(&raw(0xb4, 0, Prefix::E0, Press::Down, 1)),
        "VK_LAUNCH_MAIL is not a media key here"
    );
}

mod stand_in {
    use super::*;

    fn with_chord() -> KeyPipeline {
        pipeline().with_stand_in(Chord::ctrl_alt_l())
    }

    fn l(press: Press, t: u32) -> RawKey {
        raw(0x4c, 0x26, Prefix::None, press, t)
    }

    fn lshift(press: Press, t: u32) -> RawKey {
        raw(0xa0, 0x2a, Prefix::None, press, t)
    }

    fn lwin(press: Press, t: u32) -> RawKey {
        raw(0x5b, 0x5b, Prefix::E0, press, t)
    }

    fn held(p: &mut KeyPipeline) {
        p.push(lctrl(Press::Down, 1));
        p.push(lalt(Press::Down, 2));
    }

    fn send(events: &[(u16, Press)]) -> KeyOutcome {
        KeyOutcome::Send(events.iter().map(|&(c, p)| ev(c, p)).collect())
    }

    #[test]
    fn the_chord_sends_super_l_with_the_modifiers_released_and_pressed_again() {
        let mut p = with_chord();
        held(&mut p);
        assert_eq!(
            p.push(l(Press::Down, 3)),
            send(&[
                (29, Press::Up),
                (56, Press::Up),
                (125, Press::Down),
                (38, Press::Down),
                (38, Press::Up),
                (125, Press::Up),
                (29, Press::Down),
                (56, Press::Down),
            ])
        );
    }

    #[test]
    fn a_release_of_all_keys_forgets_the_trigger_the_remote_never_saw() {
        let mut p = with_chord();
        held(&mut p);
        p.push(l(Press::Down, 3));
        p.release_all();
        assert_eq!(
            p.push(l(Press::Down, 100)),
            send(&[(38, Press::Down)]),
            "the next L is an ordinary key, not the old trigger's repeat"
        );
    }

    #[test]
    fn shift_is_released_and_pressed_again_with_the_rest() {
        let mut p = with_chord();
        p.push(lshift(Press::Down, 0));
        held(&mut p);
        let KeyOutcome::Send(events) = p.push(l(Press::Down, 3)) else {
            panic!("the chord sends");
        };
        let first_four: Vec<_> = events.iter().take(3).map(|e| (e.key.0, e.press)).collect();
        assert_eq!(
            first_four,
            vec![(29, Press::Up), (42, Press::Up), (56, Press::Up)],
            "shift 42 is released with ctrl and alt: {events:?}"
        );
        let last: Vec<_> = events.iter().rev().take(3).map(|e| e.press).collect();
        assert_eq!(
            last,
            vec![Press::Down; 3],
            "all three pressed again: {events:?}"
        );
    }

    #[test]
    fn the_remote_state_matches_the_keyboard_afterwards() {
        let mut p = with_chord();
        held(&mut p);
        p.push(l(Press::Down, 3));
        assert_eq!(
            p.push(l(Press::Up, 4)),
            KeyOutcome::Nothing,
            "the trigger was never held"
        );
        assert_eq!(
            p.push(lalt(Press::Up, 5)),
            send(&[(56, Press::Up)]),
            "the pressed-again Alt is released with the real one"
        );
        assert_eq!(p.push(lctrl(Press::Up, 6)), send(&[(29, Press::Up)]));
        assert!(p.release_all().is_empty(), "nothing left held");
    }

    #[test]
    fn an_auto_repeat_of_l_does_not_send_again() {
        let mut p = with_chord();
        held(&mut p);
        assert!(matches!(p.push(l(Press::Down, 3)), KeyOutcome::Send(_)));
        assert_eq!(p.push(l(Press::Down, 4)), KeyOutcome::Nothing, "repeat");
        assert_eq!(p.push(l(Press::Down, 5)), KeyOutcome::Nothing, "repeat");
        assert_eq!(p.push(l(Press::Up, 6)), KeyOutcome::Nothing);
        assert!(
            matches!(p.push(l(Press::Down, 7)), KeyOutcome::Send(ref e) if e.len() == 8),
            "a new press after the Up works again"
        );
    }

    #[test]
    fn a_held_win_key_is_released_and_pressed_again_too() {
        let mut p = with_chord();
        p.push(lwin(Press::Down, 0));
        held(&mut p);
        let KeyOutcome::Send(events) = p.push(l(Press::Down, 3)) else {
            panic!("the chord sends");
        };
        let codes: Vec<_> = events.iter().map(|e| (e.key.0, e.press)).collect();
        assert_eq!(
            codes,
            vec![
                (29, Press::Up),
                (56, Press::Up),
                (125, Press::Up),
                (125, Press::Down),
                (38, Press::Down),
                (38, Press::Up),
                (125, Press::Up),
                (29, Press::Down),
                (56, Press::Down),
                (125, Press::Down),
            ]
        );
    }

    #[test]
    fn l_alone_or_with_only_ctrl_is_a_plain_key() {
        let mut p = with_chord();
        assert_eq!(p.push(l(Press::Down, 0)), send(&[(38, Press::Down)]));
        p.push(l(Press::Up, 1));
        p.push(lctrl(Press::Down, 2));
        assert_eq!(
            p.push(l(Press::Down, 3)),
            send(&[(29, Press::Down), (38, Press::Down)]),
            "the held Ctrl is forwarded with the L"
        );
    }

    #[test]
    fn altgr_l_is_not_the_chord() {
        let mut p = with_chord();
        p.push(lctrl(Press::Down, 0));
        p.push(raw(0xa5, 0x38, Prefix::E0, Press::Down, 1));
        let out = p.push(l(Press::Down, 2));
        assert_eq!(
            out,
            send(&[(38, Press::Down)]),
            "AltGr+L types its character"
        );
    }

    #[test]
    fn the_release_chord_wins_over_the_stand_in() {
        let mut p = KeyPipeline::new("ctrl+alt+l".parse().expect("chord"), KeyPolicy::default())
            .with_stand_in(Chord::ctrl_alt_l());
        held(&mut p);
        assert!(matches!(
            p.push(l(Press::Down, 3)),
            KeyOutcome::ReleaseGrab(_)
        ));
    }

    #[test]
    fn another_stand_in_chord_can_be_configured() {
        let mut p = pipeline().with_stand_in("ctrl+shift+f12".parse().expect("chord"));
        p.push(lctrl(Press::Down, 0));
        p.push(lshift(Press::Down, 1));
        let out = p.push(raw(0x7b, 0x58, Prefix::None, Press::Down, 2));
        assert!(
            matches!(out, KeyOutcome::Send(ref e) if e.len() == 8),
            "{out:?}"
        );
    }
}

#[test]
fn release_all_ends_every_left_and_right_modifier_that_was_sent() {
    let mut p = pipeline();
    let mods = [
        (0xa0, 0x2a, Prefix::None, 42),
        (0xa1, 0x36, Prefix::E0, 54),
        (0xa2, 0x1d, Prefix::None, 29),
        (0xa3, 0x1d, Prefix::E0, 97),
        (0xa4, 0x38, Prefix::None, 56),
        (0xa5, 0x38, Prefix::E0, 100),
        (0x5b, 0x5b, Prefix::E0, 125),
        (0x5c, 0x5c, Prefix::E0, 126),
    ];
    let mut t = 100;
    for (vk, scan, prefix, _) in mods {
        p.push(raw(vk, scan, prefix, Press::Down, t));
        t += 50;
        p.tick(t);
        t += 50;
    }
    let mut ups: Vec<u16> = p
        .release_all()
        .into_iter()
        .map(|e| {
            assert_eq!(e.press, Press::Up);
            e.key.0
        })
        .collect();
    ups.sort_unstable();
    let mut want: Vec<u16> = mods.iter().map(|m| m.3).collect();
    want.sort_unstable();
    assert_eq!(ups, want, "an Up for each of the eight modifiers");
}

#[test]
fn caps_and_num_lock_are_the_lock_toggles_and_pause_is_not() {
    let caps = raw(0x14, 0x3a, Prefix::None, Press::Down, 0);
    let num = raw(0x90, 0x45, Prefix::None, Press::Down, 0);
    let num_extended = raw(0x90, 0x45, Prefix::E0, Press::Down, 0);
    let pause = raw(0x13, 0x45, Prefix::None, Press::Down, 0);
    assert!(super::is_lock_toggle(&caps));
    assert!(super::is_lock_toggle(&num));
    assert!(super::is_lock_toggle(&num_extended));
    assert!(!super::is_lock_toggle(&pause));
    assert!(super::lock_toggle_stays_local(true, &caps, false));
    assert!(super::lock_toggle_stays_local(true, &num_extended, false));
    assert!(!super::lock_toggle_stays_local(true, &caps, true));
    assert!(!super::lock_toggle_stays_local(false, &num, false));
    assert!(!super::lock_toggle_stays_local(false, &num_extended, false));
    assert!(super::message_is_lock_toggle(0x14, 0x3a << 16));
    assert!(super::message_is_lock_toggle(
        0x90,
        (0x45 << 16) | (1 << 24)
    ));
    assert!(!super::message_is_lock_toggle(0x13, 0x45 << 16));
}

#[test]
fn lock_sync_drops_lock_keys_and_forgets_one_already_held() {
    let mut p = pipeline();
    assert_eq!(
        p.push(raw(0x14, 0x3a, Prefix::None, Press::Down, 0)),
        KeyOutcome::Send(vec![ev(58, Press::Down)])
    );
    p.set_lock_sync(true);
    assert!(p.lock_sync());
    assert_eq!(
        p.push(raw(0x14, 0x3a, Prefix::None, Press::Up, 1)),
        KeyOutcome::Nothing
    );
    assert_eq!(
        p.push(raw(0x90, 0x45, Prefix::None, Press::Down, 2)),
        KeyOutcome::Nothing
    );
    assert_eq!(
        p.push(raw(0x90, 0x45, Prefix::E0, Press::Down, 3)),
        KeyOutcome::Nothing
    );
    assert_eq!(
        p.push(raw(0x90, 0x45, Prefix::E0, Press::Up, 4)),
        KeyOutcome::Nothing
    );
    assert_eq!(
        p.push(a(Press::Down, 5)),
        KeyOutcome::Send(vec![ev(30, Press::Down)]),
        "a letter is still forwarded"
    );
    assert!(
        p.release_all()
            .iter()
            .all(|event| event.key != Evdev::CAPS_LOCK),
        "the lock key held before the agreement is not released"
    );
}

#[test]
fn client_repeat_forwards_auto_repeat_downs_and_releases_once() {
    let mut p = pipeline();
    assert_eq!(p.repeat_mode(), RepeatMode::Remote, "remote repeat default");
    p.set_repeat_mode(RepeatMode::Client);
    assert_eq!(p.repeat_mode(), RepeatMode::Client);

    assert_eq!(
        p.push(a(Press::Down, 1)),
        KeyOutcome::Send(vec![ev(30, Press::Down)])
    );
    assert_eq!(
        p.push(a(Press::Down, 40)),
        KeyOutcome::Send(vec![ev(30, Press::Down)]),
        "auto-repeat Down is forwarded"
    );
    let mut legacy_repeat = a(Press::Down, 75);
    legacy_repeat.origin = Origin::LegacyMessage;
    assert_eq!(
        p.push(legacy_repeat),
        KeyOutcome::Send(vec![ev(30, Press::Down)]),
        "legacy WM_KEYDOWN repeat is forwarded too"
    );
    assert_eq!(p.keys_down(), 1, "held count stays at one");
    assert_eq!(
        p.push(a(Press::Up, 110)),
        KeyOutcome::Send(vec![ev(30, Press::Up)])
    );
    assert_eq!(p.push(a(Press::Up, 120)), KeyOutcome::Nothing);
    assert_eq!(p.keys_down(), 0);
}

#[test]
fn client_repeat_keeps_modifiers_and_lock_keys_from_repeating() {
    let mut p = pipeline();
    p.set_repeat_mode(RepeatMode::Client);

    let non_repeating = [
        (0xa0, 0x2a, Prefix::None, 42u16),
        (0xa1, 0x36, Prefix::E0, 54),
        (0xa2, 0x1d, Prefix::None, 29),
        (0xa3, 0x1d, Prefix::E0, 97),
        (0xa4, 0x38, Prefix::None, 56),
        (0xa5, 0x38, Prefix::E0, 100),
        (0x5b, 0x5b, Prefix::E0, 125),
        (0x5c, 0x5c, Prefix::E0, 126),
        (0x14, 0x3a, Prefix::None, 58),
        (0x90, 0x45, Prefix::E0, 69),
        (0x91, 0x46, Prefix::None, 70),
    ];
    let mut t = 100;
    for (vk, scan, prefix, code) in non_repeating {
        let initial = p.push(raw(vk, scan, prefix, Press::Down, t));
        t += 50;
        let flushed = p.tick(t);
        t += 50;
        if code == Evdev::LEFT_CTRL.0 {
            assert_eq!(
                initial,
                KeyOutcome::Nothing,
                "left Ctrl waits for AltGr filter before firing"
            );
            assert_eq!(
                flushed,
                KeyOutcome::Send(vec![ev(code, Press::Down)]),
                "left Ctrl fires on tick"
            );
        } else {
            assert_eq!(
                initial,
                KeyOutcome::Send(vec![ev(code, Press::Down)]),
                "initial Down fires immediately for {code}"
            );
            assert_eq!(flushed, KeyOutcome::Nothing, "no pending tick for {code}");
        }
        let repeat = p.push(raw(vk, scan, prefix, Press::Down, t));
        t += 50;
        let repeat_tick = p.tick(t);
        t += 50;
        assert_eq!(
            repeat,
            KeyOutcome::Nothing,
            "repeat Down dropped for {code}"
        );
        assert_eq!(
            repeat_tick,
            KeyOutcome::Nothing,
            "ticked repeat Down dropped for {code}"
        );
    }
    assert_eq!(p.keys_down(), non_repeating.len());
    assert_eq!(p.release_all().len(), non_repeating.len());
}

#[test]
fn client_repeat_forwards_left_repeats_while_holding_alt() {
    let mut p = pipeline();
    p.set_repeat_mode(RepeatMode::Client);

    let left = |press, t| raw(0x25, 0x4b, Prefix::E0, press, t);
    assert_eq!(
        p.push(lalt(Press::Down, 10)),
        KeyOutcome::Send(vec![ev(56, Press::Down)])
    );
    assert_eq!(
        p.push(left(Press::Down, 20)),
        KeyOutcome::Send(vec![ev(105, Press::Down)])
    );
    assert_eq!(
        p.push(lalt(Press::Down, 50)),
        KeyOutcome::Nothing,
        "held Alt does not bounce"
    );
    assert_eq!(
        p.push(left(Press::Down, 60)),
        KeyOutcome::Send(vec![ev(105, Press::Down)]),
        "Alt+Left repeat is forwarded"
    );
    assert_eq!(
        p.push(left(Press::Up, 90)),
        KeyOutcome::Send(vec![ev(105, Press::Up)])
    );
    assert_eq!(
        p.push(lalt(Press::Up, 100)),
        KeyOutcome::Send(vec![ev(56, Press::Up)])
    );
    assert_eq!(p.keys_down(), 0);
}

#[test]
fn client_repeat_drops_altgr_repeats_and_keeps_chords_intact() {
    let mut p = pipeline().with_stand_in(Chord::ctrl_alt_l());
    p.set_repeat_mode(RepeatMode::Client);

    assert_eq!(p.push(lctrl(Press::Down, 100)), KeyOutcome::Nothing);
    assert_eq!(
        p.push(raw(0xa5, 0x38, Prefix::E0, Press::Down, 100)),
        KeyOutcome::Send(vec![ev(100, Press::Down)])
    );
    assert_eq!(p.push(lctrl(Press::Down, 150)), KeyOutcome::Nothing);
    assert_eq!(
        p.push(raw(0xa5, 0x38, Prefix::E0, Press::Down, 150)),
        KeyOutcome::Nothing,
        "repeated AltGr Down is dropped"
    );
    assert_eq!(p.push(lctrl(Press::Up, 200)), KeyOutcome::Nothing);
    assert_eq!(
        p.push(raw(0xa5, 0x38, Prefix::E0, Press::Up, 200)),
        KeyOutcome::Send(vec![ev(100, Press::Up)])
    );

    p.push(lctrl(Press::Down, 300));
    p.push(lalt(Press::Down, 301));
    let l = |press, t| raw(0x4c, 0x26, Prefix::None, press, t);
    assert!(matches!(p.push(l(Press::Down, 310)), KeyOutcome::Send(_)));
    assert_eq!(
        p.push(l(Press::Down, 340)),
        KeyOutcome::Nothing,
        "stand-in trigger repeat stays swallowed under client-repeat"
    );
    assert_eq!(p.push(l(Press::Up, 360)), KeyOutcome::Nothing);

    p.push(a(Press::Down, 400));
    p.push(a(Press::Down, 430));
    assert_eq!(
        p.push(home(Press::Down, 450)),
        KeyOutcome::ReleaseGrab(vec![
            ev(29, Press::Up),
            ev(30, Press::Up),
            ev(56, Press::Up),
        ]),
        "release chord releases each held key once after repeats"
    );
}
