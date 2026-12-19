use super::Cause;
use super::Effect;
use super::End;
use super::SessionId;
use super::Status;
use super::SwitchTo;
use super::TabId;
use super::Tabs;
use crate::config::TabSet;
use crate::connect::SshFailure;
use crate::history::HostTarget;
use std::sync::OnceLock;
use std::time::Duration;
use std::time::Instant;

fn at(ms: u64) -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now) + Duration::from_millis(ms)
}

fn host(text: &str) -> HostTarget {
    text.parse().expect("a host")
}

fn started(effects: &[Effect]) -> SessionId {
    effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Start { session, .. } => Some(*session),
            _ => None,
        })
        .expect("a Start effect")
}

fn tab_of(tabs: &Tabs, name: &str) -> TabId {
    tabs.iter()
        .find(|tab| tab.target().same(&host(name)))
        .expect("the tab")
        .id()
}

fn session_of(tabs: &Tabs, name: &str) -> SessionId {
    tabs.tab(tab_of(tabs, name))
        .and_then(|tab| tab.session())
        .expect("a live session")
}

fn status_of(tabs: &Tabs, name: &str) -> Status {
    tabs.tab(tab_of(tabs, name))
        .map(|tab| tab.status().clone())
        .expect("the tab")
}

fn three() -> Tabs {
    let mut tabs = Tabs::new();
    for name in ["a@x", "b@x", "c@x"] {
        let effects = tabs.open(&host(name));
        tabs.connected(started(&effects), at(0));
    }
    let a = tab_of(&tabs, "a@x");
    tabs.click(a);
    tabs
}

fn machine_title(label: &str, rest: &str) -> String {
    format!("{label} \u{2014} {rest}")
}

fn note(title: &mut super::ShownTitle, tabs: &Tabs, resyncing: bool) -> Option<String> {
    title
        .set(&super::shown_title(tabs, resyncing))
        .map(str::to_owned)
}

#[test]
fn opening_a_new_host_adds_a_tab_starts_it_and_shows_it() {
    let mut tabs = Tabs::new();
    let effects = tabs.open(&host("me@host"));
    let session = started(&effects);
    let tab = tab_of(&tabs, "me@host");
    assert_eq!(
        effects,
        vec![
            Effect::Start {
                tab,
                session,
                target: host("me@host"),
                cause: Cause::User
            },
            Effect::InputTo(Some(session)),
            Effect::Present(session),
            Effect::Persist,
        ],
        "a connecting tab is not offered the clipboard yet"
    );
    assert_eq!(tabs.shown(), Some(tab));
    assert_eq!(status_of(&tabs, "me@host"), Status::Connecting);
}

#[test]
fn opening_a_host_that_has_a_tab_clicks_that_tab() {
    let mut tabs = three();
    let effects = tabs.open(&host("b@X"));
    assert_eq!(
        tabs.len(),
        3,
        "the user part is exact, the host part is not"
    );
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "b@x")));
    assert!(!effects.iter().any(|e| matches!(e, Effect::Start { .. })));
    let other_user = tabs.open(&host("B@x"));
    assert_eq!(tabs.len(), 4, "a different user is a different machine");
    assert!(other_user.iter().any(|e| matches!(e, Effect::Start { .. })));
}

#[test]
fn a_switch_moves_the_route_before_anything_is_released() {
    let mut tabs = three();
    let (a, b) = (session_of(&tabs, "a@x"), session_of(&tabs, "b@x"));
    let effects = tabs.click(tab_of(&tabs, "b@x"));
    assert_eq!(
        effects,
        vec![
            Effect::InputTo(Some(b)),
            Effect::ReleaseInput(a),
            Effect::ClipRevoke(a),
            Effect::ClipCancel(a),
            Effect::ClipOffer(b),
            Effect::Present(b),
            Effect::Persist,
        ]
    );
}

#[test]
fn a_click_on_the_shown_running_tab_does_nothing() {
    let mut tabs = three();
    assert_eq!(tabs.click(tab_of(&tabs, "a@x")), Vec::new());
    assert_eq!(tabs.click(TabId(999)), Vec::new(), "no such tab");
}

#[test]
fn a_click_while_the_stopped_session_is_closing_only_shows_the_tab() {
    let mut tabs = Tabs::new();
    let a = started(&tabs.open(&host("a@x")));
    tabs.connected(a, at(0));
    let b = started(&tabs.open(&host("b@x")));
    tabs.connected(b, at(0));
    assert_eq!(status_of(&tabs, "b@x"), Status::Streaming);
    let hidden = tab_of(&tabs, "a@x");
    assert_ne!(tabs.shown(), Some(hidden));
    tabs.stop(hidden);
    let effects = tabs.click(hidden);
    assert!(
        !effects.iter().any(|e| matches!(e, Effect::Start { .. })),
        "a closing tab starts nothing: {effects:?}"
    );
    assert_eq!(tabs.shown(), Some(hidden));
}

#[test]
fn closed_with_an_unknown_or_stale_id_changes_nothing() {
    let mut tabs = three();
    let c = tab_of(&tabs, "c@x");
    let old = session_of(&tabs, "c@x");
    let a = session_of(&tabs, "a@x");
    tabs.stop(c);
    tabs.closed(SessionId::from_raw(4000));
    tabs.closed(a);
    let effects = tabs.click(c);
    assert!(
        !effects.iter().any(|e| matches!(e, Effect::Start { .. })),
        "{effects:?}"
    );
    assert_eq!(tabs.shown(), Some(c));
    assert!(tabs.tab(c).is_some_and(|tab| tab.session().is_none()));
    assert_eq!(session_of(&tabs, "a@x"), a);
    assert_eq!(status_of(&tabs, "c@x"), Status::Stopped);
    assert_ne!(old, a);

    let mut tabs = three();
    let old = session_of(&tabs, "c@x");
    tabs.ended(old, End::Error("lost".into()), at(0));
    let new = retry_started(&tabs.due(at(1_500))).expect("a retry");
    tabs.closed(old);
    tabs.closed(SessionId::from_raw(4000));
    assert_eq!(session_of(&tabs, "c@x"), new);
    assert_eq!(status_of(&tabs, "c@x"), reconnecting(1, "lost", None));
}

#[test]
fn reconnect_on_a_closing_tab_starts_nothing_until_the_session_is_closed() {
    let mut tabs = three();
    let c = tab_of(&tabs, "c@x");
    let old = session_of(&tabs, "c@x");
    let shown = tabs.shown();
    tabs.stop(c);
    assert_eq!(tabs.reconnect(c), Vec::new());
    assert_eq!(tabs.shown(), shown);
    assert!(tabs.tab(c).is_some_and(|tab| tab.session().is_none()));
    tabs.closed(old);
    let effects = tabs.reconnect(c);
    let new = started(&effects);
    assert_ne!(new, old);
    assert_eq!(status_of(&tabs, "c@x"), Status::Connecting);
    assert_eq!(tabs.shown(), Some(c));
}

#[test]
fn a_click_on_a_stopped_tab_starts_it_before_the_route_moves() {
    let mut tabs = three();
    let c = tab_of(&tabs, "c@x");
    let old = session_of(&tabs, "c@x");
    tabs.stop(c);
    tabs.closed(old);
    let a = session_of(&tabs, "a@x");
    let effects = tabs.click(c);
    let c_session = started(&effects);
    assert_eq!(
        effects,
        vec![
            Effect::Start {
                tab: c,
                session: c_session,
                target: host("c@x"),
                cause: Cause::User
            },
            Effect::InputTo(Some(c_session)),
            Effect::ReleaseInput(a),
            Effect::ClipRevoke(a),
            Effect::ClipCancel(a),
            Effect::Present(c_session),
            Effect::Persist,
        ]
    );
}

#[test]
fn a_session_id_is_never_reused() {
    let mut tabs = Tabs::new();
    let first = started(&tabs.open(&host("a@x")));
    let tab = tab_of(&tabs, "a@x");
    tabs.stop(tab);
    tabs.closed(first);
    let second = started(&tabs.click(tab));
    assert_ne!(first, second);
}

#[test]
fn a_late_event_of_a_stopped_session_does_nothing() {
    let mut tabs = Tabs::new();
    let old = started(&tabs.open(&host("a@x")));
    let tab = tab_of(&tabs, "a@x");
    tabs.stop(tab);
    tabs.closed(old);
    let new = started(&tabs.click(tab));
    assert_eq!(
        tabs.ended(old, End::Error("late".into()), at(0)),
        Vec::new()
    );
    assert_eq!(tabs.connected(old, at(0)), Vec::new());
    assert_eq!(status_of(&tabs, "a@x"), Status::Connecting);
    assert_eq!(session_of(&tabs, "a@x"), new);
    assert_eq!(
        tabs.ended(SessionId::from_raw(4000), End::Closed, at(0)),
        Vec::new()
    );
}

#[test]
fn a_tab_stopped_while_connecting_stops_its_session() {
    let mut tabs = Tabs::new();
    let session = started(&tabs.open(&host("a@x")));
    let tab = tab_of(&tabs, "a@x");
    let effects = tabs.stop(tab);
    assert!(effects.contains(&Effect::Stop(session)));
    assert!(effects.contains(&Effect::ClipGone(session)));
    assert_eq!(status_of(&tabs, "a@x"), Status::Stopped);
    assert_eq!(
        tabs.connected(session, at(0)),
        Vec::new(),
        "it connects too late"
    );
}

#[test]
fn stopping_the_shown_tab_shows_the_nearest_running_tab_right_first() {
    let mut tabs = three();
    let (a, b) = (session_of(&tabs, "a@x"), session_of(&tabs, "b@x"));
    let effects = tabs.stop(tab_of(&tabs, "a@x"));
    assert_eq!(
        effects,
        vec![
            Effect::InputTo(Some(b)),
            Effect::ReleaseInput(a),
            Effect::ClipRevoke(a),
            Effect::ClipCancel(a),
            Effect::ClipOffer(b),
            Effect::Present(b),
            Effect::ClipGone(a),
            Effect::Stop(a),
            Effect::Persist,
        ]
    );
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "b@x")));
}

#[test]
fn the_neighbour_rule_skips_tabs_with_no_session_and_then_goes_left() {
    let mut tabs = three();
    let (b, c) = (tab_of(&tabs, "b@x"), tab_of(&tabs, "c@x"));
    tabs.click(c);
    tabs.stop(b);
    tabs.stop(c);
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "a@x")));
    let effects = tabs.stop(tab_of(&tabs, "a@x"));
    assert_eq!(tabs.shown(), None);
    let a = SessionId::from_raw(0);
    assert_eq!(
        effects,
        vec![
            Effect::InputTo(None),
            Effect::ReleaseInput(a),
            Effect::ClipRevoke(a),
            Effect::ClipCancel(a),
            Effect::PresentNothing,
            Effect::ClipGone(a),
            Effect::Stop(a),
            Effect::Persist,
        ]
    );
}

#[test]
fn right_is_preferred_even_when_the_left_is_closer_to_a_gap() {
    let mut tabs = three();
    let b = tab_of(&tabs, "b@x");
    tabs.click(b);
    tabs.stop(b);
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "c@x")), "right of b first");
}

#[test]
fn stopping_a_background_tab_leaves_the_shown_one_alone() {
    let mut tabs = three();
    let c = session_of(&tabs, "c@x");
    let effects = tabs.stop(tab_of(&tabs, "c@x"));
    assert_eq!(
        effects,
        vec![Effect::ClipGone(c), Effect::Stop(c), Effect::Persist]
    );
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "a@x")));
}

#[test]
fn a_connect_is_reported_once_and_records_a_host_the_user_started() {
    let mut tabs = Tabs::new();
    let session = started(&tabs.open(&host("a@x")));
    let first = tabs.connected(session, at(0));
    assert_eq!(
        first,
        vec![
            Effect::RecordHost(host("a@x")),
            Effect::Persist,
            Effect::ClipOffer(session)
        ]
    );
    assert_eq!(tabs.connected(session, at(0)), Vec::new(), "idempotent");
    assert_eq!(status_of(&tabs, "a@x"), Status::Streaming);
}

#[test]
fn a_hidden_session_connects_without_a_clipboard_offer() {
    let mut tabs = three();
    let effects = tabs.open(&host("d@x"));
    let d = started(&effects);
    let b = tab_of(&tabs, "a@x");
    tabs.click(b);
    assert!(
        tabs.connected(d, at(0))
            .iter()
            .all(|e| !matches!(e, Effect::ClipOffer(_)))
    );
}

#[test]
fn a_restored_session_is_not_recorded_and_a_second_start_by_click_is() {
    let mut saved = TabSet::default();
    saved.open_machine(&host("a@x"));
    let (mut tabs, effects) = Tabs::start_up(&saved, &[]);
    let session = started(&effects);
    assert!(matches!(
        effects.iter().find(|e| matches!(e, Effect::Start { .. })),
        Some(Effect::Start {
            cause: Cause::Restore,
            ..
        })
    ));
    let on_connect = tabs.connected(session, at(0));
    assert!(
        !on_connect
            .iter()
            .any(|e| matches!(e, Effect::RecordHost(_)))
    );
    let tab = tab_of(&tabs, "a@x");
    tabs.stop(tab);
    tabs.closed(session);
    let again = started(&tabs.click(tab));
    assert!(
        tabs.connected(again, at(0))
            .contains(&Effect::RecordHost(host("a@x")))
    );
}

#[test]
fn a_session_stopped_before_it_connects_records_nothing() {
    let mut tabs = Tabs::new();
    let session = started(&tabs.open(&host("a@x")));
    tabs.stop(tab_of(&tabs, "a@x"));
    assert_eq!(tabs.connected(session, at(0)), Vec::new());
    assert_eq!(
        tabs.tab_set().machines().len(),
        0,
        "never connected: not remembered"
    );
}

#[test]
fn an_ended_shown_tab_stays_shown_and_waits_to_reconnect() {
    let mut tabs = three();
    let a = session_of(&tabs, "a@x");
    let effects = tabs.ended(a, End::Error("connection lost".into()), at(0));
    assert_eq!(
        effects,
        vec![
            Effect::InputTo(None),
            Effect::PresentNothing,
            Effect::ClipGone(a),
            Effect::Stop(a)
        ]
    );
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "a@x")));
    assert_eq!(
        status_of(&tabs, "a@x"),
        Status::Reconnecting {
            attempt: 1,
            of: 5,
            why: "connection lost".into(),
            at: Some(at(1_500)),
        },
        "a lost link is retried, not given up"
    );
}

#[test]
fn an_ended_background_tab_only_cleans_up() {
    let mut tabs = three();
    let c = session_of(&tabs, "c@x");
    assert_eq!(
        tabs.ended(c, End::Closed, at(0)),
        vec![Effect::ClipGone(c), Effect::Stop(c)]
    );
    assert!(matches!(
        status_of(&tabs, "c@x"),
        Status::Reconnecting { attempt: 1, .. }
    ));
}

#[test]
fn shown_tab_giving_up_emits_leave_fullscreen() {
    for why in [
        End::EndedByHost,
        End::Incompatible,
        End::Ssh(SshFailure::KeyRefused),
    ] {
        let mut tabs = three();
        let a = session_of(&tabs, "a@x");
        let effects = tabs.ended(a, why.clone(), at(0));
        assert_eq!(
            effects,
            vec![
                Effect::InputTo(None),
                Effect::PresentNothing,
                Effect::LeaveFullscreen,
                Effect::ClipGone(a),
                Effect::Stop(a),
            ],
            "{why:?} should leave fullscreen for the shown tab"
        );
        assert!(matches!(status_of(&tabs, "a@x"), Status::GaveUp(_)));
    }

    let policy = crate::reconnect::Policy {
        first_delay: Duration::from_millis(10),
        max_delay: Duration::from_millis(20),
        max_retries: 2,
        stable_after: Duration::from_secs(1),
    };
    let mut tabs = Tabs::new().with_policy(policy);
    let mut session = started(&tabs.open(&host("a@x")));
    tabs.connected(session, at(0));
    let mut now = 0;
    for wait in [10, 20] {
        let effects = tabs.ended(session, End::Error("lost".into()), at(now));
        assert!(
            !effects.contains(&Effect::LeaveFullscreen),
            "retryable drop stays fullscreen: {effects:?}"
        );
        now += wait;
        session = retry_started(&tabs.due(at(now))).expect("a retry");
    }
    let final_effects = tabs.ended(session, End::Error("lost".into()), at(now));
    assert_eq!(
        final_effects,
        vec![
            Effect::InputTo(None),
            Effect::PresentNothing,
            Effect::LeaveFullscreen,
            Effect::ClipGone(session),
            Effect::Stop(session),
        ],
        "exhausted retries leave fullscreen for the shown tab"
    );
    assert!(matches!(status_of(&tabs, "a@x"), Status::GaveUp(_)));
}

#[test]
fn hidden_tab_giving_up_does_not_emit_leave_fullscreen() {
    for why in [
        End::EndedByHost,
        End::Incompatible,
        End::Ssh(SshFailure::KeyRefused),
    ] {
        let mut tabs = three();
        let c = session_of(&tabs, "c@x");
        let effects = tabs.ended(c, why.clone(), at(0));
        assert_eq!(
            effects,
            vec![Effect::ClipGone(c), Effect::Stop(c)],
            "{why:?} on a hidden tab must not leave fullscreen"
        );
        assert!(matches!(status_of(&tabs, "c@x"), Status::GaveUp(_)));
    }

    let policy = crate::reconnect::Policy {
        first_delay: Duration::from_millis(10),
        max_delay: Duration::from_millis(20),
        max_retries: 1,
        stable_after: Duration::from_secs(1),
    };
    let mut tabs = Tabs::new().with_policy(policy);
    let a = started(&tabs.open(&host("a@x")));
    tabs.connected(a, at(0));
    let mut c = started(&tabs.open(&host("c@x")));
    tabs.connected(c, at(0));
    tabs.click(tab_of(&tabs, "a@x"));

    let first = tabs.ended(c, End::Error("lost".into()), at(0));
    assert!(!first.contains(&Effect::LeaveFullscreen));
    c = retry_started(&tabs.due(at(10))).expect("a retry");
    let final_effects = tabs.ended(c, End::Error("lost".into()), at(10));
    assert_eq!(final_effects, vec![Effect::ClipGone(c), Effect::Stop(c)]);
    assert!(matches!(status_of(&tabs, "c@x"), Status::GaveUp(_)));
}

#[test]
fn the_host_ending_the_session_stops_the_tab_until_the_user_asks() {
    use super::DISCONNECTED_BY_HOST;
    let mut tabs = three();
    let id = tab_of(&tabs, "c@x");
    let old = session_of(&tabs, "c@x");
    tabs.ended(old, End::EndedByHost, at(0));
    assert_eq!(
        status_of(&tabs, "c@x"),
        Status::GaveUp(DISCONNECTED_BY_HOST.to_owned())
    );
    assert_eq!(tabs.next_due(), None, "no retry is scheduled");
    assert_eq!(
        super::window_title(Some("c@x"), Some(&status_of(&tabs, "c@x")), false),
        format!("c@x \u{2014} gliff - session ended ({DISCONNECTED_BY_HOST})"),
        "the machine stays in front of the ended text"
    );
    let view = tabs.tab(id).expect("the tab");
    assert_eq!(view.failure(), None, "this is not an ssh failure panel");

    let clicked = started(&tabs.click(id));
    assert_ne!(clicked, old, "a click starts the tab again");
    tabs.ended(clicked, End::EndedByHost, at(0));
    assert_eq!(tabs.next_due(), None);
    let reconnected = started(&tabs.reconnect(id));
    assert_ne!(reconnected, clicked, "Reconnect starts the tab again");
    assert_eq!(status_of(&tabs, "c@x"), Status::Connecting);
}

#[test]
fn an_incompatible_server_says_to_update() {
    let mut tabs = three();
    let c = session_of(&tabs, "c@x");
    tabs.ended(c, End::Incompatible, at(0));
    let Status::GaveUp(text) = status_of(&tabs, "c@x") else {
        panic!("gave up");
    };
    assert!(text.contains("different protocol"), "{text}");
    assert!(text.contains(" x"), "names the machine: {text}");
}

#[test]
fn an_ssh_failure_says_what_went_wrong_and_names_the_machine() {
    let mut tabs = three();
    let c = session_of(&tabs, "c@x");
    tabs.ended(c, End::Ssh(SshFailure::KeyRefused), at(0));
    let Status::GaveUp(text) = status_of(&tabs, "c@x") else {
        panic!("gave up");
    };
    assert_eq!(text, "x did not accept a key from this computer");
    let view = tabs.tab(tab_of(&tabs, "c@x")).expect("the tab");
    assert_eq!(view.failure(), Some(&SshFailure::KeyRefused));
}

#[test]
fn a_later_plain_error_does_not_keep_the_old_ssh_failure() {
    let mut tabs = three();
    let id = tab_of(&tabs, "c@x");
    let old = session_of(&tabs, "c@x");
    tabs.ended(old, End::Ssh(SshFailure::Refused), at(0));
    let effects = tabs.click(id);
    tabs.ended(started(&effects), End::Error("link lost".into()), at(0));
    let view = tabs.tab(id).expect("the tab");
    assert_eq!(view.failure(), None);
}

fn gave_up_with(failure: SshFailure) -> (Tabs, TabId, SessionId) {
    let policy = crate::reconnect::Policy {
        first_delay: Duration::from_millis(10),
        max_delay: Duration::from_millis(20),
        max_retries: 0,
        stable_after: Duration::from_secs(1),
    };
    let mut tabs = Tabs::new().with_policy(policy);
    let session = started(&tabs.open(&host("n@x")));
    tabs.connected(session, at(0));
    tabs.ended(session, End::Ssh(failure), at(0));
    assert!(matches!(status_of(&tabs, "n@x"), Status::GaveUp(_)));
    let id = tab_of(&tabs, "n@x");
    (tabs, id, session)
}

#[test]
fn a_click_retries_a_tab_that_gave_up_on_the_network() {
    for failure in [
        SshFailure::Refused,
        SshFailure::Unreachable,
        SshFailure::NameNotFound,
    ] {
        let (mut tabs, id, old) = gave_up_with(failure.clone());
        let new = started(&tabs.click(id));
        assert_ne!(new, old, "{failure:?}");
        assert_eq!(status_of(&tabs, "n@x"), Status::Connecting, "{failure:?}");
    }
}

#[test]
fn a_click_on_a_tab_that_needs_the_person_only_selects_it() {
    let failures = [
        SshFailure::ClientMissing,
        SshFailure::HostUnknown,
        SshFailure::HostKeyChanged,
        SshFailure::KeyRefused,
        SshFailure::KeyFilePermissions,
        SshFailure::TooManyKeys,
        SshFailure::ServerMissing,
        SshFailure::ProtocolMismatch,
    ];
    for failure in failures {
        let mut tabs = three();
        let c = tab_of(&tabs, "c@x");
        let session = session_of(&tabs, "c@x");
        tabs.ended(session, End::Ssh(failure.clone()), at(0));
        let effects = tabs.click(c);
        assert!(
            !effects.iter().any(|e| matches!(e, Effect::Start { .. })),
            "{failure:?} must not start ssh again: {effects:?}"
        );
        assert_eq!(tabs.shown(), Some(c), "{failure:?} selects the tab");
        assert!(effects.contains(&Effect::PresentNothing), "{failure:?}");
        assert!(matches!(status_of(&tabs, "c@x"), Status::GaveUp(_)));
        assert_eq!(
            tabs.tab(c).and_then(|t| t.failure().cloned()),
            Some(failure.clone()),
            "the explanation is kept"
        );
    }
}

#[test]
fn a_chord_onto_a_tab_that_needs_the_person_only_selects_it() {
    let mut tabs = three();
    let session = session_of(&tabs, "c@x");
    tabs.ended(session, End::Ssh(SshFailure::KeyRefused), at(0));
    let effects = tabs.switch(SwitchTo::Position(3));
    assert!(!effects.iter().any(|e| matches!(e, Effect::Start { .. })));
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "c@x")));
}

#[test]
fn a_tab_that_failed_for_a_key_is_started_by_reconnect() {
    let mut tabs = three();
    let c = tab_of(&tabs, "c@x");
    let old = session_of(&tabs, "c@x");
    tabs.ended(old, End::Ssh(SshFailure::KeyRefused), at(0));
    let effects = tabs.reconnect(c);
    let new = started(&effects);
    assert_ne!(new, old);
    assert_eq!(status_of(&tabs, "c@x"), Status::Connecting);
    assert_eq!(tabs.shown(), Some(c), "the tab is shown");
    assert_eq!(tabs.tab(c).and_then(|t| t.failure().cloned()), None);
    assert!(effects.contains(&Effect::Persist));
}

#[test]
fn reconnect_on_a_waiting_tab_starts_now_and_resets_the_count() {
    let mut tabs = three();
    let c = tab_of(&tabs, "c@x");
    let s1 = session_of(&tabs, "c@x");
    tabs.ended(s1, End::Error("lost".into()), at(0));
    let s2 = retry_started(&tabs.due(at(1_500))).expect("a retry");
    tabs.ended(s2, End::Error("lost".into()), at(1_500));
    assert_eq!(tabs.tab(c).map(|t| t.retries()), Some(2));
    let now = started(&tabs.reconnect(c));
    assert_eq!(tabs.next_due(), None);
    tabs.ended(now, End::Error("lost".into()), at(2_000));
    assert_eq!(
        tabs.tab(c).map(|t| t.retries()),
        Some(1),
        "counted from one"
    );
}

#[test]
fn reconnect_on_an_unknown_tab_does_nothing() {
    let mut tabs = three();
    assert_eq!(tabs.reconnect(TabId(999)), Vec::new());
}

#[test]
fn reconnect_on_a_running_tab_stops_it_and_restarts_after_close() {
    let mut tabs = three();
    let a = tab_of(&tabs, "a@x");
    let old = session_of(&tabs, "a@x");
    assert_eq!(tabs.shown(), Some(a));

    let effects = tabs.reconnect(a);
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
    assert_eq!(tabs.shown(), Some(a), "the tab stays shown");
    assert_eq!(tabs.tab(a).and_then(|t| t.session()), None);
    assert_eq!(status_of(&tabs, "a@x"), Status::Connecting);
    assert!(tabs.tab_set().open().iter().any(|h| h.same(&host("a@x"))));
    assert_eq!(tabs.tab_set().shown().map(HostTarget::as_str), Some("a@x"));

    tabs.closed(SessionId::from_raw(4000));
    assert_eq!(
        tabs.tab(a).and_then(|t| t.session()),
        None,
        "an unrelated session id must not trigger the restart"
    );

    let restart = tabs.closed(old);
    let new = started(&restart);
    assert_ne!(new, old);
    assert_eq!(
        restart,
        vec![
            Effect::Start {
                tab: a,
                session: new,
                target: host("a@x"),
                cause: Cause::User,
            },
            Effect::InputTo(Some(new)),
            Effect::Present(new),
        ]
    );
    assert_eq!(status_of(&tabs, "a@x"), Status::Connecting);
    assert_eq!(tabs.shown(), Some(a));
}

#[test]
fn reconnect_on_a_connecting_tab_stops_it_and_restarts_after_close() {
    let mut tabs = Tabs::new();
    let old = started(&tabs.open(&host("a@x")));
    let a = tab_of(&tabs, "a@x");
    assert_eq!(status_of(&tabs, "a@x"), Status::Connecting);

    let effects = tabs.reconnect(a);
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
    assert_eq!(tabs.shown(), Some(a));
    assert_eq!(tabs.tab(a).and_then(|t| t.session()), None);

    tabs.closed(old);
    let new = session_of(&tabs, "a@x");
    assert_ne!(new, old);
    assert_eq!(status_of(&tabs, "a@x"), Status::Connecting);
    assert_eq!(tabs.shown(), Some(a));
}

#[test]
fn reconnect_twice_before_close_starts_one_replacement_session() {
    let mut tabs = three();
    let a = tab_of(&tabs, "a@x");
    let old = session_of(&tabs, "a@x");

    let first = tabs.reconnect(a);
    assert!(first.contains(&Effect::Stop(old)));
    let second = tabs.reconnect(a);
    assert_eq!(
        second,
        Vec::new(),
        "a second click while closing is a no-op"
    );

    tabs.closed(old);
    let new = session_of(&tabs, "a@x");
    assert_ne!(new, old);
    assert_eq!(tabs.shown(), Some(a));

    tabs.closed(old);
    assert_eq!(
        session_of(&tabs, "a@x"),
        new,
        "a repeated close notification starts no second session"
    );
}

#[test]
fn reconnect_on_a_stopped_tab_starts_immediately() {
    let mut tabs = three();
    let c = tab_of(&tabs, "c@x");
    let old = session_of(&tabs, "c@x");
    tabs.stop(c);
    tabs.closed(old);
    assert_eq!(status_of(&tabs, "c@x"), Status::Stopped);

    let effects = tabs.reconnect(c);
    let new = started(&effects);
    assert_ne!(new, old);
    assert_eq!(status_of(&tabs, "c@x"), Status::Connecting);
    assert_eq!(tabs.shown(), Some(c));
    assert!(effects.contains(&Effect::Persist));
}

#[test]
fn closing_a_tab_while_restart_is_pending_cancels_the_restart() {
    let mut tabs = three();
    let a = tab_of(&tabs, "a@x");
    let b = tab_of(&tabs, "b@x");
    let old_a = session_of(&tabs, "a@x");
    tabs.reconnect(a);
    tabs.stop(a);
    assert_eq!(tabs.shown(), Some(b));
    assert_eq!(tabs.closed(old_a), Vec::new());
    assert_eq!(tabs.tab(a).and_then(|t| t.session()), None);
    assert_eq!(status_of(&tabs, "a@x"), Status::Stopped);

    let old_b = session_of(&tabs, "b@x");
    tabs.reconnect(b);
    tabs.forget(b);
    assert_eq!(tabs.closed(old_b), Vec::new());
    assert!(tabs.tab(b).is_none());

    let c = tab_of(&tabs, "c@x");
    let old_c = session_of(&tabs, "c@x");
    tabs.reconnect(c);
    tabs.on_window_close();
    assert_eq!(tabs.closed(old_c), Vec::new());
    assert_eq!(tabs.tab(c).and_then(|t| t.session()), None);
}

#[test]
fn switching_tabs_while_restart_is_pending_keeps_the_active_tab() {
    let mut tabs = three();
    let a = tab_of(&tabs, "a@x");
    let b = tab_of(&tabs, "b@x");
    let old_a = session_of(&tabs, "a@x");
    let b_session = session_of(&tabs, "b@x");

    tabs.reconnect(a);
    tabs.click(b);
    assert_eq!(tabs.shown(), Some(b));
    assert_eq!(tabs.shown_session(), Some(b_session));

    let restart = tabs.closed(old_a);
    let new_a = started(&restart);
    assert_ne!(new_a, old_a);
    assert_eq!(
        restart,
        vec![Effect::Start {
            tab: a,
            session: new_a,
            target: host("a@x"),
            cause: Cause::User,
        }]
    );
    assert_eq!(tabs.shown(), Some(b), "must not steal focus from b");
    assert_eq!(tabs.shown_session(), Some(b_session));
}

#[test]
fn reconnect_on_a_background_running_tab_keeps_the_shown_tab() {
    let mut tabs = three();
    let a = tab_of(&tabs, "a@x");
    let b = tab_of(&tabs, "b@x");
    let a_session = session_of(&tabs, "a@x");
    let old_b = session_of(&tabs, "b@x");

    let effects = tabs.reconnect(b);
    assert_eq!(effects, vec![Effect::ClipGone(old_b), Effect::Stop(old_b)]);
    assert_eq!(tabs.shown(), Some(a));
    assert_eq!(tabs.shown_session(), Some(a_session));

    let restart = tabs.closed(old_b);
    let new_b = started(&restart);
    assert_ne!(new_b, old_b);
    assert_eq!(
        restart,
        vec![Effect::Start {
            tab: b,
            session: new_b,
            target: host("b@x"),
            cause: Cause::User,
        }]
    );
    assert_eq!(tabs.shown(), Some(a));
    assert_eq!(tabs.shown_session(), Some(a_session));
}

#[test]
fn reconnect_on_a_retrying_tab_with_active_attempt_resets_backoff_and_restarts() {
    let mut tabs = three();
    let c = tab_of(&tabs, "c@x");
    let s1 = session_of(&tabs, "c@x");
    tabs.ended(s1, End::Error("lost".into()), at(0));
    let s2 = retry_started(&tabs.due(at(1_500))).expect("a retry");
    tabs.ended(s2, End::Error("lost".into()), at(1_500));
    let s3 = retry_started(&tabs.due(at(4_500))).expect("second retry");
    assert_eq!(tabs.tab(c).map(|t| t.retries()), Some(2));
    assert_eq!(tabs.tab(c).and_then(|t| t.session()), Some(s3));

    let effects = tabs.reconnect(c);
    assert_eq!(effects, vec![Effect::ClipGone(s3), Effect::Stop(s3)]);
    assert_eq!(status_of(&tabs, "c@x"), Status::Connecting);
    assert_eq!(tabs.tab(c).map(|t| t.retries()), Some(0));

    tabs.closed(s3);
    let fresh = session_of(&tabs, "c@x");
    assert_ne!(fresh, s3);
    tabs.ended(fresh, End::Error("lost".into()), at(5_000));
    assert_eq!(tabs.tab(c).map(|t| t.retries()), Some(1));
}

#[test]
fn retrying_the_shown_tab_that_gave_up_releases_nothing() {
    let mut tabs = three();
    let a = session_of(&tabs, "a@x");
    tabs.ended(a, End::Closed, at(0));
    let effects = tabs.click(tab_of(&tabs, "a@x"));
    let new = started(&effects);
    assert_eq!(
        effects[1..],
        [
            Effect::InputTo(Some(new)),
            Effect::Present(new),
            Effect::Persist
        ]
    );
}

#[test]
fn forgetting_a_tab_removes_it_and_a_running_one_is_stopped_first() {
    let mut tabs = three();
    let (a, b) = (session_of(&tabs, "a@x"), session_of(&tabs, "b@x"));
    let effects = tabs.forget(tab_of(&tabs, "a@x"));
    assert!(effects.contains(&Effect::Stop(a)));
    assert_eq!(tabs.len(), 2);
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "b@x")));
    assert_eq!(tabs.shown_session(), Some(b));
    assert_eq!(tabs.forget(TabId(999)), Vec::new());
}

#[test]
fn forgetting_the_shown_tab_with_no_session_shows_the_nearest_running_tab() {
    let mut tabs = three();
    let a = session_of(&tabs, "a@x");
    tabs.ended(a, End::Closed, at(0));
    let effects = tabs.forget(tab_of(&tabs, "a@x"));
    let b = session_of(&tabs, "b@x");
    assert_eq!(effects[0], Effect::InputTo(Some(b)));
    assert_eq!(tabs.shown_session(), Some(b));
}

#[test]
fn forgetting_the_last_tab_leaves_nothing_shown() {
    let mut tabs = Tabs::new();
    let session = started(&tabs.open(&host("a@x")));
    tabs.connected(session, at(0));
    let effects = tabs.forget(tab_of(&tabs, "a@x"));
    assert!(tabs.is_empty());
    assert_eq!(tabs.shown(), None);
    assert!(effects.contains(&Effect::PresentNothing));
    assert!(tabs.tab_set().machines().is_empty());
}

#[test]
fn chords_move_next_previous_and_by_position() {
    let mut tabs = three();
    let name_of = |tabs: &Tabs| {
        tabs.tab(tabs.shown().expect("shown"))
            .map(|tab| tab.target().as_str().to_owned())
            .expect("tab")
    };
    tabs.switch(SwitchTo::Next);
    assert_eq!(name_of(&tabs), "b@x");
    tabs.switch(SwitchTo::Next);
    tabs.switch(SwitchTo::Next);
    assert_eq!(name_of(&tabs), "a@x", "wraps to the first");
    tabs.switch(SwitchTo::Previous);
    assert_eq!(name_of(&tabs), "c@x", "wraps to the last");
    tabs.switch(SwitchTo::Position(2));
    assert_eq!(name_of(&tabs), "b@x");
    assert_eq!(
        tabs.switch(SwitchTo::Position(4)),
        Vec::new(),
        "past the last"
    );
    assert_eq!(tabs.switch(SwitchTo::Position(0)), Vec::new());
    assert_eq!(name_of(&tabs), "b@x");
}

#[test]
fn a_chord_that_lands_on_a_stopped_tab_starts_it_like_a_click() {
    let mut tabs = three();
    let b = tab_of(&tabs, "b@x");
    let old = session_of(&tabs, "b@x");
    tabs.stop(b);
    tabs.closed(old);
    let effects = tabs.switch(SwitchTo::Next);
    assert!(effects.iter().any(|e| matches!(e, Effect::Start { .. })));
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "b@x")));
}

#[test]
fn chords_do_nothing_with_no_tabs() {
    let mut tabs = Tabs::new();
    for to in [SwitchTo::Next, SwitchTo::Previous, SwitchTo::Position(1)] {
        assert_eq!(tabs.switch(to), Vec::new());
    }
}

#[test]
fn next_with_nothing_shown_picks_the_first_and_previous_the_last() {
    let mut tabs = three();
    tabs.stop(tab_of(&tabs, "a@x"));
    tabs.stop(tab_of(&tabs, "b@x"));
    tabs.stop(tab_of(&tabs, "c@x"));
    assert_eq!(tabs.shown(), None);
    tabs.switch(SwitchTo::Previous);
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "c@x")));
}

#[test]
fn moving_a_tab_reorders_and_saves() {
    let mut tabs = three();
    let (a, c) = (tab_of(&tabs, "a@x"), tab_of(&tabs, "c@x"));
    let order = |tabs: &Tabs| -> Vec<String> {
        tabs.iter()
            .map(|t| t.target().as_str().to_owned())
            .collect()
    };
    assert_eq!(tabs.move_tab(c, Some(a)), vec![Effect::Persist]);
    assert_eq!(order(&tabs), ["c@x", "a@x", "b@x"]);
    tabs.move_tab(c, None);
    assert_eq!(order(&tabs), ["a@x", "b@x", "c@x"]);
    tabs.move_tab(a, Some(c));
    assert_eq!(order(&tabs), ["b@x", "a@x", "c@x"]);
    assert_eq!(tabs.move_tab(a, Some(a)), Vec::new());
    assert_eq!(tabs.move_tab(a, Some(TabId(77))), Vec::new());
    assert_eq!(tabs.move_tab(TabId(77), None), Vec::new());
    assert_eq!(tabs.shown(), Some(a), "moving keeps the selection");
}

#[test]
fn the_tab_set_holds_what_connected_and_what_was_not_stopped_by_hand() {
    let mut tabs = three();
    tabs.open(&host("never@x"));
    tabs.click(tab_of(&tabs, "b@x"));
    tabs.stop(tab_of(&tabs, "c@x"));
    let set = tabs.tab_set();
    let names = |list: &[HostTarget]| {
        list.iter()
            .map(|h| h.as_str().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(set.machines()), ["a@x", "b@x", "c@x"]);
    assert_eq!(names(set.open()), ["a@x", "b@x"]);
    assert_eq!(set.shown().map(HostTarget::as_str), Some("b@x"));
}

#[test]
fn a_tab_that_gave_up_stays_open_for_the_next_start() {
    let mut tabs = three();
    let c = session_of(&tabs, "c@x");
    tabs.ended(c, End::Ssh(SshFailure::KeyRefused), at(0));
    assert!(matches!(status_of(&tabs, "c@x"), Status::GaveUp(_)));
    assert!(tabs.tab_set().open().iter().any(|h| h.same(&host("c@x"))));
}

#[test]
fn bare_start_reconnects_the_open_machines_and_leaves_the_rest_idle() {
    let mut saved = TabSet::default();
    for name in ["a@x", "b@x", "c@x", "d@x"] {
        saved.remember(host(name));
    }
    saved.open_machine(&host("b@x"));
    saved.open_machine(&host("c@x"));
    saved.set_shown(&host("c@x"));
    let (tabs, effects) = Tabs::start_up(&saved, &[]);
    assert_eq!(tabs.len(), 4);
    let starts: Vec<_> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::Start { target, cause, .. } => Some((target.as_str().to_owned(), *cause)),
            _ => None,
        })
        .collect();
    assert_eq!(
        starts,
        [
            ("b@x".to_owned(), Cause::Restore),
            ("c@x".to_owned(), Cause::Restore)
        ]
    );
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "c@x")));
    assert_eq!(status_of(&tabs, "a@x"), Status::Stopped);
    assert_eq!(status_of(&tabs, "d@x"), Status::Stopped);
    assert_eq!(
        tabs.tab_set(),
        saved,
        "restoring changes nothing in the file"
    );
}

#[test]
fn bare_start_with_nothing_shown_in_the_file_shows_the_first_open_machine() {
    let mut saved = TabSet::default();
    saved.remember(host("a@x"));
    saved.open_machine(&host("b@x"));
    saved.open_machine(&host("c@x"));
    let (tabs, _) = Tabs::start_up(&saved, &[]);
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "b@x")));
}

#[test]
fn bare_start_with_no_file_has_no_tabs_and_shows_nothing() {
    let (tabs, effects) = Tabs::start_up(&TabSet::default(), &[]);
    assert!(tabs.is_empty());
    assert_eq!(effects, Vec::new());
}

#[test]
fn command_line_targets_open_after_the_restored_ones_and_the_first_is_shown() {
    let mut saved = TabSet::default();
    saved.open_machine(&host("old@x"));
    saved.set_shown(&host("old@x"));
    let targets = [host("one@x"), host("two@x"), host("old@X")];
    let (tabs, effects) = Tabs::start_up(&saved, &targets);
    let order: Vec<_> = tabs
        .iter()
        .map(|t| t.target().as_str().to_owned())
        .collect();
    assert_eq!(
        order,
        ["old@x", "one@x", "two@x"],
        "a repeat is the same tab"
    );
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "one@x")));
    let starts = effects
        .iter()
        .filter(|e| matches!(e, Effect::Start { .. }))
        .count();
    assert_eq!(starts, 3, "old, one and two each start once");
    for name in ["old@x", "one@x", "two@x"] {
        assert_eq!(status_of(&tabs, name), Status::Connecting);
    }
    let one = session_of(&tabs, "one@x");
    assert_eq!(
        effects.iter().rfind(|e| matches!(e, Effect::InputTo(_))),
        Some(&Effect::InputTo(Some(one)))
    );
}

#[test]
fn a_command_line_target_that_is_a_restored_tab_is_shown_without_a_second_start() {
    let mut saved = TabSet::default();
    saved.open_machine(&host("a@x"));
    saved.open_machine(&host("b@x"));
    saved.set_shown(&host("a@x"));
    let (tabs, effects) = Tabs::start_up(&saved, &[host("b@x")]);
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "b@x")));
    let starts = effects
        .iter()
        .filter(|e| matches!(e, Effect::Start { .. }))
        .count();
    assert_eq!(starts, 2);
}

#[test]
fn a_stopped_machine_named_on_the_command_line_starts_as_the_user() {
    let mut saved = TabSet::default();
    saved.remember(host("a@x"));
    let (tabs, effects) = Tabs::start_up(&saved, &[host("a@x")]);
    assert!(matches!(
        effects.iter().find(|e| matches!(e, Effect::Start { .. })),
        Some(Effect::Start {
            cause: Cause::User,
            ..
        })
    ));
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "a@x")));
}

#[test]
fn the_title_names_a_resync_only_for_a_live_shown_session() {
    assert_eq!(
        super::window_title(None, Some(&Status::Streaming), false),
        "gliff"
    );
    assert_eq!(
        super::window_title(None, Some(&Status::Streaming), true),
        "gliff - re-syncing the display"
    );
    assert_eq!(
        super::window_title(Some("one@lab"), Some(&Status::Streaming), true),
        machine_title("one@lab", "gliff - re-syncing the display")
    );
    assert_eq!(super::window_title(None, None, true), "gliff");
}

#[test]
fn an_ended_tab_says_why_even_if_it_was_re_syncing() {
    let gave_up = Status::GaveUp("the server closed the connection".to_owned());
    assert_eq!(
        super::window_title(None, Some(&gave_up), true),
        "gliff - session ended (the server closed the connection)"
    );
    assert_eq!(
        super::window_title(Some("one@lab"), Some(&gave_up), true),
        machine_title(
            "one@lab",
            "gliff - session ended (the server closed the connection)"
        ),
        "the machine stays first, and the ended text wins over a re-sync"
    );
}

fn retry_started(effects: &[Effect]) -> Option<SessionId> {
    effects.iter().find_map(|effect| match effect {
        Effect::Start {
            session,
            cause: Cause::Retry,
            ..
        } => Some(*session),
        _ => None,
    })
}

fn reconnecting(attempt: u8, why: &str, at: Option<Instant>) -> Status {
    Status::Reconnecting {
        attempt,
        of: 5,
        why: why.to_owned(),
        at,
    }
}

#[test]
fn a_lost_link_waits_then_retries_with_a_growing_delay() {
    let mut tabs = three();
    let mut session = session_of(&tabs, "c@x");
    let mut now = 0;
    for (attempt, wait) in [(1, 1_500), (2, 3_000), (3, 6_000)] {
        tabs.ended(session, End::Error("lost".into()), at(now));
        assert_eq!(
            status_of(&tabs, "c@x"),
            reconnecting(attempt, "lost", Some(at(now + wait)))
        );
        assert_eq!(tabs.next_due(), Some(at(now + wait)));
        assert!(
            tabs.due(at(now + wait - 1)).is_empty(),
            "not before its time"
        );
        now += wait;
        session = retry_started(&tabs.due(at(now))).expect("a retry starts");
        assert_eq!(
            status_of(&tabs, "c@x"),
            reconnecting(attempt, "lost", None),
            "the attempt shows while it runs"
        );
        assert_eq!(tabs.next_due(), None, "one retry at a time");
        assert!(tabs.due(at(now)).is_empty(), "asking again starts nothing");
    }
}

#[test]
fn a_hidden_tab_retries_without_touching_the_route_or_the_picture() {
    let mut tabs = three();
    let c = session_of(&tabs, "c@x");
    tabs.ended(c, End::Error("lost".into()), at(0));
    let effects = tabs.due(at(1_500));
    let tab = tab_of(&tabs, "c@x");
    assert_eq!(
        effects,
        vec![Effect::Start {
            tab,
            session: retry_started(&effects).expect("a retry"),
            target: host("c@x"),
            cause: Cause::Retry
        }]
    );
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "a@x")));
}

#[test]
fn the_shown_tab_takes_the_route_and_the_picture_back_when_it_retries() {
    let mut tabs = three();
    let a = session_of(&tabs, "a@x");
    tabs.ended(a, End::Error("lost".into()), at(0));
    let effects = tabs.due(at(1_500));
    let new = retry_started(&effects).expect("a retry");
    assert!(effects.contains(&Effect::InputTo(Some(new))));
    assert!(effects.contains(&Effect::Present(new)));
    assert_eq!(tabs.shown(), Some(tab_of(&tabs, "a@x")));
}

#[test]
fn the_earliest_waiting_tab_sets_the_wake_up_time() {
    let mut tabs = three();
    let (b, c) = (session_of(&tabs, "b@x"), session_of(&tabs, "c@x"));
    assert_eq!(tabs.next_due(), None);
    tabs.ended(c, End::Error("lost".into()), at(1_000));
    tabs.ended(b, End::Error("lost".into()), at(2_000));
    assert_eq!(tabs.next_due(), Some(at(2_500)));
    let started = tabs.due(at(3_500));
    assert_eq!(started.len(), 2, "both are due by then");
}

#[test]
fn a_failure_the_person_must_fix_is_not_retried() {
    for failure in [
        SshFailure::KeyRefused,
        SshFailure::HostKeyChanged,
        SshFailure::HostUnknown,
        SshFailure::ServerMissing,
        SshFailure::ClientMissing,
    ] {
        let mut tabs = three();
        let c = session_of(&tabs, "c@x");
        tabs.ended(c, End::Ssh(failure.clone()), at(0));
        assert!(
            matches!(status_of(&tabs, "c@x"), Status::GaveUp(_)),
            "{failure:?}"
        );
        assert_eq!(tabs.next_due(), None, "{failure:?}");
        assert!(tabs.due(at(3_600_000)).is_empty(), "{failure:?}");
    }
}

#[test]
fn a_machine_that_is_down_is_retried() {
    for failure in [SshFailure::Refused, SshFailure::Unreachable] {
        let mut tabs = three();
        let c = session_of(&tabs, "c@x");
        tabs.ended(c, End::Ssh(failure.clone()), at(0));
        assert!(
            matches!(status_of(&tabs, "c@x"), Status::Reconnecting { .. }),
            "{failure:?}"
        );
    }
}

#[test]
fn five_retries_that_all_fail_give_up_and_say_so() {
    let mut tabs = three();
    let mut session = session_of(&tabs, "c@x");
    let mut now = 0;
    for _ in 0..5 {
        tabs.ended(session, End::Ssh(SshFailure::Refused), at(now));
        now = tabs
            .next_due()
            .expect("waiting")
            .duration_since(at(0))
            .as_millis() as u64;
        session = retry_started(&tabs.due(at(now))).expect("a retry");
    }
    tabs.ended(session, End::Ssh(SshFailure::Refused), at(now));
    let Status::GaveUp(text) = status_of(&tabs, "c@x") else {
        panic!("gave up");
    };
    assert!(text.ends_with("; gave up after 5 retries"), "{text}");
    assert_eq!(tabs.next_due(), None);
    assert!(tabs.due(at(now + 3_600_000)).is_empty());
}

#[test]
fn a_connect_that_drops_at_once_does_not_loop_forever() {
    let mut tabs = three();
    let mut session = session_of(&tabs, "c@x");
    let mut now = 0;
    let mut starts = 0;
    while starts < 50 {
        tabs.connected(session, at(now));
        tabs.ended(session, End::Error("dropped".into()), at(now + 100));
        let Some(due) = tabs.next_due() else { break };
        now = due.duration_since(at(0)).as_millis() as u64;
        session = retry_started(&tabs.due(at(now))).expect("a retry");
        starts += 1;
    }
    assert_eq!(starts, 5, "five retries, then it stops");
    assert!(matches!(status_of(&tabs, "c@x"), Status::GaveUp(_)));
}

#[test]
fn a_session_that_stayed_up_starts_the_count_again() {
    let mut tabs = three();
    let c = session_of(&tabs, "c@x");
    tabs.ended(c, End::Error("lost".into()), at(0));
    let c = retry_started(&tabs.due(at(1_500))).expect("a retry");
    tabs.connected(c, at(2_000));
    tabs.ended(c, End::Error("lost again".into()), at(2_000 + 30_000));
    assert_eq!(
        status_of(&tabs, "c@x"),
        reconnecting(1, "lost again", Some(at(2_000 + 30_000 + 1_500)))
    );
}

#[test]
fn a_click_on_a_waiting_tab_connects_now_and_starts_the_count_again() {
    let mut tabs = three();
    let c = session_of(&tabs, "c@x");
    tabs.ended(c, End::Error("lost".into()), at(0));
    let id = tab_of(&tabs, "c@x");
    let effects = tabs.click(id);
    let now = started(&effects);
    assert_eq!(status_of(&tabs, "c@x"), Status::Connecting);
    assert_eq!(tabs.next_due(), None, "the waiting retry is gone");
    assert!(tabs.due(at(60_000)).is_empty());
    tabs.ended(now, End::Error("lost".into()), at(100));
    assert_eq!(
        status_of(&tabs, "c@x"),
        reconnecting(1, "lost", Some(at(1_600)))
    );
}

#[test]
fn stopping_a_waiting_tab_cancels_its_retry() {
    let mut tabs = three();
    let c = session_of(&tabs, "c@x");
    tabs.ended(c, End::Error("lost".into()), at(0));
    tabs.stop(tab_of(&tabs, "c@x"));
    assert_eq!(status_of(&tabs, "c@x"), Status::Stopped);
    assert_eq!(tabs.next_due(), None);
    assert!(tabs.due(at(3_600_000)).is_empty());
}

#[test]
fn forgetting_a_waiting_tab_cancels_its_retry() {
    let mut tabs = three();
    let c = session_of(&tabs, "c@x");
    tabs.ended(c, End::Error("lost".into()), at(0));
    tabs.forget(tab_of(&tabs, "c@x"));
    assert_eq!(tabs.next_due(), None);
    assert!(tabs.due(at(3_600_000)).is_empty());
}

#[test]
fn an_event_of_a_session_that_was_replaced_is_ignored() {
    let mut tabs = three();
    let old = session_of(&tabs, "c@x");
    tabs.ended(old, End::Error("lost".into()), at(0));
    let new = retry_started(&tabs.due(at(1_500))).expect("a retry");
    assert_eq!(
        tabs.ended(old, End::Error("late".into()), at(1_600)),
        Vec::new()
    );
    assert_eq!(tabs.connected(old, at(1_600)), Vec::new());
    assert_eq!(status_of(&tabs, "c@x"), reconnecting(1, "lost", None));
    tabs.connected(new, at(1_700));
    assert_eq!(status_of(&tabs, "c@x"), Status::Streaming);
}

#[test]
fn a_host_the_user_asked_for_is_recorded_when_its_retry_connects() {
    let mut tabs = Tabs::new();
    let first = started(&tabs.open(&host("me@host")));
    tabs.ended(first, End::Error("lost".into()), at(0));
    let retry = retry_started(&tabs.due(at(1_500))).expect("a retry");
    let effects = tabs.connected(retry, at(1_600));
    assert!(effects.contains(&Effect::RecordHost(host("me@host"))));
}

#[test]
fn a_host_restored_at_start_is_not_recorded_when_its_retry_connects() {
    let mut tabs = three();
    let c = session_of(&tabs, "c@x");
    tabs.ended(c, End::Error("lost".into()), at(0));
    let retry = retry_started(&tabs.due(at(1_500))).expect("a retry");
    let effects = tabs.connected(retry, at(1_600));
    assert!(!effects.iter().any(|e| matches!(e, Effect::RecordHost(_))));
}

#[test]
fn the_title_of_a_waiting_tab_says_which_attempt() {
    let waiting = reconnecting(2, "connection lost", None);
    assert_eq!(
        super::window_title(None, Some(&waiting), false),
        "gliff - reconnecting, attempt 2 of 5 (connection lost)"
    );
    assert_eq!(
        super::window_title(Some("  one@lab  "), Some(&waiting), false),
        machine_title(
            "one@lab",
            "gliff - reconnecting, attempt 2 of 5 (connection lost)"
        ),
        "surrounding whitespace is not part of the name"
    );
}

#[test]
fn a_blank_or_missing_label_falls_back_without_a_machine() {
    let gave_up = Status::GaveUp("connection lost".to_owned());
    let cases = [None, Some(""), Some(" "), Some("\t"), Some(" \n ")];
    for label in cases {
        assert_eq!(
            super::window_title(label, None, false),
            "gliff",
            "no tab: {label:?}"
        );
        assert_eq!(
            super::window_title(label, Some(&Status::Streaming), false),
            "gliff",
            "a live tab with no name: {label:?}"
        );
        assert_eq!(
            super::window_title(label, Some(&Status::Stopped), false),
            "gliff",
            "a stopped tab with no name: {label:?}"
        );
        assert_eq!(
            super::window_title(label, Some(&gave_up), true),
            "gliff - session ended (connection lost)",
            "a blank name keeps the status text: {label:?}"
        );
    }
    assert_eq!(
        super::window_title(Some("  one@lab \t"), Some(&Status::Stopped), false),
        machine_title("one@lab", "gliff"),
        "surrounding whitespace is trimmed"
    );
    assert_eq!(
        super::shown_title(&Tabs::new(), true),
        "gliff",
        "a re-sync flag with no tab is still the plain name"
    );
}

#[test]
fn a_repeat_title_is_not_sent_again() {
    let mut title = super::ShownTitle::new();
    assert_eq!(title.text(), "gliff", "the window starts on the plain name");
    assert_eq!(
        title.set("gliff"),
        None,
        "the plain name is not sent a second time"
    );
    let labeled = machine_title("one@lab", "gliff");
    assert_eq!(
        title.set(&labeled),
        Some(labeled.as_str()),
        "the first machine name is sent"
    );
    assert_eq!(title.set(&labeled), None, "the same text is not sent again");
    let trimmed = super::window_title(Some("  one@lab  "), Some(&Status::Streaming), false);
    assert_eq!(trimmed, labeled, "trimming reaches the same title");
    assert_eq!(
        title.set(&trimmed),
        None,
        "a label that trims to the current title is not sent"
    );
    let renamed = machine_title("two@lab", "gliff");
    assert_eq!(
        title.set(&renamed),
        Some(renamed.as_str()),
        "a new host label on the same status is sent"
    );
    assert_eq!(title.set(&renamed), None, "that label is sent once");
    assert_eq!(
        title.set("gliff"),
        Some("gliff"),
        "clearing the machine sends the plain name"
    );
    assert_eq!(title.text(), "gliff", "the stored title is the plain name");
}

#[test]
fn connecting_ending_and_resyncing_the_shown_tab_updates_the_title() {
    let mut tabs = Tabs::new();
    let mut title = super::ShownTitle::new();
    assert_eq!(
        note(&mut title, &tabs, false),
        None,
        "no tab is already the plain name"
    );
    let effects = tabs.open(&host("one@lab"));
    assert_eq!(
        note(&mut title, &tabs, false),
        Some(machine_title("one@lab", "gliff")),
        "a tab that is connecting names the machine"
    );
    tabs.connected(started(&effects), at(0));
    assert_eq!(
        note(&mut title, &tabs, false),
        None,
        "streaming uses the same title as connecting"
    );
    assert_eq!(
        note(&mut title, &tabs, true),
        Some(machine_title("one@lab", "gliff - re-syncing the display")),
        "a re-sync of the shown session is named after the machine"
    );
    assert_eq!(
        note(&mut title, &tabs, true),
        None,
        "the re-sync title is sent once"
    );
    assert_eq!(
        note(&mut title, &tabs, false),
        Some(machine_title("one@lab", "gliff")),
        "pictures flowing again drops the re-sync text"
    );
    tabs.ended(session_of(&tabs, "one@lab"), End::EndedByHost, at(0));
    assert_eq!(
        note(&mut title, &tabs, false),
        Some(machine_title(
            "one@lab",
            &format!("gliff - session ended ({})", super::DISCONNECTED_BY_HOST),
        )),
        "the host ending the session keeps the machine in front"
    );
    tabs.click(tab_of(&tabs, "one@lab"));
    assert_eq!(
        note(&mut title, &tabs, false),
        Some(machine_title("one@lab", "gliff")),
        "starting the tab again drops the ended text"
    );
}

#[test]
fn a_background_tab_does_not_change_the_title_until_it_is_shown() {
    let (mut tabs, _) = Tabs::start_up(&TabSet::default(), &[host("front@lab"), host("back@lab")]);
    let mut title = super::ShownTitle::new();
    assert_eq!(
        note(&mut title, &tabs, false),
        Some(machine_title("front@lab", "gliff")),
        "the first target is the one shown"
    );
    assert_eq!(
        note(&mut title, &tabs, false),
        None,
        "the tab opened behind it does not retitle"
    );
    tabs.switch(SwitchTo::Next);
    assert_eq!(
        note(&mut title, &tabs, false),
        Some(machine_title("back@lab", "gliff")),
        "showing that tab names it"
    );
    assert_eq!(
        note(&mut title, &tabs, false),
        None,
        "staying on that tab sends nothing"
    );
}

#[test]
fn switching_and_closing_tabs_moves_the_title() {
    let mut tabs = Tabs::new();
    let mut title = super::ShownTitle::new();
    tabs.open(&host("one@lab"));
    assert_eq!(
        note(&mut title, &tabs, false),
        Some(machine_title("one@lab", "gliff")),
        "opening a tab names it"
    );
    tabs.open(&host("two@lab"));
    assert_eq!(
        note(&mut title, &tabs, false),
        Some(machine_title("two@lab", "gliff")),
        "the new tab is the one shown"
    );
    tabs.switch(SwitchTo::Previous);
    assert_eq!(
        note(&mut title, &tabs, false),
        Some(machine_title("one@lab", "gliff")),
        "a switch names the tab now shown"
    );
    tabs.switch(SwitchTo::Next);
    assert_eq!(
        note(&mut title, &tabs, false),
        Some(machine_title("two@lab", "gliff")),
        "switching back names the other machine"
    );
    tabs.forget(tab_of(&tabs, "two@lab"));
    let shown = tabs
        .shown()
        .and_then(|id| tabs.tab(id))
        .map(|tab| tab.target().as_str().to_owned());
    assert_eq!(
        shown.as_deref(),
        Some("one@lab"),
        "closing the shown tab shows the one that remains"
    );
    assert_eq!(
        note(&mut title, &tabs, false),
        Some(machine_title("one@lab", "gliff")),
        "the title follows that tab"
    );
    tabs.forget(tab_of(&tabs, "one@lab"));
    assert_eq!(
        tabs.shown(),
        None,
        "the last tab closing leaves nothing shown"
    );
    assert_eq!(
        note(&mut title, &tabs, false),
        Some("gliff".to_owned()),
        "no shown tab is the plain name"
    );
    assert_eq!(
        note(&mut title, &tabs, false),
        None,
        "the plain name is already set"
    );
}

#[test]
fn disconnecting_the_shown_tab_names_the_next_running_one_then_clears() {
    let mut tabs = three();
    let mut title = super::ShownTitle::new();
    assert_eq!(
        note(&mut title, &tabs, false),
        Some(machine_title("a@x", "gliff")),
        "the shown machine is named"
    );
    tabs.stop(tab_of(&tabs, "a@x"));
    assert_eq!(
        note(&mut title, &tabs, false),
        Some(machine_title("b@x", "gliff")),
        "stopping the shown tab shows the next running one"
    );
    tabs.stop(tab_of(&tabs, "b@x"));
    assert_eq!(
        note(&mut title, &tabs, false),
        Some(machine_title("c@x", "gliff")),
        "the title follows the next running tab"
    );
    tabs.stop(tab_of(&tabs, "c@x"));
    assert_eq!(
        tabs.shown(),
        None,
        "the last running tab stopping leaves nothing shown"
    );
    assert_eq!(
        note(&mut title, &tabs, false),
        Some("gliff".to_owned()),
        "a disconnected window with nothing shown is the plain name"
    );
    assert_eq!(tabs.len(), 3, "stopped tabs stay in the strip");
    assert_eq!(note(&mut title, &tabs, false), None);
}

#[test]
fn a_hidden_tab_ending_leaves_the_shown_title() {
    let mut tabs = three();
    let mut title = super::ShownTitle::new();
    assert_eq!(
        note(&mut title, &tabs, false),
        Some(machine_title("a@x", "gliff")),
        "the shown machine is named"
    );
    tabs.ended(session_of(&tabs, "c@x"), End::EndedByHost, at(0));
    assert_eq!(
        note(&mut title, &tabs, false),
        None,
        "a hidden tab ending does not retitle"
    );
}

#[test]
fn the_top_level_title_is_set_on_the_ui_thread_and_only_when_it_changes() {
    let window = include_str!("../window.rs");
    let refresh = window
        .find("fn refresh_title(")
        .expect("refresh_title owns the top-level SetWindowTextW");
    let body = &window[refresh..];
    let end = body
        .find("\n    fn ")
        .expect("refresh_title is followed by a method");
    let refresh_body = &body[..end];
    assert!(
        refresh_body.contains("SetWindowTextW"),
        "the top-level title is SetWindowTextW"
    );
    assert!(
        refresh_body.contains(".set("),
        "SetWindowTextW runs only when ShownTitle::set reports a change"
    );
    let after = window
        .find("fn after(")
        .expect("after runs tab effects on the UI thread");
    let after_end = window[after..]
        .find("\n    fn ")
        .expect("after is followed by a method");
    assert!(
        window[after..after + after_end].contains("self.refresh_title()"),
        "a tab change refreshes the title from after, on the UI thread"
    );
    let app = include_str!("../app.rs");
    assert!(
        app.contains("HSTRING::from(crate::tabs::APP_TITLE)"),
        "CreateWindowExW starts from the same plain title"
    );
}

#[test]
fn a_shorter_policy_changes_the_schedule() {
    let policy = crate::reconnect::Policy {
        first_delay: Duration::from_millis(10),
        max_delay: Duration::from_millis(20),
        max_retries: 2,
        stable_after: Duration::from_secs(1),
    };
    let mut tabs = Tabs::new().with_policy(policy);
    let first = started(&tabs.open(&host("a@x")));
    tabs.ended(first, End::Error("x".into()), at(0));
    assert_eq!(tabs.next_due(), Some(at(10)));
    let second = retry_started(&tabs.due(at(10))).expect("a retry");
    tabs.ended(second, End::Error("x".into()), at(10));
    assert_eq!(tabs.next_due(), Some(at(30)));
    let third = retry_started(&tabs.due(at(30))).expect("a retry");
    tabs.ended(third, End::Error("x".into()), at(30));
    assert!(matches!(status_of(&tabs, "a@x"), Status::GaveUp(_)));
}

#[test]
fn session_lifecycle_invariants_hold_across_arbitrary_sequences() {
    use std::collections::HashMap;
    use std::collections::HashSet;

    let policy = crate::reconnect::Policy {
        first_delay: Duration::from_millis(50),
        max_delay: Duration::from_millis(200),
        max_retries: 2,
        stable_after: Duration::from_secs(5),
    };
    let hosts = [host("a@x"), host("b@x"), host("c@x")];

    for seed in 1u64..=40 {
        let mut rng = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };

        let mut tabs = Tabs::new().with_policy(policy);
        let mut now_ms = 0u64;
        let mut started_ids: HashSet<SessionId> = HashSet::new();
        let mut stopped_ids: HashSet<SessionId> = HashSet::new();
        let mut known_sessions: Vec<SessionId> = Vec::new();
        let mut closing_by_tab: HashMap<TabId, SessionId> = HashMap::new();
        let mut window_closing = false;

        for step in 0..120 {
            let tab_ids: Vec<TabId> = tabs.iter().map(|t| t.id()).collect();
            let live_sessions: Vec<SessionId> = tabs.iter().filter_map(|t| t.session()).collect();
            let closing_sessions: Vec<SessionId> = closing_by_tab.values().copied().collect();

            if step == 100 {
                tabs.on_window_close();
                window_closing = true;
            }

            let op = next() % 12;
            let effects = match op {
                0 => {
                    let target = &hosts[(next() as usize) % hosts.len()];
                    tabs.open(target)
                }
                1 if !tab_ids.is_empty() => {
                    let id = tab_ids[(next() as usize) % tab_ids.len()];
                    tabs.click(id)
                }
                2 if !tab_ids.is_empty() => {
                    let id = tab_ids[(next() as usize) % tab_ids.len()];
                    let prev_live = tabs.tab(id).and_then(|t| t.session());
                    let fx = tabs.reconnect(id);
                    if !window_closing
                        && let Some(session) = prev_live
                        && fx.contains(&Effect::Stop(session))
                    {
                        closing_by_tab.insert(id, session);
                    }
                    fx
                }
                3 => {
                    let to = match next() % 4 {
                        0 => SwitchTo::Next,
                        1 => SwitchTo::Previous,
                        2 => SwitchTo::Position(1 + (next() % 4) as u8),
                        _ => SwitchTo::Position(0),
                    };
                    tabs.switch(to)
                }
                4 if !known_sessions.is_empty() => {
                    let session = if !live_sessions.is_empty() && next().is_multiple_of(2) {
                        live_sessions[(next() as usize) % live_sessions.len()]
                    } else {
                        known_sessions[(next() as usize) % known_sessions.len()]
                    };
                    now_ms += next() % 400;
                    tabs.connected(session, at(now_ms))
                }
                5 if !known_sessions.is_empty() => {
                    let session = if !live_sessions.is_empty() && next().is_multiple_of(2) {
                        live_sessions[(next() as usize) % live_sessions.len()]
                    } else {
                        known_sessions[(next() as usize) % known_sessions.len()]
                    };
                    let why = match next() % 5 {
                        0 => End::Closed,
                        1 => End::Error("lost".into()),
                        2 => End::Incompatible,
                        3 => End::EndedByHost,
                        _ => End::Ssh(SshFailure::KeyRefused),
                    };
                    now_ms += next() % 400;
                    tabs.ended(session, why, at(now_ms))
                }
                6 => {
                    now_ms += next() % 500;
                    tabs.due(at(now_ms))
                }
                7 if !tab_ids.is_empty() => {
                    let id = tab_ids[(next() as usize) % tab_ids.len()];
                    let prev_live = tabs.tab(id).and_then(|t| t.session());
                    let fx = tabs.stop(id);
                    if let Some(session) = prev_live
                        && fx.contains(&Effect::Stop(session))
                    {
                        closing_by_tab.insert(id, session);
                    }
                    fx
                }
                8 if !known_sessions.is_empty() => {
                    let session = if !closing_sessions.is_empty() && next().is_multiple_of(2) {
                        closing_sessions[(next() as usize) % closing_sessions.len()]
                    } else {
                        known_sessions[(next() as usize) % known_sessions.len()]
                    };
                    closing_by_tab.retain(|_, s| *s != session);
                    tabs.closed(session)
                }
                9 if !tab_ids.is_empty() => {
                    let id = tab_ids[(next() as usize) % tab_ids.len()];
                    closing_by_tab.remove(&id);
                    tabs.forget(id)
                }
                10 if !tab_ids.is_empty() => {
                    let id = tab_ids[(next() as usize) % tab_ids.len()];
                    let before = if next().is_multiple_of(3) {
                        None
                    } else {
                        Some(tab_ids[(next() as usize) % tab_ids.len()])
                    };
                    tabs.move_tab(id, before)
                }
                _ => tabs.open(&hosts[(next() as usize) % hosts.len()]),
            };

            let mut saw_input_to = false;
            for effect in &effects {
                match effect {
                    Effect::Start { tab, session, .. } => {
                        assert!(
                            !window_closing,
                            "seed {seed} step {step}: started {session:?} after window_closing"
                        );
                        assert!(
                            !closing_by_tab.contains_key(tab),
                            "seed {seed} step {step}: started {session:?} while {tab:?} is still closing"
                        );
                        assert!(
                            started_ids.insert(*session),
                            "seed {seed} step {step}: session {session:?} started twice"
                        );
                        known_sessions.push(*session);
                    }
                    Effect::Stop(session) => {
                        assert!(
                            stopped_ids.insert(*session),
                            "seed {seed} step {step}: session {session:?} stopped twice"
                        );
                    }
                    Effect::InputTo(Some(session)) => {
                        saw_input_to = true;
                        let started_later = effects
                            .iter()
                            .skip_while(|e| !std::ptr::eq(*e, effect))
                            .any(|e| matches!(e, Effect::Start { session: s, .. } if s == session));
                        assert!(
                            !started_later,
                            "seed {seed} step {step}: InputTo preceded Start for {session:?}"
                        );
                    }
                    Effect::InputTo(None) => saw_input_to = true,
                    Effect::ReleaseInput(session) => {
                        assert!(
                            saw_input_to,
                            "seed {seed} step {step}: ReleaseInput({session:?}) before InputTo"
                        );
                    }
                    _ => {}
                }
            }

            if let Some(shown) = tabs.shown() {
                let view = tabs.tab(shown).expect("shown tab must exist");
                assert_eq!(tabs.shown_session(), view.session());
            } else {
                assert_eq!(tabs.shown_session(), None);
            }

            let mut seen_live = HashSet::new();
            for view in tabs.iter() {
                if let Some(session) = view.session() {
                    assert!(
                        seen_live.insert(session),
                        "seed {seed} step {step}: two tabs share live session {session:?}"
                    );
                    assert_eq!(
                        tabs.tab_of(session).map(|t| t.id()),
                        Some(view.id()),
                        "seed {seed} step {step}: tab_of mismatch for {session:?}"
                    );
                    assert!(
                        !matches!(
                            view.status(),
                            Status::Stopped
                                | Status::GaveUp(_)
                                | Status::Reconnecting { at: Some(_), .. }
                        ),
                        "seed {seed} step {step}: live session {session:?} with status {:?}",
                        view.status()
                    );
                }
            }
        }
    }
}
