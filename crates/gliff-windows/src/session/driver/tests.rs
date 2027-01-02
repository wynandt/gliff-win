use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

use bytes::Bytes;
use gliff_proto::msg::ChromaMode;
use gliff_proto::msg::ClientMsg;
use gliff_proto::msg::Codec;
use gliff_proto::msg::PROTOCOL_VERSION;
use gliff_proto::msg::ServerMsg;
use gliff_proto::msg::SessionInfo;
use gliff_sw::Encoder;
use gliff_sw::EncoderSettings;
use tokio::sync::mpsc;

use super::COALESCE_LIMIT;
use super::DecodeDone;
use super::DecodeReq;
use super::DecodeWorker;
use super::KeyClock;
use super::Out;
use super::RUNTIME_CLOSE_WAIT;
use super::Session;
use super::SessionEnd;
use super::Waker;
use super::close_runtime;
use super::coalesce_motion;
use super::run_was_clean;
use crate::altgr::AltGrFilter;
use crate::altgr::Filtered;
use crate::altgr::Origin;
use crate::altgr::RawKey;
use crate::cli::DesktopMode;
use crate::decode::DecoderKind;
use crate::frame_slot::FrameSlot;
use crate::keymap::Prefix;
use crate::keymap::Press;
use crate::link::Inbound;
use crate::pointer::BTN_LEFT;
use crate::pointer::PointerEvent;
use crate::session::Core;
use crate::session::EndReason;
use crate::session::ResizeReq;
use crate::session::SessionStats;
use crate::session::UiCmd;
use crate::session::resync::Watch;
use crate::ssh::SshSpec;
use crate::yuv::GpuDeviceSlot;
use crate::yuv::YuvFrame;

fn motion(x: f64) -> UiCmd {
    UiCmd::Pointer(PointerEvent::Motion { x, y: 0.0 })
}

fn click(press: Press) -> UiCmd {
    UiCmd::Pointer(PointerEvent::Button {
        button: BTN_LEFT,
        press,
    })
}

fn run(cmds: Vec<UiCmd>) -> Vec<UiCmd> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut cmds = cmds.into_iter();
    let first = cmds.next().expect("at least one command");
    for cmd in cmds {
        tx.send(cmd).expect("the receiver is alive");
    }
    coalesce_motion(first, &mut rx)
}

#[test]
fn a_run_of_motions_becomes_the_last_one() {
    assert_eq!(
        run(vec![motion(1.0), motion(2.0), motion(3.0)]),
        vec![motion(3.0)]
    );
}

#[test]
fn a_button_between_motions_keeps_its_place() {
    assert_eq!(
        run(vec![
            motion(1.0),
            motion(2.0),
            click(Press::Down),
            motion(3.0),
            motion(4.0),
            click(Press::Up),
        ]),
        vec![
            motion(2.0),
            click(Press::Down),
            motion(4.0),
            click(Press::Up)
        ],
        "the pointer is where it was when the button changed"
    );
}

#[test]
fn keys_are_never_merged_or_reordered() {
    assert_eq!(
        run(vec![UiCmd::ReleaseInput, motion(1.0), UiCmd::Bye]),
        vec![UiCmd::ReleaseInput, motion(1.0), UiCmd::Bye]
    );
}

#[test]
fn one_pass_reads_at_most_the_limit() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    for i in 0..COALESCE_LIMIT * 2 {
        tx.send(motion(i as f64)).expect("the receiver is alive");
    }
    let out = coalesce_motion(motion(-1.0), &mut rx);
    assert_eq!(out.len(), 1, "all motions merge");
    assert!(
        rx.try_recv().is_ok(),
        "the pass stopped at the limit and left the rest queued"
    );
}

#[test]
fn the_deadline_is_late_enough_for_the_filter_to_give_up() {
    let arrived = Instant::now();
    let clock = KeyClock {
        time_ms: 1000,
        arrived,
    };
    let mut filter = AltGrFilter::default();
    let down = RawKey {
        vk: 0xa2,
        scan: 0x1d,
        prefix: Prefix::None,
        press: Press::Down,
        time_ms: 1000,
        origin: Origin::Hook,
        injected: false,
    };
    assert_eq!(filter.push(down), Filtered::Hold);
    assert_eq!(
        filter.expire(clock.hook_ms(clock.deadline() - Duration::from_millis(1))),
        None
    );
    assert_eq!(filter.expire(clock.hook_ms(clock.deadline())), Some(down));
}

#[test]
fn the_deadline_is_fixed_by_the_key_not_by_when_it_is_asked() {
    let arrived = Instant::now();
    let clock = KeyClock {
        time_ms: 5,
        arrived,
    };
    assert_eq!(clock.deadline(), clock.deadline());
    assert!(clock.deadline() <= arrived + Duration::from_millis(12));
    assert!(clock.deadline() > arrived + Duration::from_millis(10));
}

#[test]
fn the_hook_clock_wraps_like_the_hook_times_do() {
    let arrived = Instant::now();
    let clock = KeyClock {
        time_ms: u32::MAX - 2,
        arrived,
    };
    assert_eq!(clock.hook_ms(arrived + Duration::from_millis(5)), 2);
}

fn ended(reason: Option<EndReason>, ssh_exit: Option<i32>) -> SessionEnd {
    SessionEnd {
        reason,
        ssh_exit,
        errors: Vec::new(),
        stats: SessionStats::default(),
        slot_dropped: 0,
        stderr_log: None,
    }
}

#[test]
fn a_run_that_never_opened_a_machine_and_was_closed_is_clean() {
    assert!(run_was_clean(0, &[]));
}

#[test]
fn a_run_with_a_session_that_said_bye_and_exited_zero_is_clean() {
    assert!(run_was_clean(0, &[ended(Some(EndReason::Bye), Some(0))]));
}

#[test]
fn a_session_that_never_started_or_ended_badly_is_not_clean() {
    assert!(!run_was_clean(1, &[]));
    assert!(!run_was_clean(0, &[ended(Some(EndReason::Bye), Some(255))]));
    assert!(!run_was_clean(0, &[ended(None, None)]));
}

#[test]
fn a_blocking_read_that_never_returns_cannot_hold_the_session_thread() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    let (_held, never) = std::sync::mpsc::channel::<()>();
    runtime.spawn_blocking(move || never.recv_timeout(Duration::from_secs(20)));
    let started = Instant::now();
    let left = close_runtime(runtime);
    let took = started.elapsed();
    assert!(
        took < RUNTIME_CLOSE_WAIT + Duration::from_secs(1),
        "closing the runtime waited {took:?} for a blocked read"
    );
    assert!(
        left.as_deref()
            .is_some_and(|left| left.contains("still running")),
        "the session end says something was left running: {left:?}"
    );
}

#[test]
fn closing_an_idle_runtime_is_quick_and_reports_nothing() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {});
    let started = Instant::now();
    let left = close_runtime(runtime);
    let took = started.elapsed();
    assert_eq!(left, None, "nothing was left running");
    assert!(
        took < Duration::from_millis(200),
        "an idle runtime closes at once, not after {took:?}"
    );
}

struct NoopWaker;

impl Waker for NoopWaker {
    fn frame(&self) {}
    fn event(&self) {}
}

struct TestSession {
    session: Session,
    out_rx: mpsc::UnboundedReceiver<(ClientMsg, Bytes)>,
    slot: Arc<FrameSlot>,
    _events: std::sync::mpsc::Receiver<crate::session::UiEvent>,
}

fn test_session(decode: DecodeWorker) -> TestSession {
    let (tx, out_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = std::sync::mpsc::channel();
    let slot = Arc::new(FrameSlot::default());
    let stats = Arc::new(Mutex::new(SessionStats::default()));
    let session = Session {
        core: Core::new(ResizeReq {
            width: 640,
            height: 400,
            scale: 1.0,
        }),
        decode,
        tx: Some(tx),
        engine: None,
        out: Out {
            events: event_tx,
            slot: Arc::clone(&slot),
            stats,
            waker: Arc::new(NoopWaker),
        },
        published_maps_revision: 0,
        spec: SshSpec {
            ssh: PathBuf::from("ssh"),
            target: "user@host".parse().expect("valid target"),
            server_path: "gliff-server".to_owned(),
            mode: DesktopMode::Headless,
            max_fps: None,
            log_dir: PathBuf::new(),
            log_tag: None,
        },
        stderr_log: PathBuf::new(),
        reason: None,
        errors: Vec::new(),
        key_clock: None,
        wheel_clock: None,
        watch: Watch::default(),
        colour_since: Instant::now(),
        decode_window: None,
    };
    TestSession {
        session,
        out_rx,
        slot,
        _events: event_rx,
    }
}

fn hello_ack_msg() -> Inbound {
    Inbound {
        msg: ServerMsg::HelloAck {
            version: PROTOCOL_VERSION,
            session: SessionInfo {
                output: "HEADLESS-1".to_owned(),
                headless: true,
            },
            outputs: Vec::new(),
            features: Vec::new(),
        },
        main: Bytes::new(),
        aux: Bytes::new(),
    }
}

fn stream_config_msg(
    width: u32,
    height: u32,
    view_w: u32,
    view_h: u32,
    scale_milli: u32,
) -> Inbound {
    Inbound {
        msg: ServerMsg::StreamConfig {
            width,
            height,
            view_width: view_w,
            view_height: view_h,
            scale_milli,
            codec: Codec::H264,
            fps_cap: 60,
            chroma: ChromaMode::Single420,
            extradata: Vec::new(),
            aux_extradata: None,
            pipeline: None,
        },
        main: Bytes::new(),
        aux: Bytes::new(),
    }
}

fn video_frame_msg(frame_id: u64, keyframe: bool, main: Vec<u8>) -> Inbound {
    Inbound {
        msg: ServerMsg::VideoFrame {
            frame_id,
            pts_us: frame_id * 16_667,
            keyframe,
            damage: Vec::new(),
            data_len: main.len() as u32,
            aux_len: 0,
        },
        main: Bytes::from(main),
        aux: Bytes::new(),
    }
}

#[test]
fn bye_while_decode_in_flight_still_acknowledges_frame_before_bye() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let (req_tx, req_rx) = std::sync::mpsc::channel::<DecodeReq>();
        let (done_tx, done_rx) = mpsc::unbounded_channel::<DecodeDone>();
        let decode = DecodeWorker {
            req_tx: Some(req_tx),
            done_rx,
            thread: None,
            kind: DecoderKind::Cpu,
            has_pending: false,
            in_flight: 0,
        };
        let TestSession {
            mut session,
            mut out_rx,
            ..
        } = test_session(decode);
        let (in_tx, mut in_rx) = mpsc::channel(8);
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

        in_tx
            .send((Instant::now(), Ok(hello_ack_msg())))
            .await
            .expect("hello");
        in_tx
            .send((Instant::now(), Ok(stream_config_msg(64, 64, 64, 64, 1000))))
            .await
            .expect("config");
        in_tx
            .send((
                Instant::now(),
                Ok(video_frame_msg(42, true, vec![0, 0, 1, 0x65])),
            ))
            .await
            .expect("frame");

        let driver = tokio::spawn(async move {
            session.run(&mut in_rx, &mut cmd_rx, None).await;
            session.core.stats().clone()
        });

        let got_decode = tokio::task::spawn_blocking(move || {
            loop {
                match req_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("decode req")
                {
                    DecodeReq::Reset(_) => {
                        let _ = done_tx.send(DecodeDone::Reset {
                            error: None,
                            before: DecoderKind::Cpu,
                            kind: DecoderKind::Cpu,
                            has_pending: false,
                            notes: Vec::new(),
                        });
                    }
                    DecodeReq::Decode { frame_id, .. } => {
                        return (frame_id, done_tx);
                    }
                    DecodeReq::Flush => {}
                }
            }
        })
        .await
        .expect("decode worker recv");
        assert_eq!(got_decode.0, 42, "frame 42 entered the decode worker");

        cmd_tx
            .send(UiCmd::Bye)
            .expect("send Bye while decode is in flight");
        tokio::time::sleep(Duration::from_millis(20)).await;

        let frame = YuvFrame::solid((64, 64), [128, 128, 128]).expect("solid frame");
        let _ = got_decode.1.send(DecodeDone::Decoded {
            frame_id: 42,
            result: Ok(Some(frame)),
            decode_ms: 0.5,
            before: DecoderKind::Cpu,
            kind: DecoderKind::Cpu,
            has_pending: false,
            notes: Vec::new(),
        });

        let stats = driver.await.expect("session finished");
        let mut sent = Vec::new();
        while let Ok((msg, _)) = out_rx.try_recv() {
            sent.push(msg);
        }
        let ack_pos = sent
            .iter()
            .position(|m| matches!(m, ClientMsg::FrameAck { frame_id: 42, .. }));
        let bye_pos = sent.iter().position(|m| matches!(m, ClientMsg::Bye));
        assert_eq!(
            stats.acks, stats.frames,
            "every received frame must be acknowledged before Bye (acks={}, frames={})",
            stats.acks, stats.frames
        );
        assert!(
            matches!((ack_pos, bye_pos), (Some(a), Some(b)) if a < b),
            "FrameAck(42) must be sent before Bye: {sent:?}"
        );
    });
}

#[test]
fn skipped_pframes_after_gpu_device_reset_do_not_shift_geometry_or_frame_id() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let mut encoder = Encoder::new(
            EncoderSettings {
                width: 64,
                height: 64,
                bitrate: 500_000,
                framerate: 30,
            },
            false,
        )
        .expect("OpenH264 encoder");
        let bgra = vec![128u8; 64 * 64 * 4];
        let idr1 = encoder.encode_bgra(&bgra, true).expect("idr1").main;
        let p2 = encoder.encode_bgra(&bgra, false).expect("p2").main;
        let p3 = encoder.encode_bgra(&bgra, false).expect("p3").main;
        let idr4 = encoder.encode_bgra(&bgra, true).expect("idr4").main;
        assert!(!crate::h264::has_sps(&p2), "p2 must not carry an SPS");
        assert!(!crate::h264::has_sps(&p3), "p3 must not carry an SPS");
        assert!(crate::h264::has_sps(&idr4), "idr4 must carry an SPS");

        let gpu_slot = GpuDeviceSlot::new(None);
        let (decode, _notes) =
            DecodeWorker::start(true, Some(gpu_slot.clone())).expect("decode worker");
        let TestSession {
            mut session,
            mut out_rx,
            slot,
            ..
        } = test_session(decode);
        let (in_tx, mut in_rx) = mpsc::channel(16);
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

        let driver = tokio::spawn(async move {
            session.run(&mut in_rx, &mut cmd_rx, None).await;
            session.decode.stop();
        });

        in_tx.send((Instant::now(), Ok(hello_ack_msg()))).await.expect("hello");
        in_tx
            .send((Instant::now(), Ok(stream_config_msg(64, 64, 640, 400, 1000))))
            .await
            .expect("config 1");
        in_tx
            .send((Instant::now(), Ok(video_frame_msg(1, true, idr1))))
            .await
            .expect("idr 1");

        async fn wait_picture(slot: &FrameSlot) -> crate::session::Picture {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if let Some(pic) = slot.take() {
                    return pic;
                }
                assert!(Instant::now() < deadline, "timed out waiting for picture");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }

        let first = wait_picture(&slot).await;
        assert_eq!(first.frame_id, 1, "first IDR carries frame_id 1");
        assert_eq!(first.geometry.view, (640, 400), "first IDR carries initial view");

        gpu_slot.set(None);
        in_tx
            .send((Instant::now(), Ok(video_frame_msg(2, false, p2))))
            .await
            .expect("p2 after reset");
        in_tx
            .send((Instant::now(), Ok(video_frame_msg(3, false, p3))))
            .await
            .expect("p3 while awaiting IDR");
        in_tx
            .send((Instant::now(), Ok(stream_config_msg(64, 64, 1280, 720, 1500))))
            .await
            .expect("config 2 (scale/view change, decoder kept)");
        in_tx
            .send((Instant::now(), Ok(video_frame_msg(4, true, idr4))))
            .await
            .expect("idr 4");

        let recovered = wait_picture(&slot).await;
        assert_eq!(
            recovered.frame_id, 4,
            "IDR after skipped P-frames must carry its own frame_id 4, not a skipped P-frame's"
        );
        assert_eq!(
            recovered.geometry.view,
            (1280, 720),
            "IDR after skipped P-frames must carry the new geometry, not the stale pre-resize view"
        );

        cmd_tx.send(UiCmd::Bye).expect("bye");
        driver.await.expect("driver exited");

        let mut keyframe_reqs = 0usize;
        while let Ok((msg, _)) = out_rx.try_recv() {
            if matches!(msg, ClientMsg::RequestKeyframe) {
                keyframe_reqs += 1;
            }
        }
        assert!(
            keyframe_reqs >= 2,
            "both skipped P-frames after GPU device reset should request a keyframe, got {keyframe_reqs}"
        );
    });
}

#[test]
fn a_decode_thread_panic_preserves_its_message() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let (req_tx, req_rx) = std::sync::mpsc::channel::<DecodeReq>();
        let (done_tx, done_rx) = mpsc::unbounded_channel::<DecodeDone>();
        let thread = std::thread::spawn(move || {
            let _hold = done_tx;
            if let Ok(DecodeReq::Reset(_)) = req_rx.recv() {
                panic!("boom inside decode");
            }
        });
        let decode = DecodeWorker {
            req_tx: Some(req_tx),
            done_rx,
            thread: Some(thread),
            kind: DecoderKind::Cpu,
            has_pending: false,
            in_flight: 0,
        };
        let TestSession { mut session, .. } = test_session(decode);
        let (in_tx, mut in_rx) = mpsc::channel(8);
        let (_cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

        in_tx
            .send((Instant::now(), Ok(hello_ack_msg())))
            .await
            .expect("hello");
        in_tx
            .send((Instant::now(), Ok(stream_config_msg(64, 64, 64, 64, 1000))))
            .await
            .expect("config");

        session.run(&mut in_rx, &mut cmd_rx, None).await;
        match &session.reason {
            Some(EndReason::Link(msg)) => assert!(
                msg.contains("boom inside decode"),
                "expected panic message in EndReason::Link, got: {msg}"
            ),
            other => panic!("expected EndReason::Link with panic text, got: {other:?}"),
        }
    });
}

#[test]
fn request_keyframe_ui_cmd_requests_idr_only_while_streaming() {
    let mut core = Core::new(ResizeReq {
        width: 640,
        height: 400,
        scale: 1.0,
    });
    assert!(
        core.on_ui(UiCmd::RequestKeyframe).is_empty(),
        "RequestKeyframe before streaming must not send anything"
    );
    let _ = core.on_server(hello_ack_msg().msg, Bytes::new(), Bytes::new());
    let _ = core.on_server(
        stream_config_msg(64, 64, 64, 64, 1000).msg,
        Bytes::new(),
        Bytes::new(),
    );
    let actions = core.on_ui(UiCmd::RequestKeyframe);
    assert!(
        actions.iter().any(|a| matches!(
            a,
            crate::session::Action::Send(ClientMsg::RequestKeyframe, _)
        )),
        "RequestKeyframe while streaming must send ClientMsg::RequestKeyframe: {actions:?}"
    );
}

#[test]
fn reset_rebinds_gpu_device_before_next_decode() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let mut encoder = Encoder::new(
            EncoderSettings {
                width: 64,
                height: 64,
                bitrate: 500_000,
                framerate: 30,
            },
            false,
        )
        .expect("OpenH264 encoder");
        let bgra = vec![128u8; 64 * 64 * 4];
        let idr = encoder.encode_bgra(&bgra, true).expect("idr").main;

        let gpu_slot = GpuDeviceSlot::new(None);
        let (mut decode, _init_notes) =
            DecodeWorker::start(true, Some(gpu_slot.clone())).expect("decode worker");

        gpu_slot.set(None);
        decode.send(DecodeReq::Reset(ChromaMode::Single420));
        let reset_done = decode.recv().await.expect("reset done");
        match reset_done {
            DecodeDone::Reset { error, notes, .. } => {
                assert!(error.is_none(), "reset succeeded: {error:?}");
                assert!(
                    !notes.is_empty(),
                    "Reset after GPU device replacement must rebind immediately instead of resetting on the stale device"
                );
            }
            _ => panic!("expected DecodeDone::Reset"),
        }

        decode.send(DecodeReq::Decode {
            frame_id: 1,
            main: Bytes::from(idr),
            aux: Bytes::new(),
        });
        let decode_done = decode.recv().await.expect("decode done");
        match decode_done {
            DecodeDone::Decoded { result, notes, .. } => {
                assert!(result.is_ok(), "IDR after Reset decoded cleanly: {result:?}");
                assert!(
                    notes.is_empty(),
                    "Decode after a Reset that already rebound must not rebind a second time: {notes:?}"
                );
            }
            _ => panic!("expected DecodeDone::Decoded"),
        }
        decode.stop();
    });
}

#[test]
fn pframe_after_gpu_rebinding_reset_waits_for_idr() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let mut encoder = Encoder::new(
            EncoderSettings {
                width: 64,
                height: 64,
                bitrate: 500_000,
                framerate: 30,
            },
            false,
        )
        .expect("OpenH264 encoder");
        let bgra = vec![128u8; 64 * 64 * 4];
        let _idr1 = encoder.encode_bgra(&bgra, true).expect("idr1").main;
        let pframe = encoder.encode_bgra(&bgra, false).expect("pframe").main;
        assert!(
            !crate::h264::has_sps(&pframe),
            "test fixture requires a non-SPS P-frame"
        );
        let idr2 = encoder.encode_bgra(&bgra, true).expect("idr2").main;
        assert!(
            crate::h264::has_sps(&idr2),
            "test fixture requires an SPS-bearing IDR"
        );

        let gpu_slot = GpuDeviceSlot::new(None);
        let (mut decode, _init_notes) =
            DecodeWorker::start(true, Some(gpu_slot.clone())).expect("decode worker");

        gpu_slot.set(None);
        decode.send(DecodeReq::Reset(ChromaMode::Single420));
        match decode.recv().await.expect("reset done") {
            DecodeDone::Reset { error, .. } => {
                assert!(error.is_none(), "reset succeeded: {error:?}");
            }
            _ => panic!("expected DecodeDone::Reset"),
        }

        decode.send(DecodeReq::Decode {
            frame_id: 1,
            main: Bytes::from(pframe),
            aux: Bytes::new(),
        });
        match decode.recv().await.expect("pframe done") {
            DecodeDone::Decoded { result, .. } => match result {
                Err(crate::decode::DecodeError::Gpu(msg)) if msg.contains("awaiting keyframe") => {}
                other => panic!(
                    "P-frame after GPU-rebinding Reset must wait for an IDR keyframe, got {other:?}"
                ),
            },
            _ => panic!("expected DecodeDone::Decoded"),
        }

        decode.send(DecodeReq::Decode {
            frame_id: 2,
            main: Bytes::from(idr2),
            aux: Bytes::new(),
        });
        match decode.recv().await.expect("idr done") {
            DecodeDone::Decoded { result, notes, .. } => {
                assert!(
                    matches!(result, Ok(Some(_))),
                    "subsequent IDR after waiting must decode cleanly: {result:?}"
                );
                assert!(
                    notes.is_empty(),
                    "IDR after GPU-rebinding Reset must not rebind a second time: {notes:?}"
                );
            }
            _ => panic!("expected DecodeDone::Decoded"),
        }
        decode.stop();
    });
}

#[test]
fn write_loop_coalesces_queued_messages_into_one_write() {
    use std::io;
    use std::pin::Pin;
    use std::task::Context;
    use std::task::Poll;

    use gliff_proto::msg::ClientMsg;
    use gliff_transport::Framed;
    use tokio::io::AsyncWrite;

    struct CountingWriter {
        bytes: Vec<u8>,
        writes: usize,
        flushes: usize,
    }

    impl AsyncWrite for CountingWriter {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.writes += 1;
            self.bytes.extend_from_slice(buf);
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.flushes += 1;
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let shared = Arc::new(Mutex::new(CountingWriter {
            bytes: Vec::new(),
            writes: 0,
            flushes: 0,
        }));
        struct SharedSink(Arc<Mutex<CountingWriter>>);
        impl AsyncWrite for SharedSink {
            fn poll_write(
                self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<io::Result<usize>> {
                Pin::new(&mut *crate::sync::lock(&self.0)).poll_write(cx, buf)
            }
            fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Pin::new(&mut *crate::sync::lock(&self.0)).poll_flush(cx)
            }
            fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Pin::new(&mut *crate::sync::lock(&self.0)).poll_shutdown(cx)
            }
        }

        let (tx, rx) = mpsc::unbounded_channel();
        for i in 0..16u32 {
            tx.send((
                ClientMsg::PointerMotion {
                    x: f64::from(i),
                    y: f64::from(i * 2),
                },
                Bytes::new(),
            ))
            .expect("send");
        }
        drop(tx);
        super::write_loop(SharedSink(Arc::clone(&shared)), rx)
            .await
            .expect("write_loop");

        let (writes, flushes, bytes) = {
            let sink = crate::sync::lock(&shared);
            (sink.writes, sink.flushes, sink.bytes.clone())
        };
        assert_eq!(
            writes, 1,
            "16 queued small messages must coalesce into 1 underlying write"
        );
        assert_eq!(
            flushes, 1,
            "16 queued small messages must flush once when the burst drains"
        );

        let mut reader = Framed::new(&bytes[..]);
        for i in 0..16u32 {
            let msg: ClientMsg = reader.read_msg().await.expect("decode");
            assert_eq!(
                msg,
                ClientMsg::PointerMotion {
                    x: f64::from(i),
                    y: f64::from(i * 2),
                }
            );
        }
    });
}

#[test]
fn write_loop_coalesces_single_message_with_payload_without_vectored_io() {
    use std::io;
    use std::pin::Pin;
    use std::task::Context;
    use std::task::Poll;

    use gliff_proto::msg::ClientMsg;
    use gliff_transport::Framed;
    use tokio::io::AsyncWrite;

    struct NonVectoredWriter {
        bytes: Vec<u8>,
        writes: usize,
        flushes: usize,
    }

    impl AsyncWrite for NonVectoredWriter {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.writes += 1;
            self.bytes.extend_from_slice(buf);
            Poll::Ready(Ok(buf.len()))
        }

        fn is_write_vectored(&self) -> bool {
            false
        }

        fn poll_flush(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.flushes += 1;
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    struct SharedNonVectored(Arc<Mutex<NonVectoredWriter>>);

    impl AsyncWrite for SharedNonVectored {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Pin::new(&mut *crate::sync::lock(&self.0)).poll_write(cx, buf)
        }

        fn is_write_vectored(&self) -> bool {
            false
        }

        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut *crate::sync::lock(&self.0)).poll_flush(cx)
        }

        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut *crate::sync::lock(&self.0)).poll_shutdown(cx)
        }
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let shared = Arc::new(Mutex::new(NonVectoredWriter {
            bytes: Vec::new(),
            writes: 0,
            flushes: 0,
        }));
        let payload = Bytes::from(vec![0x5Au8; 1024]);
        let (tx, rx) = mpsc::unbounded_channel();
        tx.send((
            ClientMsg::ClipboardData {
                id: 7,
                offset: 0,
                data_len: payload.len() as u32,
                done: true,
            },
            payload.clone(),
        ))
        .expect("send");
        drop(tx);
        super::write_loop(SharedNonVectored(Arc::clone(&shared)), rx)
            .await
            .expect("write_loop");

        let (writes, flushes, bytes) = {
            let sink = crate::sync::lock(&shared);
            (sink.writes, sink.flushes, sink.bytes.clone())
        };
        assert_eq!(
            writes, 1,
            "single header+CBOR+payload message must coalesce into 1 write even without poll_write_vectored"
        );
        assert_eq!(flushes, 1);

        let mut reader = Framed::new(&bytes[..]);
        let msg: ClientMsg = reader.read_msg().await.expect("decode msg");
        assert_eq!(
            msg,
            ClientMsg::ClipboardData {
                id: 7,
                offset: 0,
                data_len: payload.len() as u32,
                done: true,
            }
        );
        let got_payload = reader
            .read_payload(payload.len() as u32)
            .await
            .expect("payload");
        assert_eq!(got_payload, payload);
    });
}

#[test]
fn write_loop_over_duplex_delivers_large_burst_and_payloads_in_order() {
    use gliff_proto::msg::ClientMsg;
    use gliff_transport::Framed;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let (client_write, server_read) = tokio::io::duplex(16 * 1024);
        let (tx, rx) = mpsc::unbounded_channel();
        let writer = tokio::spawn(super::write_loop(client_write, rx));

        let burst_count = 100u32;
        let payload_a = Bytes::from(vec![0xABu8; 4096]);
        let payload_b = Bytes::from(vec![0xCDu8; 2048]);
        for i in 0..burst_count {
            tx.send((
                ClientMsg::PointerMotion {
                    x: f64::from(i),
                    y: f64::from(i) * 0.5,
                },
                Bytes::new(),
            ))
            .expect("send motion");
        }
        tx.send((
            ClientMsg::ClipboardData {
                id: 1,
                offset: 0,
                data_len: payload_a.len() as u32,
                done: false,
            },
            payload_a.clone(),
        ))
        .expect("send payload a");
        tx.send((
            ClientMsg::ClipboardData {
                id: 1,
                offset: payload_a.len() as u64,
                data_len: payload_b.len() as u32,
                done: true,
            },
            payload_b.clone(),
        ))
        .expect("send payload b");
        tx.send((ClientMsg::Bye, Bytes::new())).expect("send bye");
        drop(tx);

        let mut reader = Framed::new(server_read);
        for i in 0..burst_count {
            let msg: ClientMsg = reader.read_msg().await.expect("read motion");
            assert_eq!(
                msg,
                ClientMsg::PointerMotion {
                    x: f64::from(i),
                    y: f64::from(i) * 0.5,
                }
            );
        }
        let msg_a: ClientMsg = reader.read_msg().await.expect("read clip a");
        assert_eq!(
            msg_a,
            ClientMsg::ClipboardData {
                id: 1,
                offset: 0,
                data_len: payload_a.len() as u32,
                done: false,
            }
        );
        assert_eq!(
            reader
                .read_payload(payload_a.len() as u32)
                .await
                .expect("body a"),
            payload_a
        );
        let msg_b: ClientMsg = reader.read_msg().await.expect("read clip b");
        assert_eq!(
            msg_b,
            ClientMsg::ClipboardData {
                id: 1,
                offset: payload_a.len() as u64,
                data_len: payload_b.len() as u32,
                done: true,
            }
        );
        assert_eq!(
            reader
                .read_payload(payload_b.len() as u32)
                .await
                .expect("body b"),
            payload_b
        );
        let bye: ClientMsg = reader.read_msg().await.expect("read bye");
        assert_eq!(bye, ClientMsg::Bye);

        writer.await.expect("writer join").expect("writer ok");
    });
}
