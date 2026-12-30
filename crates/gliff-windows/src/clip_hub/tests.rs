use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use gliff_transport::clipboard::progress::Progress;
use gliff_transport::clipboard::progress::State;
use tokio::sync::mpsc;
use tokio::sync::oneshot;

use super::ClipHub;
use crate::clip_engine::Command;
use crate::clip_engine::HostEvent;
use crate::clip_link::EngineIn;
use crate::clip_link::Host;
use crate::clip_log::Cause;
use crate::clip_log::RevokeWhy;
use crate::tabs::SessionId;

#[derive(Default)]
struct FakeWindows(Mutex<Vec<String>>);

impl Host for FakeWindows {
    fn event(&self, event: HostEvent) {
        let line = match event {
            HostEvent::RemoteOffer { mime_types, .. } => {
                format!("remote-offer {}", mime_types.join(","))
            }
            HostEvent::ReadLocal {
                mime_type, reply, ..
            } => {
                let _ = reply.send(Ok(b"local".to_vec()));
                format!("read-local {mime_type}")
            }
            HostEvent::Transfer { id, .. } => format!("transfer {id}"),
        };
        crate::sync::lock(&self.0).push(line);
    }
}

impl FakeWindows {
    fn lines(&self) -> Vec<String> {
        crate::sync::lock(&self.0).clone()
    }
}

struct Fixture {
    hub: ClipHub,
    windows: Arc<FakeWindows>,
    input: mpsc::UnboundedSender<EngineIn>,
    hosts: Vec<Arc<dyn Host>>,
    engines: Vec<mpsc::UnboundedReceiver<EngineIn>>,
}

fn fixture(shown: u32) -> Fixture {
    let (hub, input) = ClipHub::new().expect("the router thread");
    let windows = Arc::new(FakeWindows::default());
    hub.attach_windows(windows.clone());
    let mut hosts = Vec::new();
    let mut engines = Vec::new();
    for number in 1..=3 {
        let (tx, rx) = mpsc::unbounded_channel();
        hosts.push(hub.register(SessionId::from_raw(number), tx));
        engines.push(rx);
    }
    hub.show(Some(SessionId::from_raw(shown)));
    Fixture {
        hub,
        windows,
        input,
        hosts,
        engines,
    }
}

fn kinds(rx: &mut mpsc::UnboundedReceiver<EngineIn>) -> Vec<&'static str> {
    let mut out = Vec::new();
    while let Ok(message) = rx.try_recv() {
        out.push(match message {
            EngineIn::Command(Command::RevokeLocal(_)) => "revoke",
            EngineIn::Command(Command::LocalOffer { .. } | Command::RelayOffer { .. }) => "offer",
            EngineIn::Command(Command::FetchMime { .. }) => "fetch",
            EngineIn::Command(Command::FetchFiles { .. }) => "fetch-files",
            EngineIn::Command(Command::CancelTransfer(_)) => "cancel",
            EngineIn::Command(Command::SawServerOffer(_)) => "saw-server",
            EngineIn::Peer(..) => "peer",
            EngineIn::Stop => "stop",
        });
    }
    out
}

fn drained(fixture: &mut Fixture) -> Vec<Vec<&'static str>> {
    let progress = || Progress {
        label: "marker".to_owned(),
        done: 0,
        total: None,
        rate: 0.0,
        state: State::Running,
    };
    for (index, host) in fixture.hosts.iter().enumerate() {
        let local = 1_000_000 + index as u32;
        host.event(HostEvent::Transfer {
            id: local,
            progress: progress(),
        });
    }
    let lines = fixture.windows.lines();
    for line in &lines[lines.len() - fixture.hosts.len()..] {
        let global: u32 = line
            .strip_prefix("transfer ")
            .and_then(|id| id.parse().ok())
            .expect("a transfer line");
        fixture
            .input
            .send(EngineIn::Command(Command::CancelTransfer(global)))
            .expect("send");
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut all: Vec<Vec<&'static str>> = vec![Vec::new(); fixture.engines.len()];
    for (index, engine) in fixture.engines.iter_mut().enumerate() {
        while all[index].last() != Some(&"cancel") {
            all[index].extend(kinds(engine));
            assert!(
                std::time::Instant::now() < deadline,
                "engine {index} never got the marker"
            );
            std::thread::yield_now();
        }
        all[index].pop();
    }
    all
}

fn local_change(fixture: &Fixture) {
    fixture
        .input
        .send(EngineIn::Command(Command::RevokeLocal(
            RevokeWhy::LocalChange,
        )))
        .expect("send");
    fixture
        .input
        .send(EngineIn::Command(Command::LocalOffer {
            mime_types: vec!["text/plain".to_owned()],
            files: Default::default(),
            generation: 1,
        }))
        .expect("send");
}

#[test]
fn a_local_change_revokes_every_engine_and_offers_only_the_shown_one() {
    let mut fx = fixture(2);
    local_change(&fx);
    assert_eq!(
        drained(&mut fx),
        [vec!["revoke"], vec!["revoke", "offer"], vec!["revoke"]]
    );
}

#[test]
fn after_a_switch_the_new_shown_engine_gets_the_offer() {
    let mut fx = fixture(1);
    fx.hub.show(Some(SessionId::from_raw(3)));
    local_change(&fx);
    assert_eq!(
        drained(&mut fx),
        [vec!["revoke"], vec!["revoke"], vec!["revoke", "offer"]]
    );
}

fn relay(fixture: &Fixture) {
    fixture
        .input
        .send(EngineIn::Command(Command::RevokeLocal(
            RevokeWhy::LocalChange,
        )))
        .expect("send");
    fixture
        .input
        .send(EngineIn::Command(Command::RelayOffer {
            mime_types: vec!["text/plain".to_owned()],
            generation: 1,
        }))
        .expect("send");
}

#[test]
fn a_copy_from_one_tab_is_offered_to_the_tab_shown_next() {
    let mut fx = fixture(1);
    offer(&fx.hosts[0], "text/plain");
    fx.hub.show(Some(SessionId::from_raw(2)));
    relay(&fx);
    assert_eq!(
        drained(&mut fx),
        [vec!["revoke"], vec!["revoke", "offer"], vec!["revoke"]]
    );
}

#[test]
fn a_session_is_never_offered_its_own_remote_copy() {
    let mut fx = fixture(1);
    offer(&fx.hosts[0], "text/plain");
    relay(&fx);
    assert_eq!(
        drained(&mut fx),
        [vec!["revoke"], vec!["revoke"], vec!["revoke"]],
        "the owning session must not receive its own copy back"
    );
    fx.hub.show(Some(SessionId::from_raw(2)));
    relay(&fx);
    let _ = drained(&mut fx);
    fx.hub.show(Some(SessionId::from_raw(1)));
    relay(&fx);
    assert_eq!(
        drained(&mut fx),
        [vec!["revoke", "offer"], vec!["revoke"], vec!["revoke"]],
        "after a relay the originating tab is offered the held copy again"
    );
}

#[test]
fn dropping_the_relayed_session_restores_the_held_copy_to_the_owner() {
    let mut fx = fixture(1);
    offer(&fx.hosts[0], "text/plain");
    fx.hub.show(Some(SessionId::from_raw(2)));
    relay(&fx);
    let _ = drained(&mut fx);
    fx.hub.show(None);
    fx.hub.session_gone(SessionId::from_raw(2));
    relay(&fx);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut owner = Vec::new();
    let mut gone = Vec::new();
    while owner.last() != Some(&"offer") || gone.last() != Some(&"stop") {
        owner.extend(kinds(&mut fx.engines[0]));
        gone.extend(kinds(&mut fx.engines[1]));
        assert!(
            std::time::Instant::now() < deadline,
            "restore offer or stop never arrived"
        );
        std::thread::yield_now();
    }
    assert_eq!(
        owner,
        ["revoke", "offer"],
        "with the second session gone the owner is offered the held copy"
    );
    assert_eq!(gone, ["stop"]);
}

#[test]
fn a_local_copy_still_goes_to_the_shown_session_after_a_remote_copy() {
    let mut fx = fixture(1);
    offer(&fx.hosts[0], "text/plain");
    fx.hub.show(Some(SessionId::from_raw(2)));
    local_change(&fx);
    assert_eq!(
        drained(&mut fx),
        [vec!["revoke"], vec!["revoke", "offer"], vec!["revoke"]]
    );
}

fn offer(host: &Arc<dyn Host>, text: &str) {
    host.event(HostEvent::RemoteOffer {
        serial: 1,
        mime_types: vec![text.to_owned()],
        files: Vec::new(),
    });
}

#[test]
fn only_the_shown_sessions_remote_offer_reaches_windows() {
    let fx = fixture(1);
    offer(&fx.hosts[1], "text/background");
    offer(&fx.hosts[0], "text/shown");
    assert_eq!(fx.windows.lines(), ["remote-offer text/shown"]);
}

#[test]
fn a_paste_goes_to_the_owner_after_a_switch() {
    let mut fx = fixture(1);
    offer(&fx.hosts[0], "text/plain");
    fx.hub.show(Some(SessionId::from_raw(2)));
    let (result, _answer) = oneshot::channel();
    fx.input
        .send(EngineIn::Command(Command::FetchMime {
            mime_type: "text/plain".to_owned(),
            serial: 1,
            result,
        }))
        .expect("send");
    assert_eq!(drained(&mut fx), [vec!["fetch"], vec![], vec![]]);
}

#[test]
fn a_paste_with_no_owner_fails_at_once() {
    let fx = fixture(1);
    let (result, answer) = oneshot::channel::<Result<Vec<u8>, Cause>>();
    fx.input
        .send(EngineIn::Command(Command::FetchMime {
            mime_type: "text/plain".to_owned(),
            serial: 1,
            result,
        }))
        .expect("send");
    assert!(
        answer.blocking_recv().is_err(),
        "the reply channel is dropped"
    );
}

#[test]
fn when_the_owner_leaves_its_data_is_withdrawn_and_its_engine_stopped() {
    let mut fx = fixture(1);
    offer(&fx.hosts[0], "text/plain");
    fx.hub.session_gone(SessionId::from_raw(1));
    assert_eq!(
        fx.windows.lines(),
        ["remote-offer text/plain", "remote-offer "],
        "an empty offer withdraws the formats"
    );
    assert_eq!(kinds(&mut fx.engines[0]), ["stop"]);
    let (result, answer) = oneshot::channel::<Result<Vec<u8>, Cause>>();
    fx.input
        .send(EngineIn::Command(Command::FetchMime {
            mime_type: "text/plain".to_owned(),
            serial: 1,
            result,
        }))
        .expect("send");
    assert!(answer.blocking_recv().is_err(), "no owner: fails at once");
}

#[test]
fn sharing_off_stops_both_ways_and_takes_back_only_its_own_offer() {
    let mut fx = fixture(1);
    offer(&fx.hosts[0], "text/plain");
    fx.hub.set_sharing(SessionId::from_raw(2), false);
    assert_eq!(
        fx.windows.lines(),
        ["remote-offer text/plain"],
        "a session that owns nothing takes nothing back"
    );
    fx.hub.set_sharing(SessionId::from_raw(1), false);
    assert_eq!(
        fx.windows.lines(),
        ["remote-offer text/plain", "remote-offer "],
        "the owner's empty offer: Windows clears it only if it is still ours"
    );
    offer(&fx.hosts[0], "text/after");
    assert_eq!(fx.windows.lines().len(), 2, "its new offer is dropped");
    let (reply, answer) = oneshot::channel();
    fx.hosts[0].event(HostEvent::ReadLocal {
        mime_type: "text/plain".to_owned(),
        generation: 1,
        reply,
    });
    assert!(answer.blocking_recv().expect("an answer").is_err());
    local_change(&fx);
    assert_eq!(
        drained(&mut fx),
        [
            vec!["revoke", "saw-server", "revoke"],
            vec!["revoke", "revoke"],
            vec!["revoke"]
        ],
        "each turned-off engine is revoked at once, and offered nothing after"
    );
    fx.hub.set_sharing(SessionId::from_raw(1), true);
    local_change(&fx);
    assert_eq!(
        drained(&mut fx),
        [vec!["revoke", "offer"], vec!["revoke"], vec!["revoke"]]
    );
}

#[test]
fn a_background_session_may_not_read_the_local_clipboard() {
    let fx = fixture(1);
    let (reply, answer) = oneshot::channel();
    fx.hosts[1].event(HostEvent::ReadLocal {
        mime_type: "text/plain".to_owned(),
        generation: 1,
        reply,
    });
    assert!(answer.blocking_recv().expect("an answer").is_err());
    let (reply, answer) = oneshot::channel();
    fx.hosts[0].event(HostEvent::ReadLocal {
        mime_type: "text/plain".to_owned(),
        generation: 1,
        reply,
    });
    assert_eq!(
        answer.blocking_recv().expect("an answer"),
        Ok(b"local".to_vec())
    );
}

#[test]
fn transfers_of_two_engines_get_different_ids_and_a_cancel_finds_its_engine() {
    let mut fx = fixture(1);
    let progress = || Progress {
        label: "x".to_owned(),
        done: 0,
        total: None,
        rate: 0.0,
        state: State::Running,
    };
    for host in &fx.hosts[..2] {
        host.event(HostEvent::Transfer {
            id: 1,
            progress: progress(),
        });
    }
    assert_eq!(fx.windows.lines(), ["transfer 1", "transfer 2"]);
    fx.input
        .send(EngineIn::Command(Command::CancelTransfer(2)))
        .expect("send");
    assert_eq!(drained(&mut fx), [vec![], vec!["cancel"], vec![]]);
}

#[test]
fn events_before_the_windows_thread_is_attached_are_refused_not_lost() {
    let (hub, _input) = ClipHub::new().expect("thread");
    let (tx, _rx) = mpsc::unbounded_channel();
    let host = hub.register(SessionId::from_raw(1), tx);
    let (reply, answer) = oneshot::channel();
    host.event(HostEvent::ReadLocal {
        mime_type: "text/plain".to_owned(),
        generation: 1,
        reply,
    });
    assert!(answer.blocking_recv().expect("an answer").is_err());
}

#[test]
fn revoke_reaches_only_that_engine() {
    let mut fx = fixture(2);
    fx.hub.revoke(SessionId::from_raw(1));
    assert_eq!(kinds(&mut fx.engines[0]), ["revoke"]);
    assert!(kinds(&mut fx.engines[1]).is_empty());
    assert!(kinds(&mut fx.engines[2]).is_empty());
}

#[test]
fn cancel_transfers_cancels_each_of_that_sessions_transfers_by_its_own_id() {
    let mut fx = fixture(1);
    let progress = || Progress {
        label: "x".to_owned(),
        done: 0,
        total: None,
        rate: 0.0,
        state: State::Running,
    };
    for (host, id) in [(0, 1), (0, 2), (1, 1)] {
        fx.hosts[host].event(HostEvent::Transfer {
            id,
            progress: progress(),
        });
    }
    fx.hub.cancel_transfers(SessionId::from_raw(1));
    assert_eq!(kinds(&mut fx.engines[0]), ["cancel", "cancel"]);
    assert!(
        kinds(&mut fx.engines[1]).is_empty(),
        "another session's transfer stays"
    );
    fx.hub.cancel_transfers(SessionId::from_raw(3));
    assert!(kinds(&mut fx.engines[2]).is_empty(), "none to cancel");
}

#[test]
fn another_tabs_empty_offer_never_reaches_windows_or_redirects_a_paste() {
    let mut fx = fixture(1);
    offer(&fx.hosts[0], "text/plain");
    fx.hub.show(Some(SessionId::from_raw(2)));
    fx.hosts[1].event(HostEvent::RemoteOffer {
        serial: 2,
        mime_types: Vec::new(),
        files: Vec::new(),
    });
    assert_eq!(fx.windows.lines(), ["remote-offer text/plain"]);
    let (result, _answer) = oneshot::channel();
    fx.input
        .send(EngineIn::Command(Command::FetchMime {
            mime_type: "text/plain".to_owned(),
            serial: 1,
            result,
        }))
        .expect("send");
    assert_eq!(
        drained(&mut fx),
        [vec!["fetch"], vec!["saw-server"], vec![]]
    );
    fx.hub.show(Some(SessionId::from_raw(1)));
    fx.hosts[0].event(HostEvent::RemoteOffer {
        serial: 3,
        mime_types: Vec::new(),
        files: Vec::new(),
    });
    let offers: Vec<_> = fx
        .windows
        .lines()
        .into_iter()
        .filter(|line| line.starts_with("remote-offer"))
        .collect();
    assert_eq!(offers, ["remote-offer text/plain", "remote-offer "]);
}

#[test]
fn saw_server_offer_routes_to_the_originating_session_even_after_a_tab_switch() {
    let mut fx = fixture(1);
    fx.hosts[0].event(HostEvent::RemoteOffer {
        serial: 42,
        mime_types: vec!["text/plain".to_owned()],
        files: Vec::new(),
    });
    assert_eq!(fx.windows.lines(), ["remote-offer text/plain"]);
    assert!(kinds(&mut fx.engines[0]).is_empty());

    fx.hub.show(Some(SessionId::from_raw(2)));
    fx.input
        .send(EngineIn::Command(Command::SawServerOffer(42)))
        .expect("send");

    let mut seen = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(EngineIn::Command(Command::SawServerOffer(serial))) = fx.engines[0].try_recv() {
            seen.push(serial);
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "session 1 never received SawServerOffer"
        );
        std::thread::yield_now();
    }
    assert_eq!(seen, [42]);
    assert_eq!(drained(&mut fx), [Vec::<&str>::new(), vec![], vec![]]);
}

#[test]
fn dropped_background_remote_offer_sends_saw_server_offer_directly_to_its_engine() {
    let mut fx = fixture(1);
    fx.hosts[1].event(HostEvent::RemoteOffer {
        serial: 9,
        mime_types: vec!["text/plain".to_owned()],
        files: Vec::new(),
    });
    assert!(fx.windows.lines().is_empty());
    assert!(matches!(
        fx.engines[1].try_recv(),
        Ok(EngineIn::Command(Command::SawServerOffer(9)))
    ));
    assert_eq!(drained(&mut fx), [Vec::<&str>::new(), vec![], vec![]]);
}

#[test]
fn remote_offer_before_windows_is_attached_still_updates_seen_server() {
    let (hub, _input) = ClipHub::new().expect("thread");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let host = hub.register(SessionId::from_raw(1), tx);
    host.event(HostEvent::RemoteOffer {
        serial: 5,
        mime_types: vec!["text/plain".to_owned()],
        files: Vec::new(),
    });
    assert!(matches!(
        rx.try_recv(),
        Ok(EngineIn::Command(Command::SawServerOffer(5)))
    ));
    host.event(HostEvent::RemoteOffer {
        serial: 0,
        mime_types: Vec::new(),
        files: Vec::new(),
    });
    assert!(rx.try_recv().is_err());
}

#[test]
fn closed_session_pending_seen_does_not_misroute_same_serial_for_next_session() {
    let mut fx = fixture(1);
    fx.hosts[0].event(HostEvent::RemoteOffer {
        serial: 1,
        mime_types: vec!["text/plain".to_owned()],
        files: Vec::new(),
    });
    fx.hub.session_gone(SessionId::from_raw(1));
    assert_eq!(kinds(&mut fx.engines[0]), ["stop"]);
    fx.hub.show(Some(SessionId::from_raw(2)));
    fx.hosts[1].event(HostEvent::RemoteOffer {
        serial: 1,
        mime_types: vec!["text/plain".to_owned()],
        files: Vec::new(),
    });
    fx.input
        .send(EngineIn::Command(Command::SawServerOffer(1)))
        .expect("send first ack for closed session 1");
    fx.input
        .send(EngineIn::Command(Command::RevokeLocal(
            RevokeWhy::LocalChange,
        )))
        .expect("send fence");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut seen = Vec::new();
    while seen.last() != Some(&"revoke") {
        seen.extend(kinds(&mut fx.engines[1]));
        assert!(
            std::time::Instant::now() < deadline,
            "session 2 never got the fence"
        );
        std::thread::yield_now();
    }
    assert_eq!(
        seen,
        ["revoke"],
        "first SawServerOffer(1) belongs to closed session 1 and must not advance session 2 early"
    );
    fx.input
        .send(EngineIn::Command(Command::SawServerOffer(1)))
        .expect("send second ack for session 2");
    let mut seen = Vec::new();
    while seen.is_empty() {
        seen.extend(kinds(&mut fx.engines[1]));
        assert!(
            std::time::Instant::now() < deadline,
            "session 2 never received its own SawServerOffer(1)"
        );
        std::thread::yield_now();
    }
    assert_eq!(seen, ["saw-server"]);
}

#[test]
fn e2e_clip_empty_remote_offer_drains_pending_seen_for_next_session() {
    let dir =
        std::env::temp_dir().join(format!("gliff-windows-clip-hub-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (hub, input) = ClipHub::new().expect("router thread");
    let (bridge, host) = crate::e2e_clip::E2eClip::start(dir.clone(), input).expect("e2e clip");
    hub.attach_windows(host);

    let (tx1, mut rx1) = mpsc::unbounded_channel();
    let (tx2, mut rx2) = mpsc::unbounded_channel();
    let h1 = hub.register(SessionId::from_raw(1), tx1);
    let h2 = hub.register(SessionId::from_raw(2), tx2);

    hub.show(Some(SessionId::from_raw(1)));
    h1.event(HostEvent::RemoteOffer {
        serial: 1,
        mime_types: vec!["text/plain".to_owned()],
        files: Vec::new(),
    });

    let wait_saw = |rx: &mut mpsc::UnboundedReceiver<EngineIn>, want: u32| -> bool {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            while let Ok(msg) = rx.try_recv() {
                if matches!(msg, EngineIn::Command(Command::SawServerOffer(s)) if s == want) {
                    return true;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    };

    assert!(wait_saw(&mut rx1, 1), "session 1 got initial offer ack");
    h1.event(HostEvent::RemoteOffer {
        serial: 2,
        mime_types: Vec::new(),
        files: Vec::new(),
    });
    let saw_clear = wait_saw(&mut rx1, 2);

    hub.session_gone(SessionId::from_raw(1));
    hub.show(Some(SessionId::from_raw(2)));
    h2.event(HostEvent::RemoteOffer {
        serial: 2,
        mime_types: vec!["text/plain".to_owned()],
        files: Vec::new(),
    });
    let saw2 = wait_saw(&mut rx2, 2);

    bridge.stop();
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(
        (saw_clear, saw2),
        (true, true),
        "empty remote offer must ack SawServerOffer(2) for session 1 and not leak pending_seen into session 2"
    );
}
