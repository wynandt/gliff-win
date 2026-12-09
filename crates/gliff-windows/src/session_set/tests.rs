use std::cell::Cell;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::mpsc;
use std::time::Duration;
use std::time::Instant;

use gliff_proto::msg::SessionInfo;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::mpsc::UnboundedSender;

use super::ClipSide;
use super::Link;
use super::Presented;
use super::SessionSet;
use super::end_of;
use crate::clip_link::Port;
use crate::config::TabSet;
use crate::history::HostTarget;
use crate::route::InputRoute;
use crate::session::EndReason;
use crate::session::SessionStats;
use crate::session::UiCmd;
use crate::session::UiEvent;
use crate::session::driver::SessionEnd;
use crate::tabs::End;
use crate::tabs::SessionId;
use crate::tabs::Status;
use crate::tabs::Tabs;

fn base() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

fn host(text: &str) -> HostTarget {
    text.parse().expect("a host")
}

#[derive(Default)]
struct World {
    commands: RefCell<BTreeMap<u32, UnboundedReceiver<UiCmd>>>,
    events: RefCell<BTreeMap<u32, mpsc::Sender<UiEvent>>>,
    finished: RefCell<BTreeSet<u32>>,
    refuse: RefCell<BTreeSet<String>>,
    clip: RefCell<Vec<String>>,
    started: RefCell<Vec<String>>,
}

impl World {
    fn commands_of(&self, session: u32) -> Vec<String> {
        let mut out = Vec::new();
        let mut map = self.commands.borrow_mut();
        let rx = map.get_mut(&session).expect("a session");
        while let Ok(cmd) = rx.try_recv() {
            out.push(match cmd {
                UiCmd::ReleaseInput => "release".to_owned(),
                UiCmd::Bye => "bye".to_owned(),
                UiCmd::Tick(n) => format!("tick{n}"),
                other => format!("{other:?}"),
            });
        }
        out
    }

    fn event(&self, session: u32, event: UiEvent) {
        self.events.borrow()[&session].send(event).expect("send");
    }

    fn finish(&self, session: u32) {
        self.finished.borrow_mut().insert(session);
    }

    fn clip(&self) -> Vec<String> {
        std::mem::take(&mut *self.clip.borrow_mut())
    }
}

struct FakeLink {
    id: u32,
    world: Rc<World>,
    commands: UnboundedSender<UiCmd>,
    events: mpsc::Receiver<UiEvent>,
}

impl Link for FakeLink {
    fn commands(&self) -> UnboundedSender<UiCmd> {
        self.commands.clone()
    }

    fn try_event(&self) -> Option<UiEvent> {
        self.events.try_recv().ok()
    }

    fn stats(&self) -> SessionStats {
        SessionStats {
            frames: u64::from(self.id) * 10,
            ..SessionStats::default()
        }
    }

    fn is_finished(&self) -> bool {
        self.world.finished.borrow().contains(&self.id)
    }

    fn finish(self) -> SessionEnd {
        SessionEnd {
            reason: None,
            ssh_exit: Some(0),
            errors: Vec::new(),
            stats: self.stats(),
            slot_dropped: 0,
            stderr_log: None,
        }
    }
}

struct FakeClip(Rc<World>);

impl FakeClip {
    fn log(&self, line: String) {
        self.0.clip.borrow_mut().push(line);
    }
}

impl ClipSide for FakeClip {
    fn add_session(&mut self, session: SessionId, share: bool) -> Option<Port> {
        self.log(if share {
            format!("add {}", session.get())
        } else {
            format!("add {} without a clipboard", session.get())
        });
        None
    }

    fn show(&mut self, session: Option<SessionId>) {
        self.log(format!("show {}", session.map_or(0, SessionId::get)));
    }

    fn revoke(&mut self, session: SessionId) {
        self.log(format!("revoke {}", session.get()));
    }

    fn cancel(&mut self, session: SessionId) {
        self.log(format!("cancel {}", session.get()));
    }

    fn offer(&mut self) {
        self.log("offer".to_owned());
    }

    fn gone(&mut self, session: SessionId) {
        self.log(format!("gone {}", session.get()));
    }

    fn set_sharing(&mut self, session: SessionId, share: bool) {
        self.log(format!("sharing {} {share}", session.get()));
    }
}

struct Fixture {
    world: Rc<World>,
    route: Arc<InputRoute<UiCmd>>,
    set: SessionSet<FakeLink>,
    tabs: Tabs,
    clock: Rc<Cell<Instant>>,
}

impl Fixture {
    fn advance(&self, ms: u64) {
        self.clock.set(self.clock.get() + Duration::from_millis(ms));
    }
}

fn fixture(targets: &[&str], saved: &TabSet) -> (Fixture, super::Applied) {
    fixture_sharing(targets, saved, Box::new(|_| true))
}

fn fixture_sharing(
    targets: &[&str],
    saved: &TabSet,
    shares: Box<dyn Fn(&HostTarget) -> bool>,
) -> (Fixture, super::Applied) {
    let world = Rc::new(World::default());
    let route = Arc::new(InputRoute::new());
    let starter: super::Starter<FakeLink> = {
        let world = Rc::clone(&world);
        Box::new(move |launch| {
            world.started.borrow_mut().push(launch.target.to_string());
            if world.refuse.borrow().contains(launch.target.as_str()) {
                return Err(io::Error::other("cannot start ssh"));
            }
            let id = launch.session.get();
            let (commands, rx) = tokio::sync::mpsc::unbounded_channel();
            let (tx, events) = mpsc::channel();
            world.commands.borrow_mut().insert(id, rx);
            world.events.borrow_mut().insert(id, tx);
            Ok(FakeLink {
                id,
                world: Rc::clone(&world),
                commands,
                events,
            })
        })
    };
    let clip: Box<dyn ClipSide> = Box::new(FakeClip(Rc::clone(&world)));
    let clock = Rc::new(Cell::new(base()));
    let mut set = SessionSet::new(Arc::clone(&route), Some(clip), starter)
        .with_share_policy(shares)
        .with_clock({
            let clock = Rc::clone(&clock);
            Box::new(move || clock.get())
        });
    let targets: Vec<HostTarget> = targets.iter().map(|t| host(t)).collect();
    let (mut tabs, effects) = Tabs::start_up(saved, &targets);
    let applied = set.run(&mut tabs, effects);
    (
        Fixture {
            world,
            route,
            set,
            tabs,
            clock,
        },
        applied,
    )
}

fn connected() -> UiEvent {
    UiEvent::Connected(SessionInfo {
        headless: true,
        output: "out".to_owned(),
    })
}

fn session_of(tabs: &Tabs, name: &str) -> SessionId {
    tabs.iter()
        .find(|tab| tab.target().same(&host(name)))
        .and_then(|tab| tab.session())
        .expect("a live session")
}

fn status_of(tabs: &Tabs, name: &str) -> Status {
    tabs.iter()
        .find(|tab| tab.target().same(&host(name)))
        .expect("the tab")
        .status()
        .clone()
}

#[test]
fn two_targets_start_two_sessions_and_the_first_is_shown_and_gets_the_keys() {
    let (fx, applied) = fixture(&["a@x", "b@x"], &TabSet::default());
    assert_eq!(*fx.world.started.borrow(), ["a@x", "b@x"]);
    let a = session_of(&fx.tabs, "a@x");
    assert_eq!(fx.route.target(), Some(a));
    assert_eq!(applied.presented, Some(Presented::Session(a)));
    assert!(applied.persist);
    assert_eq!(fx.set.sessions().len(), 2);
}

#[test]
fn a_switch_moves_the_route_then_releases_the_old_session_and_never_the_new() {
    let (mut fx, _) = fixture(&["a@x", "b@x"], &TabSet::default());
    let (a, b) = (session_of(&fx.tabs, "a@x"), session_of(&fx.tabs, "b@x"));
    assert!(fx.route.send(UiCmd::Tick(1)));
    let next = fx.tabs.switch(crate::tabs::SwitchTo::Next);
    let applied = fx.set.run(&mut fx.tabs, next);
    assert_eq!(fx.route.target(), Some(b));
    assert!(fx.route.send(UiCmd::Tick(2)));
    assert_eq!(fx.world.commands_of(a.get()), ["tick1", "release"]);
    assert_eq!(fx.world.commands_of(b.get()), ["tick2"]);
    assert_eq!(applied.presented, Some(Presented::Session(b)));
}

#[test]
fn a_switch_revokes_the_old_offer_cancels_its_transfers_and_shows_the_new_session() {
    let (mut fx, _) = fixture(&["a@x", "b@x"], &TabSet::default());
    let (a, b) = (session_of(&fx.tabs, "a@x"), session_of(&fx.tabs, "b@x"));
    for session in [a, b] {
        fx.world.event(session.get(), connected());
    }
    fx.set.poll(&mut fx.tabs);
    fx.world.clip();
    let next = fx.tabs.switch(crate::tabs::SwitchTo::Next);
    fx.set.run(&mut fx.tabs, next);
    assert_eq!(
        fx.world.clip(),
        [
            format!("revoke {}", a.get()),
            format!("cancel {}", a.get()),
            format!("show {}", b.get()),
            "offer".to_owned(),
            format!("show {}", b.get()),
        ]
    );
}

#[test]
fn a_connect_of_a_session_the_user_asked_for_is_recorded_once() {
    let (mut fx, _) = fixture(&["a@x"], &TabSet::default());
    let a = session_of(&fx.tabs, "a@x");
    fx.world.event(a.get(), connected());
    fx.world.event(a.get(), connected());
    let applied = fx.set.poll(&mut fx.tabs);
    assert_eq!(applied.recorded, [host("a@x")]);
    assert_eq!(status_of(&fx.tabs, "a@x"), Status::Streaming);
}

#[test]
fn a_session_that_will_not_start_leaves_its_tab_with_the_reason_and_no_route() {
    let world_refuses = |fx: &Fixture| fx.world.refuse.borrow_mut().insert("bad@x".to_owned());
    let (mut fx, _) = fixture(&["a@x"], &TabSet::default());
    world_refuses(&fx);
    let effects = fx.tabs.open(&host("bad@x"));
    let applied = fx.set.run(&mut fx.tabs, effects);
    assert_eq!(
        status_of(&fx.tabs, "bad@x"),
        Status::Reconnecting {
            attempt: 1,
            of: 5,
            why: "cannot start ssh".to_owned(),
            at: Some(base() + Duration::from_millis(1_500)),
        }
    );
    assert_eq!(fx.route.target(), None);
    assert_eq!(applied.presented, Some(Presented::Nothing));
    assert_eq!(
        fx.set.sessions().len(),
        1,
        "the other session keeps running"
    );
    assert!(fx.world.clip().iter().any(|line| line.starts_with("gone ")));
}

#[test]
fn an_ended_session_gives_its_tab_up_and_is_joined_once_its_thread_is_done() {
    let (mut fx, _) = fixture(&["a@x"], &TabSet::default());
    let a = session_of(&fx.tabs, "a@x");
    fx.world.event(
        a.get(),
        UiEvent::Ended(EndReason::ServerError {
            code: 300,
            message: "no display".to_owned(),
        }),
    );
    let applied = fx.set.poll(&mut fx.tabs);
    assert_eq!(
        status_of(&fx.tabs, "a@x"),
        Status::Reconnecting {
            attempt: 1,
            of: 5,
            why: "no display".to_owned(),
            at: Some(base() + Duration::from_millis(1_500)),
        }
    );
    assert_eq!(fx.route.target(), None);
    assert!(fx.set.sessions().is_empty());
    assert!(applied.ended.is_empty(), "the thread has not finished yet");
    fx.world.finish(a.get());
    let applied = fx.set.poll(&mut fx.tabs);
    assert_eq!(applied.ended.len(), 1);
    assert_eq!(applied.ended[0].0, a);
    assert!(fx.world.commands_of(a.get()).contains(&"bye".to_owned()));
}

#[test]
fn a_thread_that_ends_without_saying_so_still_ends_its_tab() {
    let (mut fx, _) = fixture(&["a@x"], &TabSet::default());
    let a = session_of(&fx.tabs, "a@x");
    fx.world.finish(a.get());
    fx.set.poll(&mut fx.tabs);
    assert_eq!(
        status_of(&fx.tabs, "a@x"),
        Status::Reconnecting {
            attempt: 1,
            of: 5,
            why: "the session stopped unexpectedly".to_owned(),
            at: Some(base() + Duration::from_millis(1_500)),
        }
    );
}

#[test]
fn events_the_model_does_not_own_are_passed_on_with_their_session() {
    let (mut fx, _) = fixture(&["a@x", "b@x"], &TabSet::default());
    let b = session_of(&fx.tabs, "b@x");
    fx.world.event(b.get(), UiEvent::GrabReleased);
    let applied = fx.set.poll(&mut fx.tabs);
    assert_eq!(applied.events, [(b, UiEvent::GrabReleased)]);
}

#[test]
fn a_connect_reaches_the_model_and_the_view() {
    let (mut fx, _) = fixture(&["a@x"], &TabSet::default());
    let a = session_of(&fx.tabs, "a@x");
    fx.world.event(a.get(), connected());
    let applied = fx.set.poll(&mut fx.tabs);
    assert_eq!(applied.events, [(a, connected())]);
    assert_eq!(status_of(&fx.tabs, "a@x"), Status::Streaming);
}

#[test]
fn a_click_on_a_stopped_tab_starts_nothing_until_its_old_session_is_joined() {
    let (mut fx, _) = fixture(&["a@x"], &TabSet::default());
    let tab = fx
        .tabs
        .iter()
        .find(|tab| tab.target().same(&host("a@x")))
        .expect("the tab")
        .id();
    let old = session_of(&fx.tabs, "a@x");
    fx.world.event(old.get(), connected());
    fx.set.poll(&mut fx.tabs);
    let stop = fx.tabs.stop(tab);
    fx.set.run(&mut fx.tabs, stop);
    let click = fx.tabs.click(tab);
    fx.set.run(&mut fx.tabs, click);
    assert_eq!(*fx.world.started.borrow(), ["a@x"]);
    assert_eq!(fx.tabs.tab(tab).and_then(|tab| tab.session()), None);
    fx.world.finish(old.get());
    fx.set.poll(&mut fx.tabs);
    let again = fx.tabs.click(tab);
    fx.set.run(&mut fx.tabs, again);
    assert_eq!(*fx.world.started.borrow(), ["a@x", "a@x"]);
    let new = session_of(&fx.tabs, "a@x");
    assert_ne!(new, old);
}

#[test]
fn a_stopped_session_that_is_never_joined_stops_blocking_its_tab_after_the_close_wait() {
    let (mut fx, _) = fixture(&["a@x"], &TabSet::default());
    let tab = fx
        .tabs
        .iter()
        .find(|tab| tab.target().same(&host("a@x")))
        .expect("the tab")
        .id();
    let old = session_of(&fx.tabs, "a@x");
    fx.world.event(old.get(), connected());
    fx.set.poll(&mut fx.tabs);
    let stop = fx.tabs.stop(tab);
    fx.set.run(&mut fx.tabs, stop);
    let click = fx.tabs.click(tab);
    fx.set.run(&mut fx.tabs, click);
    assert_eq!(*fx.world.started.borrow(), ["a@x"]);
    assert_eq!(fx.tabs.tab(tab).and_then(|tab| tab.session()), None);

    let under = super::CLOSE_WAIT.as_millis() - 1;
    fx.advance(u64::try_from(under).expect("close wait fits"));
    fx.set.poll(&mut fx.tabs);
    let early = fx.tabs.click(tab);
    fx.set.run(&mut fx.tabs, early);
    assert_eq!(
        *fx.world.started.borrow(),
        ["a@x"],
        "still inside the close wait"
    );

    fx.advance(1);
    let applied = fx.set.poll(&mut fx.tabs);
    assert!(applied.ended.is_empty(), "the old thread has not finished");
    let again = fx.tabs.click(tab);
    fx.set.run(&mut fx.tabs, again);
    assert_eq!(*fx.world.started.borrow(), ["a@x", "a@x"]);
    assert_ne!(session_of(&fx.tabs, "a@x"), old);
    assert_eq!(fx.set.sessions().len(), 1);
    assert_eq!(fx.set.running(), 2, "the old thread is still unjoined");
}

#[test]
fn stopping_twice_is_harmless_and_sends_one_bye() {
    let (mut fx, _) = fixture(&["a@x"], &TabSet::default());
    let a = session_of(&fx.tabs, "a@x");
    fx.set.apply(vec![crate::tabs::Effect::Stop(a)]);
    fx.set.apply(vec![crate::tabs::Effect::Stop(a)]);
    assert_eq!(fx.world.commands_of(a.get()), ["bye"]);
    assert_eq!(fx.route.target(), None, "a stopped session gets no keys");
}

#[test]
fn shutdown_says_bye_to_every_session_and_joins_them() {
    let (mut fx, _) = fixture(&["a@x", "b@x"], &TabSet::default());
    let (a, b) = (session_of(&fx.tabs, "a@x"), session_of(&fx.tabs, "b@x"));
    let ended = fx.set.shutdown();
    assert_eq!(ended.len(), 2);
    for session in [a, b] {
        assert!(
            fx.world
                .commands_of(session.get())
                .contains(&"bye".to_owned())
        );
    }
    assert_eq!(fx.route.target(), None);
}

#[test]
fn close_all_says_bye_at_once_and_running_falls_as_threads_finish() {
    let (mut fx, _) = fixture(&["a@x", "b@x"], &TabSet::default());
    let (a, b) = (session_of(&fx.tabs, "a@x"), session_of(&fx.tabs, "b@x"));
    assert_eq!(fx.set.running(), 2);
    fx.set.close_all(&mut fx.tabs);
    assert_eq!(fx.route.target(), None);
    assert_eq!(fx.world.commands_of(a.get()), ["bye"]);
    assert_eq!(fx.world.commands_of(b.get()), ["bye"]);
    assert_eq!(fx.set.running(), 2, "nothing is joined before it finishes");
    fx.world.finish(a.get());
    let applied = fx.set.poll(&mut fx.tabs);
    assert_eq!(applied.ended.len(), 1);
    assert_eq!(fx.set.running(), 1);
    fx.world.finish(b.get());
    fx.set.poll(&mut fx.tabs);
    assert_eq!(fx.set.running(), 0);
}

#[test]
fn close_all_leaves_the_tabs_wanted_open_for_the_next_start() {
    let (mut fx, _) = fixture(&["a@x"], &TabSet::default());
    let before = fx.tabs.tab_set();
    fx.set.close_all(&mut fx.tabs);
    assert_eq!(fx.tabs.tab_set(), before);
}

#[test]
fn reports_list_every_live_session_with_its_target_and_counters() {
    let (fx, _) = fixture(&["a@x", "b@x"], &TabSet::default());
    let reports = fx.set.reports();
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[0].target, host("a@x"));
    assert_eq!(
        reports[1].stats.frames,
        u64::from(reports[1].session.get()) * 10
    );
}

#[test]
fn the_end_a_session_reports_maps_to_the_models_words() {
    assert_eq!(end_of(&EndReason::Bye), End::Closed);
    assert_eq!(
        end_of(&EndReason::Incompatible("v".into())),
        End::Incompatible
    );
    assert_eq!(
        end_of(&EndReason::EndedByHost("The host ended the session".into())),
        End::EndedByHost
    );
    assert_eq!(
        end_of(&EndReason::Link("broken".into())),
        End::Error("broken".into())
    );
}

#[test]
fn a_bare_start_reconnects_what_was_open_and_shows_what_was_shown() {
    let mut saved = TabSet::default();
    for name in ["a@x", "b@x", "c@x"] {
        saved.remember(host(name));
    }
    saved.open_machine(&host("a@x"));
    saved.open_machine(&host("c@x"));
    saved.set_shown(&host("c@x"));
    let (fx, applied) = fixture(&[], &saved);
    assert_eq!(*fx.world.started.borrow(), ["a@x", "c@x"]);
    assert_eq!(fx.route.target(), Some(session_of(&fx.tabs, "c@x")));
    assert!(matches!(applied.presented, Some(Presented::Session(_))));
}

fn lose(fx: &Fixture, session: SessionId) {
    fx.world.event(
        session.get(),
        UiEvent::Ended(EndReason::Link("lost".to_owned())),
    );
}

#[test]
fn a_lost_session_is_started_again_when_the_clock_reaches_its_time() {
    let (mut fx, _) = fixture(&["a@x", "b@x"], &TabSet::default());
    let (a, b) = (session_of(&fx.tabs, "a@x"), session_of(&fx.tabs, "b@x"));
    lose(&fx, b);
    fx.set.poll(&mut fx.tabs);
    assert_eq!(fx.world.started.borrow().len(), 2);
    fx.advance(1_499);
    fx.set.poll(&mut fx.tabs);
    assert_eq!(fx.world.started.borrow().len(), 2, "not yet");
    fx.advance(1);
    fx.set.poll(&mut fx.tabs);
    assert_eq!(*fx.world.started.borrow(), ["a@x", "b@x", "b@x"]);
    let again = session_of(&fx.tabs, "b@x");
    assert!(again.get() > b.get());
    assert_eq!(fx.route.target(), Some(a), "a hidden tab leaves the route");
    fx.world.event(again.get(), connected());
    fx.set.poll(&mut fx.tabs);
    assert_eq!(status_of(&fx.tabs, "b@x"), Status::Streaming);
}

#[test]
fn the_shown_tab_gets_the_route_back_with_its_new_session() {
    let (mut fx, _) = fixture(&["a@x"], &TabSet::default());
    let a = session_of(&fx.tabs, "a@x");
    lose(&fx, a);
    fx.set.poll(&mut fx.tabs);
    assert_eq!(fx.route.target(), None, "nothing to send keys to meanwhile");
    fx.advance(1_500);
    let applied = fx.set.poll(&mut fx.tabs);
    let again = session_of(&fx.tabs, "a@x");
    assert_eq!(fx.route.target(), Some(again));
    assert_eq!(applied.presented, Some(Presented::Session(again)));
}

#[test]
fn a_start_that_fails_again_and_again_waits_each_time_and_then_stops() {
    let (mut fx, _) = fixture(&["a@x"], &TabSet::default());
    fx.world.refuse.borrow_mut().insert("a@x".to_owned());
    let a = session_of(&fx.tabs, "a@x");
    lose(&fx, a);
    fx.set.poll(&mut fx.tabs);
    for _ in 0..600 {
        fx.advance(1_000);
        fx.set.poll(&mut fx.tabs);
    }
    assert_eq!(fx.world.started.borrow().len(), 1 + 5, "five retries only");
    assert!(matches!(status_of(&fx.tabs, "a@x"), Status::GaveUp(_)));
}

#[test]
fn polling_often_does_not_start_a_retry_early_or_twice() {
    let (mut fx, _) = fixture(&["a@x", "b@x"], &TabSet::default());
    let b = session_of(&fx.tabs, "b@x");
    lose(&fx, b);
    for _ in 0..100 {
        fx.set.poll(&mut fx.tabs);
    }
    assert_eq!(fx.world.started.borrow().len(), 2);
    fx.advance(1_500);
    for _ in 0..100 {
        fx.set.poll(&mut fx.tabs);
    }
    assert_eq!(fx.world.started.borrow().len(), 3);
}

#[test]
fn a_closing_window_starts_no_retry() {
    let (mut fx, _) = fixture(&["a@x", "b@x"], &TabSet::default());
    let b = session_of(&fx.tabs, "b@x");
    lose(&fx, b);
    fx.set.poll(&mut fx.tabs);
    fx.set.close_all(&mut fx.tabs);
    fx.advance(60_000);
    fx.set.poll(&mut fx.tabs);
    assert_eq!(fx.world.started.borrow().len(), 2);
}

#[test]
fn a_click_after_close_all_starts_nothing_when_the_session_has_ended() {
    let (mut fx, _) = fixture(&["a@x", "b@x"], &TabSet::default());
    let b = session_of(&fx.tabs, "b@x");
    let id = fx
        .tabs
        .iter()
        .find(|tab| tab.target().same(&host("b@x")))
        .expect("the tab")
        .id();
    lose(&fx, b);
    fx.set.poll(&mut fx.tabs);
    let shown = fx.tabs.shown();
    let saved = fx.tabs.tab_set();
    let status = status_of(&fx.tabs, "b@x");
    fx.set.close_all(&mut fx.tabs);
    for effects in [
        fx.tabs.click(id),
        fx.tabs.reconnect(id),
        fx.tabs.open(&host("b@x")),
    ] {
        fx.set.run(&mut fx.tabs, effects);
    }
    fx.advance(60_000);
    let due = fx.tabs.due(fx.clock.get());
    fx.set.run(&mut fx.tabs, due);
    assert_eq!(*fx.world.started.borrow(), ["a@x", "b@x"]);
    assert_eq!(fx.tabs.shown(), shown);
    assert_eq!(fx.tabs.tab_set(), saved);
    assert_eq!(status_of(&fx.tabs, "b@x"), status);
}

#[test]
fn a_click_after_close_all_starts_nothing_once_a_stopped_tab_may_start_again() {
    let (mut fx, _) = fixture(&["a@x", "b@x"], &TabSet::default());
    let id = fx
        .tabs
        .iter()
        .find(|tab| tab.target().same(&host("b@x")))
        .expect("the tab")
        .id();
    let stop = fx.tabs.stop(id);
    fx.set.run(&mut fx.tabs, stop);
    fx.advance(8_000);
    fx.set.poll(&mut fx.tabs);
    assert_eq!(status_of(&fx.tabs, "b@x"), Status::Stopped);
    let shown = fx.tabs.shown();
    let saved = fx.tabs.tab_set();
    fx.set.close_all(&mut fx.tabs);
    let click = fx.tabs.click(id);
    fx.set.run(&mut fx.tabs, click);
    assert_eq!(*fx.world.started.borrow(), ["a@x", "b@x"]);
    assert_eq!(status_of(&fx.tabs, "b@x"), Status::Stopped);
    assert_eq!(fx.tabs.shown(), shown);
    assert_eq!(fx.tabs.tab_set(), saved);
}

#[test]
fn a_click_on_a_live_tab_after_close_all_changes_nothing() {
    let (mut fx, _) = fixture(&["a@x", "b@x"], &TabSet::default());
    let id = fx
        .tabs
        .iter()
        .find(|tab| tab.target().same(&host("b@x")))
        .expect("the tab")
        .id();
    let shown = fx.tabs.shown();
    let saved = fx.tabs.tab_set();
    fx.set.close_all(&mut fx.tabs);
    let click = fx.tabs.click(id);
    assert!(click.is_empty(), "{click:?}");
    fx.set.run(&mut fx.tabs, click);
    let switched = fx.tabs.switch(crate::tabs::SwitchTo::Next);
    assert!(switched.is_empty(), "{switched:?}");
    fx.set.run(&mut fx.tabs, switched);
    assert_eq!(*fx.world.started.borrow(), ["a@x", "b@x"]);
    assert_eq!(fx.tabs.shown(), shown);
    assert_eq!(fx.tabs.tab_set(), saved);
}

#[test]
fn closing_a_tab_while_it_waits_starts_nothing() {
    let (mut fx, _) = fixture(&["a@x", "b@x"], &TabSet::default());
    let b = session_of(&fx.tabs, "b@x");
    lose(&fx, b);
    fx.set.poll(&mut fx.tabs);
    let id = fx
        .tabs
        .iter()
        .find(|tab| tab.target().same(&host("b@x")))
        .expect("the tab")
        .id();
    let effects = fx.tabs.stop(id);
    fx.set.run(&mut fx.tabs, effects);
    fx.advance(60_000);
    fx.set.poll(&mut fx.tabs);
    assert_eq!(fx.world.started.borrow().len(), 2);
    assert_eq!(status_of(&fx.tabs, "b@x"), Status::Stopped);
}

#[test]
fn a_machine_that_does_not_share_is_registered_without_a_clipboard() {
    let (fx, _) = fixture_sharing(
        &["a@x", "b@x"],
        &TabSet::default(),
        Box::new(|target| target.as_str() != "b@x"),
    );
    let (a, b) = (session_of(&fx.tabs, "a@x"), session_of(&fx.tabs, "b@x"));
    let log = fx.world.clip();
    assert!(log.contains(&format!("add {}", a.get())), "{log:?}");
    assert!(
        log.contains(&format!("add {} without a clipboard", b.get())),
        "{log:?}"
    );
}

#[test]
fn the_share_choice_is_asked_again_at_each_connect() {
    let shared = Rc::new(Cell::new(true));
    let (mut fx, _) = fixture_sharing(&["a@x"], &TabSet::default(), {
        let shared = Rc::clone(&shared);
        Box::new(move |_| shared.get())
    });
    let a = session_of(&fx.tabs, "a@x");
    assert_eq!(
        fx.world.clip(),
        [format!("add {}", a.get()), format!("show {}", a.get())]
    );
    shared.set(false);
    lose(&fx, a);
    fx.set.poll(&mut fx.tabs);
    fx.advance(1_500);
    fx.set.poll(&mut fx.tabs);
    let again = session_of(&fx.tabs, "a@x");
    let log = fx.world.clip();
    assert!(
        log.contains(&format!("add {} without a clipboard", again.get())),
        "{log:?}"
    );
}

#[test]
fn reconnect_on_a_running_tab_picks_up_all_next_session_settings_after_close() {
    use crate::cli::DesktopMode;
    use crate::cli::Screen;
    use crate::machine_choices::ChoiceBook;
    use crate::machine_choices::Locks;
    use crate::machine_choices::Rules;
    use crate::session::Colour;
    use crate::settings::Layer;
    use crate::settings::resolve;
    use crate::strip::menu;
    use crate::strip::menu::Command;

    #[derive(Debug, PartialEq, Eq)]
    struct Seen {
        target: String,
        mode: DesktopMode,
        colour: Colour,
        gpu_decode: bool,
        share_clipboard: bool,
    }

    let book = ChoiceBook::default();
    book.borrow_mut().set_screen(&host("a@x"), Screen::Mirror);
    book.borrow_mut().set_share_clipboard(&host("a@x"), false);
    book.borrow_mut().set_sharp_colour(&host("a@x"), false);
    book.borrow_mut().set_gpu_decode(&host("a@x"), true);

    let file = Layer {
        output: Some(Some("DP-1".to_owned())),
        ..Layer::default()
    };
    let resolved = resolve(&Layer::default(), &file).expect("default settings");
    let locks = Locks::new(&Layer::default(), &resolved);
    let rules = Rc::new(Rules::new(resolved, locks, Rc::clone(&book)));

    let world = Rc::new(World::default());
    let route = Arc::new(InputRoute::new());
    let seen: Rc<RefCell<Vec<Seen>>> = Rc::new(RefCell::new(Vec::new()));
    let starter: super::Starter<FakeLink> = {
        let world = Rc::clone(&world);
        let rules = Rc::clone(&rules);
        let seen = Rc::clone(&seen);
        Box::new(move |launch| {
            let connection = rules.connection(&launch.target);
            seen.borrow_mut().push(Seen {
                target: launch.target.to_string(),
                mode: rules.desktop_mode(&launch.target),
                colour: connection.colour(),
                gpu_decode: connection.gpu_decode,
                share_clipboard: connection.share_clipboard,
            });
            world.started.borrow_mut().push(launch.target.to_string());
            let id = launch.session.get();
            let (commands, rx) = tokio::sync::mpsc::unbounded_channel();
            let (tx, events) = mpsc::channel();
            world.commands.borrow_mut().insert(id, rx);
            world.events.borrow_mut().insert(id, tx);
            Ok(FakeLink {
                id,
                world: Rc::clone(&world),
                commands,
                events,
            })
        })
    };
    let clip: Box<dyn ClipSide> = Box::new(FakeClip(Rc::clone(&world)));
    let clock = Rc::new(Cell::new(base()));
    let mut set = SessionSet::new(Arc::clone(&route), Some(clip), starter)
        .with_share_policy({
            let rules = Rc::clone(&rules);
            Box::new(move |machine| rules.shares_clipboard(machine))
        })
        .with_clock({
            let clock = Rc::clone(&clock);
            Box::new(move || clock.get())
        });
    let (mut tabs, effects) = Tabs::start_up(&TabSet::default(), &[host("a@x")]);
    set.run(&mut tabs, effects);
    let old = session_of(&tabs, "a@x");
    world.event(old.get(), connected());
    set.poll(&mut tabs);
    let id = tabs.iter().next().expect("a tab").id();
    assert_eq!(
        *seen.borrow(),
        [Seen {
            target: "a@x".to_owned(),
            mode: DesktopMode::Mirror {
                output: "DP-1".to_owned(),
            },
            colour: Colour::Standard,
            gpu_decode: true,
            share_clipboard: false,
        }]
    );
    assert!(
        world
            .clip()
            .contains(&format!("add {} without a clipboard", old.get()))
    );

    {
        let mut choices = book.borrow_mut();
        choices.set_screen(&host("a@x"), Screen::Own);
        choices.set_share_clipboard(&host("a@x"), true);
        choices.set_sharp_colour(&host("a@x"), true);
        choices.set_gpu_decode(&host("a@x"), false);
    }

    let first = menu::run(Command::Reconnect, id, &mut tabs);
    set.run(&mut tabs, first);
    let second = menu::run(Command::Reconnect, id, &mut tabs);
    assert!(second.is_empty(), "second click before close is idempotent");
    set.run(&mut tabs, second);
    assert!(world.commands_of(old.get()).contains(&"bye".to_owned()));
    assert_eq!(seen.borrow().len(), 1, "waits for old session to finish");

    world.finish(old.get());
    let applied = set.poll(&mut tabs);
    let new = session_of(&tabs, "a@x");
    assert_ne!(new, old);
    assert_eq!(route.target(), Some(new));
    assert_eq!(applied.presented, Some(Presented::Session(new)));
    assert_eq!(applied.ended.len(), 1);
    assert_eq!(applied.ended[0].0, old);
    assert_eq!(
        seen.borrow().as_slice(),
        [
            Seen {
                target: "a@x".to_owned(),
                mode: DesktopMode::Mirror {
                    output: "DP-1".to_owned(),
                },
                colour: Colour::Standard,
                gpu_decode: true,
                share_clipboard: false,
            },
            Seen {
                target: "a@x".to_owned(),
                mode: DesktopMode::Headless,
                colour: Colour::Sharp,
                gpu_decode: false,
                share_clipboard: true,
            },
        ]
    );
    assert!(world.clip().contains(&format!("add {}", new.get())));

    {
        let mut choices = book.borrow_mut();
        choices.set_screen(&host("b@x"), Screen::Own);
        choices.set_share_clipboard(&host("b@x"), false);
        choices.set_sharp_colour(&host("b@x"), true);
        choices.set_gpu_decode(&host("b@x"), false);
    }
    let open_b = tabs.open(&host("b@x"));
    set.run(&mut tabs, open_b);
    let b_session = session_of(&tabs, "b@x");
    assert_eq!(
        seen.borrow().last(),
        Some(&Seen {
            target: "b@x".to_owned(),
            mode: DesktopMode::Headless,
            colour: Colour::Sharp,
            gpu_decode: false,
            share_clipboard: false,
        })
    );
    assert!(
        world
            .clip()
            .contains(&format!("add {} without a clipboard", b_session.get()))
    );
}

#[test]
fn reconnect_restarts_once_after_close_wait_when_old_session_hangs() {
    let (mut fx, _) = fixture(&["a@x"], &TabSet::default());
    let tab = fx.tabs.iter().next().expect("a tab").id();
    let old = session_of(&fx.tabs, "a@x");
    fx.world.event(old.get(), connected());
    fx.set.poll(&mut fx.tabs);

    let effects = fx.tabs.reconnect(tab);
    fx.set.run(&mut fx.tabs, effects);
    assert_eq!(*fx.world.started.borrow(), ["a@x"]);

    let under = super::CLOSE_WAIT.as_millis() - 1;
    fx.advance(u64::try_from(under).expect("close wait fits"));
    fx.set.poll(&mut fx.tabs);
    assert_eq!(*fx.world.started.borrow(), ["a@x"]);

    fx.advance(1);
    let applied = fx.set.poll(&mut fx.tabs);
    assert_eq!(*fx.world.started.borrow(), ["a@x", "a@x"]);
    let new = session_of(&fx.tabs, "a@x");
    assert_ne!(new, old);
    assert_eq!(applied.presented, Some(Presented::Session(new)));

    fx.advance(1_000);
    fx.set.poll(&mut fx.tabs);
    assert_eq!(
        *fx.world.started.borrow(),
        ["a@x", "a@x"],
        "a later poll must not restart again"
    );
}

#[test]
fn immediate_settings_take_effect_without_reconnect() {
    use crate::lock_policy::Change;
    use crate::lock_policy::LockGate;
    use crate::lock_policy::LockPolicy;
    use crate::lock_policy::Marker;
    use crate::lock_policy::Owner;
    use crate::lock_policy::RegError;
    use crate::lock_policy::Registry;
    use crate::lock_policy::StoredMarker;
    use crate::lock_policy::Want;
    use crate::machine_choices::ChoiceBook;
    use crate::machine_choices::Locks;
    use crate::machine_choices::Rules;
    use crate::settings::Layer;
    use crate::settings::resolve;

    struct FakeRegistry {
        value: Option<u32>,
        marker: Option<Marker>,
    }

    impl Registry for FakeRegistry {
        fn set_on(&mut self) -> Result<(), RegError> {
            self.value = Some(1);
            Ok(())
        }
        fn read_value(&mut self) -> Result<Option<u32>, RegError> {
            Ok(self.value)
        }
        fn write_value(&mut self, value: u32) -> Result<(), RegError> {
            self.value = Some(value);
            Ok(())
        }
        fn delete_value(&mut self) -> Result<(), RegError> {
            self.value = None;
            Ok(())
        }
        fn read_marker(&mut self) -> Result<StoredMarker, RegError> {
            Ok(match self.marker {
                Some(marker) => StoredMarker::Complete(marker),
                None => StoredMarker::Absent,
            })
        }
        fn write_marker(&mut self, marker: Marker) -> Result<(), RegError> {
            self.marker = Some(marker);
            Ok(())
        }
        fn delete_marker(&mut self) -> Result<(), RegError> {
            self.marker = None;
            Ok(())
        }
    }

    let (mut fx, _) = fixture(&["a@x"], &TabSet::default());
    let session = session_of(&fx.tabs, "a@x");
    fx.world.event(session.get(), connected());
    fx.set.poll(&mut fx.tabs);
    fx.world.clip();

    fx.set.set_sharing(session, false);
    fx.set.set_sharing(session, true);
    assert_eq!(
        fx.world.clip(),
        [
            format!("sharing {} false", session.get()),
            format!("sharing {} true", session.get()),
        ]
    );
    assert_eq!(session_of(&fx.tabs, "a@x"), session);
    assert_eq!(*fx.world.started.borrow(), ["a@x"]);

    let book = ChoiceBook::default();
    let resolved = resolve(&Layer::default(), &Layer::default()).expect("default settings");
    let locks = Locks::new(&Layer::default(), &resolved);
    let rules = Rules::new(resolved, locks, Rc::clone(&book));
    let before = rules.connection(&host("a@x"));
    let live = before.running(60.0);
    assert!(!before.send_win_l);

    let owner = Owner { pid: 1, start: 1 };
    let policy = LockPolicy::new(
        FakeRegistry {
            value: None,
            marker: None,
        },
        owner,
    );
    let mut gate = LockGate::new(policy);
    assert_eq!(
        gate.set(before.send_win_l, Want::On, true, 0),
        Change::Nothing
    );
    assert!(
        !gate.policy().is_effective(),
        "closed gate keeps lock setting off"
    );

    book.borrow_mut().set_send_win_l(&host("a@x"), true);
    let after = rules.connection(&host("a@x"));
    assert!(after.send_win_l);
    assert!(
        !after.pending(&live, 60.0),
        "send_win_l applies live and never asks to reconnect"
    );
    assert_eq!(gate.set(after.send_win_l, Want::On, true, 10), Change::Set);
    assert!(
        gate.policy().is_effective(),
        "open gate turns lock setting on at once"
    );
    book.borrow_mut().set_send_win_l(&host("a@x"), false);
    let off = rules.connection(&host("a@x"));
    assert_eq!(
        gate.set(off.send_win_l, Want::On, true, 20),
        Change::Cleared
    );
    assert!(
        !gate.policy().is_effective(),
        "closing the gate restores lock setting at once"
    );
}

#[test]
fn shown_session_ending_without_retry_sets_leave_fullscreen_and_retryable_does_not() {
    let (mut fx, _) = fixture(&["a@x", "b@x"], &TabSet::default());
    let (a, b) = (session_of(&fx.tabs, "a@x"), session_of(&fx.tabs, "b@x"));

    fx.world.event(
        b.get(),
        UiEvent::Ended(EndReason::EndedByHost("ended".to_owned())),
    );
    let hidden = fx.set.poll(&mut fx.tabs);
    assert!(
        !hidden.leave_fullscreen,
        "hidden tab giving up keeps fullscreen"
    );

    lose(&fx, a);
    let retryable = fx.set.poll(&mut fx.tabs);
    assert!(
        !retryable.leave_fullscreen,
        "transient drop keeps fullscreen"
    );

    fx.advance(1_500);
    fx.set.poll(&mut fx.tabs);
    let again = session_of(&fx.tabs, "a@x");
    fx.world.event(
        again.get(),
        UiEvent::Ended(EndReason::EndedByHost("ended".to_owned())),
    );
    let gave_up = fx.set.poll(&mut fx.tabs);
    assert!(
        gave_up.leave_fullscreen,
        "shown tab ended by host leaves fullscreen"
    );
}

#[test]
fn exhausting_retries_on_failed_starts_merges_leave_fullscreen() {
    let (mut fx, _) = fixture(&["a@x"], &TabSet::default());
    fx.world.refuse.borrow_mut().insert("a@x".to_owned());
    let a = session_of(&fx.tabs, "a@x");
    lose(&fx, a);
    let first = fx.set.poll(&mut fx.tabs);
    assert!(!first.leave_fullscreen);

    let mut left_fullscreen = false;
    for _ in 0..600 {
        fx.advance(1_000);
        let applied = fx.set.poll(&mut fx.tabs);
        if applied.leave_fullscreen {
            assert!(
                matches!(status_of(&fx.tabs, "a@x"), Status::GaveUp(_)),
                "leave_fullscreen fires only when retries are exhausted"
            );
            left_fullscreen = true;
            break;
        }
    }
    assert!(
        left_fullscreen,
        "exhausting retries through SessionSet::run must set leave_fullscreen"
    );
}
