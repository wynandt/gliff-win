use gliff_proto::msg::ERROR_ENDED_BY_HOST;
use gliff_proto::msg::OutputInfo;

use super::Action;
use super::Bytes;
use super::ChromaMode;
use super::ClientMsg;
use super::ClipboardMsg;
use super::Codec;
use super::Colour;
use super::ColourCounts;
use super::Core;
use super::DecodeError;
use super::Decoded;
use super::DecoderChange;
use super::EndReason;
use super::Geometry;
use super::PROTOCOL_VERSION;
use super::Picture;
use super::ResizeReq;
use super::ServerMsg;
use super::SessionInfo;
use super::StreamInfo;
use super::UiCmd;
use super::UiEvent;
use super::VideoPipeline;
use super::YuvFrame;
use crate::yuv::PooledBuf;
use crate::yuv::Sampling;

const PANEL: ResizeReq = ResizeReq {
    width: 3840,
    height: 2400,
    scale: 1.0,
};

fn hello_ack(version: u16) -> ServerMsg {
    hello_ack_of(version, true, "gliff-1234")
}

fn hello_ack_of(version: u16, headless: bool, output: &str) -> ServerMsg {
    hello_ack_listing(version, headless, output, Vec::new())
}

fn hello_ack_listing(
    version: u16,
    headless: bool,
    output: &str,
    features: Vec<String>,
) -> ServerMsg {
    ServerMsg::HelloAck {
        version,
        session: SessionInfo {
            headless,
            output: output.to_owned(),
        },
        outputs: vec![OutputInfo {
            name: output.to_owned(),
            width: 1920,
            height: 1080,
            scale_milli: 1000,
        }],
        features,
    }
}

fn config(stream: (u32, u32), view: (u32, u32), scale_milli: u32, fps_cap: u32) -> ServerMsg {
    ServerMsg::StreamConfig {
        codec: Codec::H264,
        chroma: ChromaMode::Single420,
        pipeline: Some(VideoPipeline::Gpu),
        width: stream.0,
        height: stream.1,
        scale_milli,
        extradata: Vec::new(),
        aux_extradata: None,
        view_width: view.0,
        view_height: view.1,
        fps_cap,
    }
}

fn frame(frame_id: u64) -> ServerMsg {
    ServerMsg::VideoFrame {
        frame_id,
        pts_us: frame_id * 16_667,
        keyframe: frame_id == 0,
        damage: Vec::new(),
        data_len: 4,
        aux_len: 0,
    }
}

fn au() -> Bytes {
    Bytes::from_static(&[0, 0, 0, 1])
}

fn picture(width: u32) -> YuvFrame {
    YuvFrame::solid((width, 2), [16, 128, 128]).expect("an even test picture")
}

fn sw_error() -> DecodeError {
    DecodeError::OpenH264(openh264::Error::msg("test"))
}

fn done(frame_id: u64, result: Result<Option<YuvFrame>, DecodeError>) -> Decoded {
    Decoded {
        frame_id,
        result,
        decode_ms: 2.0,
        now_ms: 1_000 + frame_id,
    }
}

fn ack(frame_id: u64) -> Action {
    Action::Send(
        ClientMsg::FrameAck {
            frame_id,
            decoded_at_ms: 1_000 + frame_id,
        },
        Bytes::new(),
    )
}

fn send(msg: ClientMsg) -> Action {
    Action::Send(msg, Bytes::new())
}

const G1080: Geometry = Geometry {
    stream: (1920, 1080),
    view: (1920, 1080),
    scale_milli: 1000,
};

fn streaming() -> Core {
    let mut core = Core::new(PANEL);
    let _ = core.on_server(hello_ack(PROTOCOL_VERSION), Bytes::new(), Bytes::new());
    let _ = core.on_server(
        config((1920, 1080), (1920, 1080), 1000, 30),
        Bytes::new(),
        Bytes::new(),
    );
    core
}

fn ended(actions: &[Action]) -> Option<&EndReason> {
    actions.iter().find_map(|a| match a {
        Action::Ui(UiEvent::Ended(reason)) => Some(reason),
        _ => None,
    })
}

#[test]
fn hello_ack_reports_connected_then_sends_the_initial_resize() {
    let mut core = Core::new(PANEL);
    let actions = core.on_server(hello_ack(PROTOCOL_VERSION), Bytes::new(), Bytes::new());
    assert_eq!(
        actions,
        vec![
            Action::Ui(UiEvent::Connected(SessionInfo {
                headless: true,
                output: "gliff-1234".to_owned(),
            })),
            send(ClientMsg::Resize {
                width: 3840,
                height: 2400,
                scale: 1.0
            }),
        ],
        "HelloAck must surface the session and ask for the panel size"
    );
    assert_eq!(core.stats().resizes_sent, 1, "one Resize counted");
}

#[test]
fn hello_ack_with_another_version_ends_incompatible() {
    let mut core = Core::new(PANEL);
    let actions = core.on_server(hello_ack(PROTOCOL_VERSION + 1), Bytes::new(), Bytes::new());
    assert_eq!(
        ended(&actions),
        Some(&EndReason::Incompatible(
            "Client version is too old".to_owned()
        )),
        "a newer server must end the session as incompatible: {actions:?}"
    );
    assert!(core.is_ended(), "core must be ended");
    assert!(
        !actions.iter().any(|a| matches!(a, Action::Send(..))),
        "nothing may be sent to an incompatible server: {actions:?}"
    );
}

#[test]
fn ping_is_answered_in_every_phase() {
    let mut core = Core::new(PANEL);
    let pong = |t| vec![send(ClientMsg::Pong { t })];
    assert_eq!(
        core.on_server(ServerMsg::Ping { t: 1 }, Bytes::new(), Bytes::new()),
        pong(1),
        "before HelloAck"
    );
    let _ = core.on_server(hello_ack(PROTOCOL_VERSION), Bytes::new(), Bytes::new());
    assert_eq!(
        core.on_server(ServerMsg::Ping { t: 2 }, Bytes::new(), Bytes::new()),
        pong(2),
        "between HelloAck and StreamConfig"
    );
    let _ = core.on_server(
        config((1920, 1080), (1920, 1080), 1000, 30),
        Bytes::new(),
        Bytes::new(),
    );
    assert_eq!(
        core.on_server(ServerMsg::Ping { t: 3 }, Bytes::new(), Bytes::new()),
        pong(3),
        "while streaming"
    );
}

#[test]
fn stream_config_before_hello_ack_ends_the_link() {
    let mut core = Core::new(PANEL);
    let actions = core.on_server(
        config((1920, 1080), (1920, 1080), 1000, 30),
        Bytes::new(),
        Bytes::new(),
    );
    assert!(
        matches!(ended(&actions), Some(EndReason::Link(m)) if m.contains("before StreamConfig")),
        "upstream bails on a config before HelloAck: {actions:?}"
    );
}

#[test]
fn first_config_resets_the_decoder_and_reports_geometry() {
    let mut core = Core::new(PANEL);
    let _ = core.on_server(hello_ack(PROTOCOL_VERSION), Bytes::new(), Bytes::new());
    let actions = core.on_server(
        config((1920, 1080), (1920, 1080), 1000, 30),
        Bytes::new(),
        Bytes::new(),
    );
    assert_eq!(
        actions,
        vec![
            Action::ResetDecoder(ChromaMode::Single420),
            Action::Ui(UiEvent::StreamConfig(StreamInfo {
                geometry: G1080,
                fps_cap: 30,
                chroma: ChromaMode::Single420,
                pipeline: Some(VideoPipeline::Gpu),
                decoder: DecoderChange::Reset,
            })),
        ],
        "first config"
    );
    assert_eq!(
        (core.stats().configs, core.stats().resets),
        (1, 1),
        "counted"
    );
}

#[test]
fn pace_only_and_scale_only_configs_keep_the_decoder() {
    let mut core = streaming();
    let pace = core.on_server(
        config((1920, 1080), (1920, 1080), 1000, 60),
        Bytes::new(),
        Bytes::new(),
    );
    assert!(
        !pace.contains(&Action::ResetDecoder(ChromaMode::Single420)),
        "an fps-only config must not reset: {pace:?}"
    );
    let scale = core.on_server(
        config((1920, 1080), (3840, 2160), 2000, 60),
        Bytes::new(),
        Bytes::new(),
    );
    assert!(
        !scale.contains(&Action::ResetDecoder(ChromaMode::Single420)),
        "a scale-only config must not reset: {scale:?}"
    );
    assert!(
        matches!(
            scale.as_slice(),
            [Action::Ui(UiEvent::StreamConfig(StreamInfo {
                decoder: DecoderChange::Kept,
                fps_cap: 60,
                ..
            }))]
        ),
        "scale-only config reported as kept: {scale:?}"
    );
    assert_eq!(core.stats().resets, 1, "only the first config reset");
}

#[test]
fn a_new_stream_size_resets_and_clears_the_fifo() {
    let mut core = streaming();
    let _ = core.on_server(frame(0), au(), Bytes::new());
    let _ = core.decoded(done(0, Ok(None)));
    let actions = core.on_server(
        config((3840, 2400), (3840, 2400), 1000, 30),
        Bytes::new(),
        Bytes::new(),
    );
    assert_eq!(
        actions.first(),
        Some(&Action::ResetDecoder(ChromaMode::Single420)),
        "size change resets: {actions:?}"
    );
    let _ = core.on_server(frame(1), au(), Bytes::new());
    let out = core.decoded(done(1, Ok(Some(picture(3840)))));
    assert!(
        matches!(out.as_slice(), [_, Action::Present(Picture { frame_id: 1, geometry, .. })] if geometry.stream == (3840, 2400)),
        "picture after reset must be the new unit's: {out:?}"
    );
}

#[test]
fn invalid_or_unsupported_configs_end_the_link() {
    for (name, msg) in [
        ("odd width", config((1921, 1080), (1921, 1080), 1000, 30)),
        ("too tall", config((1920, 4098), (1920, 4098), 1000, 30)),
        ("zero", config((0, 1080), (0, 1080), 1000, 30)),
        (
            "Dual420 was not advertised",
            ServerMsg::StreamConfig {
                codec: Codec::H264,
                chroma: ChromaMode::Dual420,
                pipeline: None,
                width: 1920,
                height: 1080,
                scale_milli: 1000,
                extradata: Vec::new(),
                aux_extradata: None,
                view_width: 1920,
                view_height: 1080,
                fps_cap: 30,
            },
        ),
        (
            "H265 was not advertised",
            ServerMsg::StreamConfig {
                codec: Codec::H265,
                chroma: ChromaMode::Single420,
                pipeline: None,
                width: 1920,
                height: 1080,
                scale_milli: 1000,
                extradata: Vec::new(),
                aux_extradata: None,
                view_width: 1920,
                view_height: 1080,
                fps_cap: 30,
            },
        ),
    ] {
        let mut core = streaming();
        let actions = core.on_server(msg, Bytes::new(), Bytes::new());
        assert!(
            matches!(ended(&actions), Some(EndReason::Link(_))),
            "{name}: must end the link: {actions:?}"
        );
        assert!(
            !actions.contains(&Action::ResetDecoder(ChromaMode::Single420)),
            "{name}: no reset: {actions:?}"
        );
    }
}

#[test]
fn sharp_colour_decodes_dual420_pairs_and_falls_back_to_single420() {
    let mut core = Core::new(PANEL).with_colour(Colour::Sharp);
    let _ = core.on_server(hello_ack(PROTOCOL_VERSION), Bytes::new(), Bytes::new());
    let dual = ServerMsg::StreamConfig {
        codec: Codec::H264,
        chroma: ChromaMode::Dual420,
        pipeline: Some(VideoPipeline::Gpu),
        width: 1920,
        height: 1080,
        scale_milli: 1000,
        extradata: Vec::new(),
        aux_extradata: Some(Vec::new()),
        view_width: 1920,
        view_height: 1080,
        fps_cap: 30,
    };
    let actions = core.on_server(dual, Bytes::new(), Bytes::new());
    assert!(
        actions.contains(&Action::ResetDecoder(ChromaMode::Dual420)),
        "an offered Dual420 stream gets a Dual420 decoder: {actions:?}"
    );
    assert_eq!(
        core.on_server(frame(1), au(), au()),
        vec![Action::Decode {
            frame_id: 1,
            main: au(),
            aux: au(),
        }],
        "both halves go to the decoder together"
    );
    let full = YuvFrame::sampled(
        Sampling::Full,
        (2, 2),
        PooledBuf::detached(vec![16; 4]),
        PooledBuf::detached(vec![128; 4]),
        PooledBuf::detached(vec![128; 4]),
        std::time::Instant::now(),
    )
    .expect("a 2x2 4:4:4 picture");
    let _ = core.decoded(done(1, Ok(Some(full))));
    let half = core.on_server(frame(2), au(), Bytes::new());
    assert!(
        matches!(
            half.as_slice(),
            [
                Action::Send(ClientMsg::FrameAck { frame_id: 2, .. }, _),
                Action::Send(ClientMsg::RequestKeyframe, _)
            ]
        ),
        "half a pair is acked, not decoded, and a keyframe asked for: {half:?}"
    );
    let _ = core.decoded(done(3, Err(DecodeError::OutOfStep)));
    assert_eq!(
        core.take_colour(),
        Some((
            Some(ChromaMode::Dual420),
            ColourCounts {
                frames: 2,
                with_aux: 1,
                without_aux: 1,
                full: 1,
                out_of_step: 1,
                ..ColourCounts::default()
            }
        )),
        "the colour report counts each half, each 4:4:4 picture and why a pair failed"
    );
    assert_eq!(
        core.take_colour().map(|(_, c)| c.is_empty()),
        Some(true),
        "a report restarts the counts"
    );
    let single = core.on_server(
        config((1920, 1080), (1920, 1080), 1000, 30),
        Bytes::new(),
        Bytes::new(),
    );
    assert!(
        single.contains(&Action::ResetDecoder(ChromaMode::Single420)),
        "the server's fall back to Single420 swaps the decoder: {single:?}"
    );
    assert_eq!(ended(&single), None, "falling back keeps the session");
}

#[test]
fn video_frame_is_decoded_and_counted() {
    let mut core = streaming();
    let actions = core.on_server(frame(7), au(), Bytes::new());
    assert_eq!(
        actions,
        vec![Action::Decode {
            frame_id: 7,
            main: au(),
            aux: Bytes::new(),
        }],
        "a Single420 unit goes to the decoder"
    );
    assert_eq!(core.stats().frames, 1, "frame counted");
    assert_eq!(
        core.take_colour(),
        None,
        "no colour report without Sharp colour"
    );
}

#[test]
fn aux_frame_is_acked_and_a_keyframe_requested_without_decoding() {
    let mut core = streaming();
    let actions = core.on_server(frame(3), au(), au());
    assert!(
        matches!(
            actions.as_slice(),
            [
                Action::Send(ClientMsg::FrameAck { frame_id: 3, .. }, _),
                Action::Send(ClientMsg::RequestKeyframe, _)
            ]
        ),
        "Dual420 aux was not advertised: ack it and ask for a keyframe: {actions:?}"
    );
    assert_eq!(
        (core.stats().frames, core.stats().acks),
        (1, 1),
        "acked once"
    );
}

#[test]
fn decoded_always_acks_first() {
    let mut core = streaming();
    for (id, result) in [
        (0, Ok(None)),
        (1, Ok(Some(picture(1920)))),
        (2, Err(sw_error())),
    ] {
        let _ = core.on_server(frame(id), au(), Bytes::new());
        let out = core.decoded(done(id, result));
        assert_eq!(
            out.first(),
            Some(&ack(id)),
            "frame {id}: the ack must lead: {out:?}"
        );
    }
    assert_eq!(
        (core.stats().frames, core.stats().acks),
        (3, 3),
        "acks == frames"
    );
    assert_eq!(core.stats().decode_ms.count(), 3, "every decode timed");
}

#[test]
fn a_picture_carries_the_geometry_of_its_own_unit() {
    let mut core = streaming();
    let _ = core.on_server(frame(0), au(), Bytes::new());
    let first = core.decoded(done(0, Ok(None)));
    assert_eq!(first, vec![ack(0)], "held picture: ack only");
    let _ = core.on_server(
        config((1920, 1080), (3840, 2160), 2000, 30),
        Bytes::new(),
        Bytes::new(),
    );
    let _ = core.on_server(frame(1), au(), Bytes::new());
    let out = core.decoded(done(1, Ok(Some(picture(1920)))));
    assert_eq!(
        out,
        vec![
            ack(1),
            Action::Present(Picture {
                frame: picture(1920),
                geometry: G1080,
                frame_id: 0,
            })
        ],
        "the released picture is unit 0's, under the old scale"
    );
    assert_eq!(core.stats().presented, 1, "presented counted");
}

#[test]
fn decode_error_clears_the_fifo_and_requests_a_keyframe() {
    let mut core = streaming();
    let _ = core.on_server(frame(0), au(), Bytes::new());
    let _ = core.decoded(done(0, Ok(None)));
    let _ = core.on_server(frame(1), au(), Bytes::new());
    let out = core.decoded(done(1, Err(sw_error())));
    assert_eq!(
        out,
        vec![ack(1), send(ClientMsg::RequestKeyframe)],
        "ack then keyframe request"
    );
    assert_eq!(
        (core.stats().decode_errors, core.stats().keyframe_requests),
        (1, 1),
        "counted"
    );
    let _ = core.on_server(frame(2), au(), Bytes::new());
    let next = core.decoded(done(2, Ok(Some(picture(1920)))));
    assert!(
        matches!(
            next.as_slice(),
            [_, Action::Present(Picture { frame_id: 2, .. })]
        ),
        "after an error the FIFO restarts: {next:?}"
    );
}

#[test]
fn drained_pictures_are_presented_but_never_acked() {
    let mut core = streaming();
    let _ = core.on_server(frame(0), au(), Bytes::new());
    let _ = core.decoded(done(0, Ok(None)));
    let out = core.drained(Ok(Some(picture(1920))));
    assert_eq!(
        out,
        vec![Action::Present(Picture {
            frame: picture(1920),
            geometry: G1080,
            frame_id: 0
        })],
        "drain: present only"
    );
    assert_eq!(
        core.drained(Ok(None)),
        Vec::new(),
        "nothing held: nothing to do"
    );
    let out = core.drained(Err(sw_error()));
    assert_eq!(
        out,
        vec![send(ClientMsg::RequestKeyframe)],
        "a failed drain asks for a keyframe"
    );
    assert_eq!(core.stats().drain_errors, 1, "drain error counted");
    assert_eq!(core.stats().keyframe_requests, 1, "one keyframe asked");
    assert_eq!(core.stats().acks, 1, "only the decode acked");
    let _ = core.on_server(frame(2), au(), Bytes::new());
    let next = core.decoded(done(2, Ok(Some(picture(1920)))));
    assert!(
        matches!(
            next.as_slice(),
            [_, Action::Present(Picture { frame_id: 2, .. })]
        ),
        "after a drain error the FIFO restarts: {next:?}"
    );
}

#[test]
fn resize_is_deduplicated_and_early_requests_replace_the_initial() {
    let mut core = Core::new(PANEL);
    let small = ResizeReq {
        width: 2560,
        height: 1600,
        scale: 1.0,
    };
    assert_eq!(
        core.on_ui(UiCmd::Resize(small)),
        Vec::new(),
        "nothing is sent before HelloAck"
    );
    let actions = core.on_server(hello_ack(PROTOCOL_VERSION), Bytes::new(), Bytes::new());
    assert!(
        actions.contains(&send(small.to_msg())),
        "the latest request is the initial one: {actions:?}"
    );
    assert_eq!(
        core.on_ui(UiCmd::Resize(small)),
        Vec::new(),
        "same size: deduped"
    );
    assert_eq!(
        core.on_ui(UiCmd::Resize(PANEL)),
        vec![send(PANEL.to_msg())],
        "new size sent"
    );
    assert_eq!(core.stats().resizes_sent, 2, "two Resizes");
}

#[test]
fn a_resync_sends_new_sizes_and_clears_modifiers_the_user_does_not_hold() {
    let mut core = streaming();
    let narrower = ResizeReq {
        width: PANEL.width - ResizeReq::NUDGE,
        ..PANEL
    };
    core.on_ui(UiCmd::Key(crate::altgr::RawKey {
        vk: 0xa0,
        scan: 0x2a,
        prefix: crate::keymap::Prefix::None,
        press: crate::keymap::Press::Down,
        time_ms: 0,
        origin: crate::altgr::Origin::Hook,
        injected: false,
    }));
    let up = |code| {
        send(ClientMsg::Key {
            keycode: code,
            pressed: false,
        })
    };
    let ups = || -> Vec<Action> { [29, 97, 54, 56, 100, 125, 126].map(up).into() };
    let mut expected = vec![
        Action::Ui(UiEvent::Resyncing),
        send(narrower.to_msg()),
        send(PANEL.to_msg()),
    ];
    expected.extend(ups());
    assert_eq!(core.resync(), expected);
    assert_eq!(core.stats().resyncs, 1);
    assert_eq!(
        core.stats().resizes_sent,
        3,
        "initial plus the two of the resync"
    );
    assert_eq!(
        core.on_ui(UiCmd::Resize(PANEL)),
        Vec::new(),
        "the real size is still the one on record, so a window re-send is deduped"
    );
    assert_eq!(
        core.on_ui(UiCmd::ClearModifiers {
            user_holds: vec![crate::keymap::Evdev::LEFT_SHIFT]
        }),
        ups(),
        "the same Ups after a hook reinstall; the Left Shift the user holds gets none"
    );
    let mut all = vec![up(42)];
    all.extend(ups());
    all.sort_by_key(|action| format!("{action:?}"));
    let mut cleared = core.on_ui(UiCmd::ClearModifiers {
        user_holds: Vec::new(),
    });
    cleared.sort_by_key(|action| format!("{action:?}"));
    assert_eq!(
        cleared, all,
        "a Left Shift the session holds but the hook saw come up is released"
    );
}

fn mirroring() -> Core {
    let mut core = Core::new(PANEL);
    let _ = core.on_server(
        hello_ack_of(PROTOCOL_VERSION, false, "HDMI-A-1"),
        Bytes::new(),
        Bytes::new(),
    );
    let _ = core.on_server(
        config((1920, 1080), (1920, 1080), 1000, 30),
        Bytes::new(),
        Bytes::new(),
    );
    core
}

#[test]
fn a_mirrored_screen_has_nothing_to_resync() {
    let mut core = mirroring();
    assert_eq!(core.resync(), Vec::new(), "no nudged Resize for a mirror");
    assert_eq!(core.stats().resyncs, 0);
    assert_eq!(core.stats().resizes_sent, 1, "only the initial Resize");
    assert_eq!(
        core.on_ui(UiCmd::Resize(PANEL)),
        Vec::new(),
        "the record of the last Resize is untouched"
    );
}

#[test]
fn a_mirrored_session_still_sends_every_new_window_size() {
    let mut core = mirroring();
    let smaller = ResizeReq {
        width: PANEL.width / 2,
        height: PANEL.height / 2,
        ..PANEL
    };
    assert_eq!(
        core.on_ui(UiCmd::Resize(smaller)),
        vec![send(smaller.to_msg())],
        "the server fits the mirrored screen into the new size"
    );
}

#[test]
fn the_first_picture_after_a_resync_reports_resynced_once() {
    let mut core = streaming();
    let _ = core.resync();
    let first = core.on_server(frame(1), au(), Bytes::new());
    assert_eq!(
        first,
        vec![
            Action::Ui(UiEvent::Resynced),
            Action::Decode {
                frame_id: 1,
                main: au(),
                aux: Bytes::new(),
            }
        ]
    );
    let second = core.on_server(frame(2), au(), Bytes::new());
    assert_eq!(
        second,
        vec![Action::Decode {
            frame_id: 2,
            main: au(),
            aux: Bytes::new(),
        }]
    );
}

#[test]
fn there_is_nothing_to_resync_before_a_stream_or_after_the_end() {
    let mut core = Core::new(PANEL);
    assert_eq!(core.resync(), Vec::new(), "before HelloAck");
    let _ = core.on_server(hello_ack(PROTOCOL_VERSION), Bytes::new(), Bytes::new());
    assert_eq!(core.resync(), Vec::new(), "before the first StreamConfig");
    let mut core = streaming();
    let _ = core.on_ui(UiCmd::Bye);
    assert_eq!(core.resync(), Vec::new(), "after the end");
    assert_eq!(core.stats().resyncs, 0);
}

#[test]
fn a_nudge_always_differs_and_stays_wide_enough() {
    let wide = ResizeReq {
        width: 2880,
        height: 1800,
        scale: 2.0,
    };
    assert_eq!(wide.nudged().width, 2848);
    let narrow = ResizeReq { width: 340, ..wide };
    assert_eq!(narrow.nudged().width, 372, "never under 320 px");
    assert_eq!(narrow.nudged().height, 1800, "only the width changes");
    assert_eq!(narrow.nudged().scale, 2.0);
}

#[test]
fn bye_sends_bye_ends_and_ignores_everything_after() {
    let mut core = streaming();
    let actions = core.on_ui(UiCmd::Bye);
    assert_eq!(
        actions,
        vec![
            send(ClientMsg::Bye),
            Action::Ui(UiEvent::Ended(EndReason::Bye))
        ],
        "Bye"
    );
    assert!(core.is_ended(), "ended");
    assert_eq!(
        core.on_server(frame(9), au(), Bytes::new()),
        Vec::new(),
        "late frame ignored"
    );
    assert_eq!(
        core.on_server(ServerMsg::Ping { t: 4 }, Bytes::new(), Bytes::new()),
        Vec::new(),
        "late ping ignored"
    );
    assert_eq!(core.on_ui(UiCmd::Bye), Vec::new(), "second Bye ignored");
}

#[test]
fn server_errors_end_the_session() {
    let mut core = streaming();
    let actions = core.on_server(
        ServerMsg::Error {
            code: 300,
            message: "capture died".to_owned(),
            version: Some(PROTOCOL_VERSION),
        },
        Bytes::new(),
        Bytes::new(),
    );
    assert_eq!(
        ended(&actions),
        Some(&EndReason::ServerError {
            code: 300,
            message: "capture died".to_owned()
        }),
        "server error"
    );
    let mut verbose = Core::new(PANEL);
    let actions = verbose.on_server(
        ServerMsg::Error {
            code: 300,
            message: format!("a\nb{}", "x".repeat(1 << 20)),
            version: Some(PROTOCOL_VERSION),
        },
        Bytes::new(),
        Bytes::new(),
    );
    let Some(EndReason::ServerError { message, .. }) = ended(&actions) else {
        panic!("server error");
    };
    assert!(message.starts_with("a?bxx") && message.chars().count() <= 513);
    let mut early = Core::new(PANEL);
    let actions = early.on_server(
        ServerMsg::Error {
            code: 2,
            message: "no chroma".to_owned(),
            version: Some(PROTOCOL_VERSION),
        },
        Bytes::new(),
        Bytes::new(),
    );
    assert_eq!(
        ended(&actions),
        Some(&EndReason::Incompatible("no chroma".to_owned())),
        "a code below 256 is incompatible"
    );
    let mut host_ended = streaming();
    let actions = host_ended.on_server(
        ServerMsg::Error {
            code: ERROR_ENDED_BY_HOST,
            message: "The host ended the session".to_owned(),
            version: Some(PROTOCOL_VERSION),
        },
        Bytes::new(),
        Bytes::new(),
    );
    assert_eq!(
        ended(&actions),
        Some(&EndReason::EndedByHost(
            "The host ended the session".to_owned()
        )),
        "error 257 is the host ending the session"
    );
}

#[test]
fn hello_ack_mid_stream_is_ignored() {
    let mut core = streaming();
    assert_eq!(
        core.on_server(hello_ack(PROTOCOL_VERSION), Bytes::new(), Bytes::new()),
        Vec::new(),
        "a mid-stream HelloAck is ignored"
    );
}

#[test]
fn video_frame_before_stream_config_ends_the_link() {
    let mut core = Core::new(PANEL);
    let _ = core.on_server(hello_ack(PROTOCOL_VERSION), Bytes::new(), Bytes::new());
    let actions = core.on_server(frame(0), au(), Bytes::new());
    assert!(
        matches!(ended(&actions), Some(EndReason::Link(_))),
        "a frame before StreamConfig ends the session: {actions:?}"
    );
}

#[test]
fn acks_equal_frames_over_a_mixed_run() {
    let mut core = streaming();
    for round in 0..50u64 {
        let id = round;
        let aux = if round % 17 == 5 { au() } else { Bytes::new() };
        for action in core.on_server(frame(id), au(), aux) {
            if let Action::Decode { frame_id, .. } = action {
                let result = match round % 7 {
                    0 => Ok(None),
                    3 => Err(sw_error()),
                    _ => Ok(Some(picture(1920))),
                };
                let _ = core.decoded(done(frame_id, result));
            }
        }
        if round % 11 == 0 {
            let _ = core.on_server(
                config(
                    (1920, 1080),
                    (1920, 1080),
                    1000,
                    30 + (round as u32 % 2) * 30,
                ),
                Bytes::new(),
                Bytes::new(),
            );
            let _ = core.drained(Ok(Some(picture(1920))));
        }
    }
    let stats = core.stats();
    assert_eq!(stats.frames, 50, "frames");
    assert_eq!(
        stats.acks, stats.frames,
        "every frame acked exactly once: {stats:?}"
    );
}

#[test]
fn a_cursor_shape_while_streaming_reaches_the_ui_with_its_pixels() {
    let mut core = streaming();
    let argb = Bytes::from_static(&[0, 0, 0, 255, 1, 2, 3, 0]);
    let msg = ServerMsg::CursorShape {
        id: 7,
        width: 2,
        height: 1,
        hot_x: 1,
        hot_y: 0,
        argb_len: 8,
    };
    assert_eq!(
        core.on_server(msg, argb.clone(), Bytes::new()),
        vec![Action::Ui(UiEvent::Cursor(
            crate::cursor_image::CursorImage {
                id: 7,
                width: 2,
                height: 1,
                hot: (1, 0),
                argb,
            }
        ))],
        "the shape and hot spot go to the window"
    );
}

#[test]
fn cursor_pos_is_ignored() {
    let mut core = streaming();
    let msg = ServerMsg::CursorPos {
        x: 1.0,
        y: 2.0,
        shape_id: 7,
        visible: true,
    };
    assert_eq!(core.on_server(msg, Bytes::new(), Bytes::new()), Vec::new());
}

mod input {
    use gliff_proto::msg::Axis;

    use super::super::KeyPipeline;
    use super::*;
    use crate::altgr::Origin;
    use crate::altgr::RawKey;
    use crate::input::KeyPolicy;
    use crate::keymap::Chord;
    use crate::keymap::Prefix;
    use crate::keymap::Press;
    use crate::pointer::BTN_LEFT;
    use crate::pointer::PointerEvent;

    fn raw(vk: u16, scan: u16, prefix: Prefix, press: Press) -> RawKey {
        RawKey {
            vk,
            scan,
            prefix,
            press,
            time_ms: 0,
            origin: Origin::Hook,
            injected: false,
        }
    }

    fn key_a(press: Press) -> UiCmd {
        UiCmd::Key(raw(0x41, 0x1e, Prefix::None, press))
    }

    fn key(code: u32, pressed: bool) -> Action {
        send(ClientMsg::Key {
            keycode: code,
            pressed,
        })
    }

    #[test]
    fn keys_before_the_hello_ack_are_not_sent() {
        let mut core = Core::new(PANEL);
        assert_eq!(core.on_ui(key_a(Press::Down)), Vec::new(), "not sent");
        assert_eq!(core.on_ui(key_a(Press::Up)), Vec::new(), "not sent");
    }

    #[test]
    fn the_release_chord_works_before_the_hello_ack() {
        let mut core = Core::new(PANEL);
        core.on_ui(UiCmd::Key(raw(0xa2, 0x1d, Prefix::None, Press::Down)));
        core.on_ui(UiCmd::Tick(50));
        core.on_ui(UiCmd::Key(raw(0xa4, 0x38, Prefix::None, Press::Down)));
        let actions = core.on_ui(UiCmd::Key(raw(0x24, 0x47, Prefix::E0, Press::Down)));
        assert_eq!(
            actions,
            vec![Action::Ui(UiEvent::GrabReleased)],
            "the UI is told and nothing is sent to a server that has not answered"
        );
    }

    #[test]
    fn the_release_chord_works_after_the_hello_ack_without_a_stream_config() {
        let mut core = Core::new(PANEL);
        core.on_server(hello_ack(PROTOCOL_VERSION), Bytes::new(), Bytes::new());
        core.on_ui(UiCmd::Key(raw(0xa2, 0x1d, Prefix::None, Press::Down)));
        core.on_ui(UiCmd::Tick(50));
        core.on_ui(UiCmd::Key(raw(0xa4, 0x38, Prefix::None, Press::Down)));
        let actions = core.on_ui(UiCmd::Key(raw(0x24, 0x47, Prefix::E0, Press::Down)));
        assert_eq!(actions.last(), Some(&Action::Ui(UiEvent::GrabReleased)));
    }

    #[test]
    fn a_release_from_the_hook_releases_every_key_and_tells_the_ui() {
        let mut core = streaming();
        core.on_ui(key_a(Press::Down));
        let actions = core.on_ui(UiCmd::ReleaseGrab);
        assert_eq!(
            actions,
            vec![key(30, false), Action::Ui(UiEvent::GrabReleased)],
            "the Up first, then the UI hears of it"
        );
        assert_eq!(core.on_ui(key_a(Press::Up)), Vec::new(), "nothing is held");
    }

    fn through_the_hook(
        core: &mut Core,
        chords: &mut crate::local_chords::LocalChords,
        local: &mut crate::key_ledger::KeyLedger,
        keys: &[(u16, u16, Prefix, Press)],
    ) -> (Vec<(u16, bool)>, Vec<Action>) {
        use crate::local_chords::ChordDecision;
        let mut windows = Vec::new();
        let mut sent = Vec::new();
        for &(vk, scan, prefix, press) in keys {
            let taken = local.route(vk, press) != crate::key_ledger::Route::Remote;
            match chords.push(vk, press, taken) {
                _ if taken => windows.push((vk, press == Press::Down)),
                ChordDecision::Forward => {
                    sent.extend(core.on_ui(UiCmd::Key(raw(vk, scan, prefix, press))));
                }
                ChordDecision::Swallow => {}
                ChordDecision::Take { modifiers, trigger } => {
                    sent.extend(core.on_ui(UiCmd::ReleaseInput));
                    for m in modifiers {
                        local.windows_saw(m, Press::Down);
                        windows.push((m, true));
                    }
                    windows.push((trigger, true));
                    windows.push((trigger, false));
                }
            }
        }
        (windows, sent)
    }

    #[test]
    fn a_local_chord_stays_on_windows_and_leaves_nothing_held_on_the_remote() {
        const LWIN: (u16, u16, Prefix) = (0x5b, 0x5b, Prefix::E0);
        const LSHIFT: (u16, u16, Prefix) = (0xa0, 0x2a, Prefix::None);
        const S: (u16, u16, Prefix) = (0x53, 0x1f, Prefix::None);
        let k = |(vk, scan, prefix): (u16, u16, Prefix), press| (vk, scan, prefix, press);
        let mut core = streaming();
        let mut chords =
            crate::local_chords::LocalChords::new(vec![crate::local_chords::LocalChord::snip()]);
        let mut local = crate::key_ledger::KeyLedger::default();
        let (windows, sent) = through_the_hook(
            &mut core,
            &mut chords,
            &mut local,
            &[
                k(LWIN, Press::Down),
                k(LSHIFT, Press::Down),
                k(S, Press::Down),
                k(S, Press::Down),
                k(S, Press::Up),
                k(LSHIFT, Press::Up),
                k(LWIN, Press::Up),
            ],
        );
        assert_eq!(
            sent,
            vec![
                key(125, true),
                key(42, true),
                key(42, false),
                key(125, false)
            ]
        );
        assert!(
            !sent
                .iter()
                .any(|a| matches!(a, Action::Send(ClientMsg::Key { keycode: 31, .. }, _))),
            "S never reaches the remote"
        );
        assert_eq!(
            windows,
            vec![
                (0xa0, true),
                (0x5b, true),
                (0x53, true),
                (0x53, false),
                (0xa0, false),
                (0x5b, false)
            ]
        );
        assert_eq!(
            core.on_ui(UiCmd::ReleaseInput),
            Vec::new(),
            "nothing is held"
        );
    }

    #[test]
    fn a_chord_that_is_not_local_still_reaches_the_remote() {
        let mut core = streaming();
        let mut chords =
            crate::local_chords::LocalChords::new(vec![crate::local_chords::LocalChord::snip()]);
        let mut local = crate::key_ledger::KeyLedger::default();
        let (windows, sent) = through_the_hook(
            &mut core,
            &mut chords,
            &mut local,
            &[
                (0x5b, 0x5b, Prefix::E0, Press::Down),
                (0x45, 0x12, Prefix::None, Press::Down),
                (0x45, 0x12, Prefix::None, Press::Up),
                (0x5b, 0x5b, Prefix::E0, Press::Up),
            ],
        );
        assert_eq!(windows, Vec::new());
        assert_eq!(
            sent,
            vec![
                key(125, true),
                key(18, true),
                key(18, false),
                key(125, false)
            ]
        );
    }

    #[test]
    fn a_release_from_the_hook_before_the_hello_ack_only_tells_the_ui() {
        let mut core = Core::new(PANEL);
        core.on_ui(key_a(Press::Down));
        assert_eq!(
            core.on_ui(UiCmd::ReleaseGrab),
            vec![Action::Ui(UiEvent::GrabReleased)]
        );
    }

    #[test]
    fn a_release_of_input_before_the_hello_ack_forgets_the_held_keys_and_sends_nothing() {
        let mut core = Core::new(PANEL);
        core.on_ui(key_a(Press::Down));
        assert_eq!(core.on_ui(UiCmd::ReleaseInput), Vec::new());
        let _ = core.on_server(hello_ack(PROTOCOL_VERSION), Bytes::new(), Bytes::new());
        let _ = core.on_server(
            config((1920, 1080), (1920, 1080), 1000, 30),
            Bytes::new(),
            Bytes::new(),
        );
        assert_eq!(
            core.on_ui(key_a(Press::Up)),
            Vec::new(),
            "no Up for a key the server never saw go down"
        );
    }

    #[test]
    fn a_key_goes_out_as_an_evdev_key_message() {
        let mut core = streaming();
        assert_eq!(core.on_ui(key_a(Press::Down)), vec![key(30, true)], "down");
        assert_eq!(core.on_ui(key_a(Press::Up)), vec![key(30, false)], "up");
    }

    #[test]
    fn the_release_chord_sends_ups_then_tells_the_ui() {
        let mut core = streaming();
        core.on_ui(UiCmd::Key(raw(0xa2, 0x1d, Prefix::None, Press::Down)));
        core.on_ui(UiCmd::Tick(50));
        core.on_ui(UiCmd::Key(raw(0xa4, 0x38, Prefix::None, Press::Down)));
        let actions = core.on_ui(UiCmd::Key(raw(0x24, 0x47, Prefix::E0, Press::Down)));
        assert_eq!(
            actions.last(),
            Some(&Action::Ui(UiEvent::GrabReleased)),
            "the UI hears of it last: {actions:?}"
        );
        assert!(
            actions.contains(&key(29, false)) && actions.contains(&key(56, false)),
            "Ctrl and Alt are released: {actions:?}"
        );
    }

    #[test]
    fn the_chord_set_by_with_pipeline_is_the_one_used() {
        let mut core =
            streaming().with_pipeline(KeyPipeline::new(Chord::ctrl_alt_l(), KeyPolicy::default()));
        core.on_ui(UiCmd::Key(raw(0xa2, 0x1d, Prefix::None, Press::Down)));
        core.on_ui(UiCmd::Tick(50));
        core.on_ui(UiCmd::Key(raw(0xa4, 0x38, Prefix::None, Press::Down)));
        let actions = core.on_ui(UiCmd::Key(raw(0x4c, 0x26, Prefix::None, Press::Down)));
        assert!(
            actions.contains(&Action::Ui(UiEvent::GrabReleased)),
            "Ctrl+Alt+L is now the release chord: {actions:?}"
        );
    }

    #[test]
    fn pointer_events_and_wheel_notches_are_sent() {
        let mut core = streaming();
        assert_eq!(
            core.on_ui(UiCmd::Pointer(PointerEvent::Motion { x: 4.0, y: 5.0 })),
            vec![send(ClientMsg::PointerMotion { x: 4.0, y: 5.0 })],
            "motion"
        );
        assert_eq!(
            core.on_ui(UiCmd::Wheel {
                axis: Axis::Horizontal,
                delta: 120
            }),
            vec![send(ClientMsg::PointerAxis {
                axis: Axis::Horizontal,
                value: 15.0,
                discrete: Some(1),
                stop: false,
            })],
            "one notch right"
        );
    }

    #[test]
    fn wheel_steps_smooth_scrolls_and_button_presses_are_counted_as_sent() {
        let mut core = streaming();
        for delta in [-120, -120, 120] {
            core.on_ui(UiCmd::Wheel {
                axis: Axis::Vertical,
                delta,
            });
        }
        core.on_ui(UiCmd::Wheel {
            axis: Axis::Horizontal,
            delta: -120,
        });
        for _ in 0..2 {
            core.on_ui(UiCmd::Wheel {
                axis: Axis::Horizontal,
                delta: 40,
            });
        }
        core.on_ui(UiCmd::ScrollEnd);
        for press in [Press::Down, Press::Up, Press::Down] {
            core.on_ui(UiCmd::Pointer(PointerEvent::Button { button: 278, press }));
        }
        let stats = core.stats();
        let steps: Vec<_> = stats
            .wheel_steps_sent
            .iter()
            .map(|(k, v)| (k.as_str(), *v))
            .collect();
        assert_eq!(
            steps,
            [("horizontal-", 1), ("vertical+", 2), ("vertical-", 1)]
        );
        let presses: Vec<_> = stats
            .button_presses_sent
            .iter()
            .map(|(k, v)| (*k, *v))
            .collect();
        assert_eq!(presses, [(278, 2)], "two presses, the release is not one");
        assert_eq!(
            (stats.smooth_scrolls_sent, stats.scroll_stops_sent),
            (2, 1),
            "two smooth deltas and one end"
        );
    }

    #[test]
    fn release_input_lets_go_of_keys_and_buttons() {
        let mut core = streaming();
        core.on_ui(key_a(Press::Down));
        core.on_ui(UiCmd::Pointer(PointerEvent::Button {
            button: BTN_LEFT,
            press: Press::Down,
        }));
        assert_eq!(
            core.on_ui(UiCmd::ReleaseInput),
            vec![
                key(30, false),
                send(ClientMsg::PointerButton {
                    button: BTN_LEFT,
                    pressed: false
                }),
            ],
            "A and the left button"
        );
        assert_eq!(core.on_ui(UiCmd::ReleaseInput), Vec::new(), "idempotent");
    }

    #[test]
    fn the_stats_count_what_is_held_and_a_release_brings_it_to_zero() {
        let mut core = streaming();
        assert_eq!((core.stats().keys_down, core.stats().buttons_down), (0, 0));
        core.on_ui(key_a(Press::Down));
        core.on_ui(UiCmd::Pointer(PointerEvent::Button {
            button: BTN_LEFT,
            press: Press::Down,
        }));
        assert_eq!((core.stats().keys_down, core.stats().buttons_down), (1, 1));
        core.on_ui(UiCmd::ReleaseInput);
        assert_eq!((core.stats().keys_down, core.stats().buttons_down), (0, 0));
    }

    #[test]
    fn a_release_while_connecting_also_brings_the_count_to_zero() {
        let mut core = Core::new(PANEL);
        core.on_ui(key_a(Press::Down));
        core.on_ui(UiCmd::ReleaseInput);
        assert_eq!(core.stats().keys_down, 0);
    }

    #[test]
    fn bye_releases_what_is_held_before_it_says_goodbye() {
        let mut core = streaming();
        core.on_ui(key_a(Press::Down));
        assert_eq!(
            core.on_ui(UiCmd::Bye),
            vec![
                key(30, false),
                send(ClientMsg::Bye),
                Action::Ui(UiEvent::Ended(EndReason::Bye)),
            ],
            "Up, Bye, Ended"
        );
    }

    #[test]
    fn a_new_layout_is_sent_as_a_keymap_message() {
        let mut core = streaming();
        assert_eq!(
            core.on_ui(UiCmd::Keymap("xkb text".to_owned())),
            vec![send(ClientMsg::Keymap {
                keymap: "xkb text".to_owned()
            })],
            "keymap"
        );
    }

    fn num_lock(press: Press) -> UiCmd {
        UiCmd::Key(raw(0x90, 0x45, Prefix::E0, press))
    }

    fn num_lock_unextended(press: Press) -> UiCmd {
        UiCmd::Key(raw(0x90, 0x45, Prefix::None, press))
    }

    fn caps_lock(press: Press) -> UiCmd {
        UiCmd::Key(raw(0x14, 0x3a, Prefix::None, press))
    }

    fn lock_state_server() -> Core {
        let mut core = Core::new(PANEL);
        let _ = core.on_server(
            hello_ack_listing(
                PROTOCOL_VERSION,
                true,
                "gliff-1234",
                vec!["lock-state".to_owned()],
            ),
            Bytes::new(),
            Bytes::new(),
        );
        let _ = core.on_server(
            config((1920, 1080), (1920, 1080), 1000, 30),
            Bytes::new(),
            Bytes::new(),
        );
        core
    }

    #[test]
    fn a_server_that_lists_lock_state_is_sent_the_locks_and_not_the_lock_keys() {
        let mut core = Core::new(PANEL);
        let actions = core.on_server(
            hello_ack_listing(
                PROTOCOL_VERSION,
                true,
                "gliff-1234",
                vec!["lock-state".to_owned()],
            ),
            Bytes::new(),
            Bytes::new(),
        );
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::Ui(UiEvent::LockSync))),
            "HelloAck that lists lock-state asks the UI for the Windows toggles: {actions:?}"
        );
        let mut core = lock_state_server();
        assert_eq!(
            core.on_ui(UiCmd::Locks {
                caps: false,
                num: true
            }),
            vec![send(ClientMsg::Locks {
                caps: false,
                num: true
            })],
            "the Windows state is sent when the session starts"
        );
        assert_eq!(
            core.on_ui(num_lock(Press::Down)),
            Vec::new(),
            "Num Lock is not forwarded, so the server is not toggled again"
        );
        assert_eq!(core.on_ui(num_lock(Press::Up)), Vec::new());
        assert_eq!(core.on_ui(num_lock_unextended(Press::Down)), Vec::new());
        assert_eq!(core.on_ui(num_lock_unextended(Press::Up)), Vec::new());
        assert_eq!(core.on_ui(caps_lock(Press::Down)), Vec::new());
        assert_eq!(core.on_ui(caps_lock(Press::Up)), Vec::new());
        assert_eq!(
            core.on_ui(UiCmd::Locks {
                caps: true,
                num: true
            }),
            vec![send(ClientMsg::Locks {
                caps: true,
                num: true
            })],
            "a later change, including one picked up on focus, is sent"
        );
        assert_eq!(
            core.on_ui(key_a(Press::Down)),
            vec![key(30, true)],
            "a letter is still forwarded"
        );
    }

    #[test]
    fn a_server_without_lock_state_still_gets_the_lock_key() {
        let mut core = streaming();
        assert!(
            core.on_ui(UiCmd::Locks {
                caps: true,
                num: false
            })
            .is_empty(),
            "an older server is not sent Locks"
        );
        assert_eq!(
            core.on_ui(num_lock(Press::Down)),
            vec![key(69, true)],
            "Num Lock is still forwarded"
        );
        assert_eq!(core.on_ui(caps_lock(Press::Down)), vec![key(58, true)]);
        assert_eq!(core.on_ui(caps_lock(Press::Up)), vec![key(58, false)]);
    }

    #[test]
    fn a_lock_key_held_before_hello_ack_is_not_released_after_lock_state() {
        let mut core = Core::new(PANEL);
        assert!(
            core.on_ui(caps_lock(Press::Down)).is_empty(),
            "nothing is sent before HelloAck"
        );
        let _ = core.on_server(
            hello_ack_listing(
                PROTOCOL_VERSION,
                true,
                "gliff-1234",
                vec!["lock-state".to_owned()],
            ),
            Bytes::new(),
            Bytes::new(),
        );
        let _ = core.on_server(
            config((1920, 1080), (1920, 1080), 1000, 30),
            Bytes::new(),
            Bytes::new(),
        );
        let bye = core.on_ui(UiCmd::Bye);
        assert!(
            bye.iter().all(|action| !matches!(
                action,
                Action::Send(ClientMsg::Key { keycode: 58, .. }, _)
            )),
            "the swallowed Caps Lock is forgotten, not released: {bye:?}"
        );
    }

    fn client_repeat_server() -> Core {
        let mut core = Core::new(PANEL);
        let _ = core.on_server(
            hello_ack_listing(
                PROTOCOL_VERSION,
                true,
                "gliff-1234",
                vec!["lock-state".to_owned(), "client-repeat".to_owned()],
            ),
            Bytes::new(),
            Bytes::new(),
        );
        let _ = core.on_server(
            config((1920, 1080), (1920, 1080), 1000, 30),
            Bytes::new(),
            Bytes::new(),
        );
        core
    }

    #[test]
    fn a_server_that_lists_client_repeat_gets_repeated_downs_and_clean_release() {
        let mut core = client_repeat_server();
        assert_eq!(core.on_ui(key_a(Press::Down)), vec![key(30, true)]);
        assert_eq!(
            core.on_ui(key_a(Press::Down)),
            vec![key(30, true)],
            "auto-repeat Down is forwarded when HelloAck lists client-repeat"
        );
        assert_eq!(core.on_ui(key_a(Press::Down)), vec![key(30, true)]);
        assert_eq!(core.stats().keys_down, 1, "held counter does not inflate");
        assert_eq!(core.on_ui(key_a(Press::Up)), vec![key(30, false)]);
        assert_eq!(core.stats().keys_down, 0);
        assert!(core.on_ui(key_a(Press::Up)).is_empty());

        let shift_down = UiCmd::Key(raw(0xa0, 0x2a, Prefix::None, Press::Down));
        assert_eq!(core.on_ui(shift_down.clone()), vec![key(42, true)]);
        assert!(
            core.on_ui(shift_down).is_empty(),
            "held modifiers still suppress typematic repeats"
        );
        assert_eq!(core.on_ui(key_a(Press::Down)), vec![key(30, true)]);
        assert_eq!(core.on_ui(key_a(Press::Down)), vec![key(30, true)]);
        assert_eq!(
            core.on_ui(UiCmd::ReleaseInput),
            vec![key(30, false), key(42, false)],
            "focus loss releases each held key once after repeats"
        );
        assert_eq!(core.stats().keys_down, 0);
    }

    #[test]
    fn a_server_without_client_repeat_suppresses_repeated_downs() {
        let mut core = streaming();
        assert_eq!(core.on_ui(key_a(Press::Down)), vec![key(30, true)]);
        assert!(
            core.on_ui(key_a(Press::Down)).is_empty(),
            "legacy server without client-repeat drops repeated Down for held key"
        );
        assert_eq!(core.on_ui(key_a(Press::Up)), vec![key(30, false)]);
        assert_eq!(core.stats().keys_down, 0);
    }

    #[test]
    fn a_fresh_core_for_a_server_without_client_repeat_does_not_inherit_client_repeat() {
        let mut modern = client_repeat_server();
        assert_eq!(modern.on_ui(key_a(Press::Down)), vec![key(30, true)]);
        assert_eq!(modern.on_ui(key_a(Press::Down)), vec![key(30, true)]);
        let bye = modern.on_ui(UiCmd::Bye);
        assert_eq!(
            bye,
            vec![
                key(30, false),
                send(ClientMsg::Bye),
                Action::Ui(UiEvent::Ended(EndReason::Bye)),
            ]
        );

        let mut legacy = lock_state_server();
        assert_eq!(legacy.on_ui(key_a(Press::Down)), vec![key(30, true)]);
        assert!(
            legacy.on_ui(key_a(Press::Down)).is_empty(),
            "a fresh Core against a server without client-repeat drops repeats"
        );
    }

    #[test]
    fn a_key_held_before_hello_ack_does_not_repeat_or_send_stray_up_after_client_repeat() {
        let backspace = |press| UiCmd::Key(raw(0x08, 0x0e, Prefix::None, press));
        let mut core = Core::new(PANEL);
        assert!(
            core.on_ui(backspace(Press::Down)).is_empty(),
            "keys before HelloAck are not sent"
        );
        let _ = core.on_server(
            hello_ack_listing(
                PROTOCOL_VERSION,
                true,
                "gliff-1234",
                vec!["lock-state".to_owned(), "client-repeat".to_owned()],
            ),
            Bytes::new(),
            Bytes::new(),
        );
        let _ = core.on_server(
            config((1920, 1080), (1920, 1080), 1000, 30),
            Bytes::new(),
            Bytes::new(),
        );
        assert_eq!(
            core.stats().keys_down,
            0,
            "the remote never saw the pre-ack Down"
        );
        assert!(
            core.on_ui(backspace(Press::Down)).is_empty(),
            "auto-repeat of a key held across HelloAck must not start mid-hold on the remote"
        );
        assert!(
            core.on_ui(backspace(Press::Down)).is_empty(),
            "subsequent repeats stay suppressed until the key is released"
        );
        assert!(
            core.on_ui(backspace(Press::Up)).is_empty(),
            "releasing a key whose Down was never sent emits no stray Up"
        );
        assert_eq!(
            core.on_ui(backspace(Press::Down)),
            vec![key(14, true)],
            "a fresh press after releasing the pre-ack hold is forwarded"
        );
        assert_eq!(
            core.on_ui(backspace(Press::Down)),
            vec![key(14, true)],
            "repeats of the fresh post-ack press are forwarded under client-repeat"
        );
        assert_eq!(core.on_ui(backspace(Press::Up)), vec![key(14, false)]);

        let mut core_bye = Core::new(PANEL);
        assert!(core_bye.on_ui(backspace(Press::Down)).is_empty());
        let _ = core_bye.on_server(
            hello_ack_listing(
                PROTOCOL_VERSION,
                true,
                "gliff-1234",
                vec!["lock-state".to_owned(), "client-repeat".to_owned()],
            ),
            Bytes::new(),
            Bytes::new(),
        );
        let bye = core_bye.on_ui(UiCmd::Bye);
        assert_eq!(
            bye,
            vec![
                send(ClientMsg::Bye),
                Action::Ui(UiEvent::Ended(EndReason::Bye)),
            ],
            "Bye sends no stray Up for a key held only before HelloAck"
        );
    }

    fn keymap(text: &str) -> ClientMsg {
        ClientMsg::Keymap {
            keymap: text.to_owned(),
        }
    }

    #[test]
    fn a_layout_sent_before_the_hello_ack_goes_out_with_it() {
        let mut core = Core::new(PANEL);
        assert_eq!(
            core.on_ui(UiCmd::Keymap("first".to_owned())),
            Vec::new(),
            "the server has not accepted the session yet"
        );
        let actions = core.on_server(hello_ack(PROTOCOL_VERSION), Bytes::new(), Bytes::new());
        assert!(
            actions.contains(&send(keymap("first"))),
            "the layout is sent once the session is accepted: {actions:?}"
        );
    }

    #[test]
    fn only_the_latest_layout_from_before_the_hello_ack_is_sent() {
        let mut core = Core::new(PANEL);
        core.on_ui(UiCmd::Keymap("first".to_owned()));
        core.on_ui(UiCmd::Keymap("second".to_owned()));
        let actions = core.on_server(hello_ack(PROTOCOL_VERSION), Bytes::new(), Bytes::new());
        let sent: Vec<&Action> = actions
            .iter()
            .filter(|a| matches!(a, Action::Send(ClientMsg::Keymap { .. }, _)))
            .collect();
        assert_eq!(sent, vec![&send(keymap("second"))], "{actions:?}");
    }

    #[test]
    fn no_layout_before_the_hello_ack_sends_none_after_it() {
        let mut core = Core::new(PANEL);
        let actions = core.on_server(hello_ack(PROTOCOL_VERSION), Bytes::new(), Bytes::new());
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::Send(ClientMsg::Keymap { .. }, _))),
            "{actions:?}"
        );
    }
}

#[test]
fn clipboard_messages_go_to_the_engine_with_their_payload() {
    let mut core = streaming();
    let data = ServerMsg::ClipboardData {
        id: 3,
        offset: 0,
        data_len: 5,
        done: true,
    };
    assert_eq!(
        core.on_server(data, Bytes::from_static(b"hello"), Bytes::new()),
        vec![Action::Clipboard(
            ClipboardMsg::Data {
                id: 3,
                offset: 0,
                data_len: 5,
                done: true
            },
            Bytes::from_static(b"hello")
        )],
        "data keeps its payload"
    );
    let offer = ServerMsg::ClipboardOffer {
        serial: 7,
        mime_types: vec!["text/plain".to_owned()],
        files: Vec::new(),
        seen_server: None,
    };
    assert_eq!(
        core.on_server(offer, Bytes::new(), Bytes::new()),
        vec![Action::Clipboard(
            ClipboardMsg::Offer {
                serial: 7,
                seen_server: None,
                mime_types: vec!["text/plain".to_owned()],
                files: Vec::new()
            },
            Bytes::new()
        )],
        "an offer has no payload"
    );
}

#[test]
fn a_clipboard_offer_before_the_first_config_does_not_end_the_link() {
    let mut core = Core::new(PANEL);
    let _ = core.on_server(hello_ack(PROTOCOL_VERSION), Bytes::new(), Bytes::new());
    let actions = core.on_server(
        ServerMsg::ClipboardAbort { id: 1 },
        Bytes::new(),
        Bytes::new(),
    );
    assert_eq!(
        actions,
        vec![Action::Clipboard(
            ClipboardMsg::Abort { id: 1 },
            Bytes::new()
        )],
        "taken after HelloAck"
    );
    let mut fresh = Core::new(PANEL);
    let actions = fresh.on_server(
        ServerMsg::ClipboardAbort { id: 1 },
        Bytes::new(),
        Bytes::new(),
    );
    assert!(
        ended(&actions).is_some(),
        "before HelloAck is still a protocol error"
    );
}

#[test]
fn stream_telemetry_counts_both_payloads_even_when_the_pair_cannot_decode() {
    let mut core = streaming();
    let _ = core.on_server(frame(1), au(), Bytes::from_static(&[1, 2, 3]));
    assert_eq!((core.stats().frames, core.stats().video_bytes), (1, 7));
    assert_eq!(core.stats().acks, 1);
    assert_eq!(core.stats().decode_ms.count(), 0);
    assert_eq!(
        core.stats().stream_info.expect("accepted config").fps_cap,
        30
    );
}

#[test]
fn stream_telemetry_includes_buffered_and_failed_decode_calls() {
    let mut core = streaming();
    let _ = core.on_server(frame(1), au(), Bytes::new());
    let mut buffered = done(1, Ok(None));
    buffered.decode_ms = 1.0;
    let _ = core.decoded(buffered);
    let _ = core.on_server(frame(2), au(), Bytes::new());
    let mut failed = done(2, Err(sw_error()));
    failed.decode_ms = 9.0;
    let _ = core.decoded(failed);
    assert_eq!(core.stats().decode_ms.count(), 2);
    assert_eq!(core.stats().decode_total_ms, 10.0);
    assert_eq!(
        (
            core.stats().frames,
            core.stats().acks,
            core.stats().presented
        ),
        (2, 2, 0)
    );
}

#[test]
fn stream_telemetry_excludes_non_video_payloads() {
    let mut core = streaming();
    let _ = core.on_server(
        ServerMsg::CursorShape {
            id: 7,
            width: 2,
            height: 1,
            hot_x: 1,
            hot_y: 0,
            argb_len: 8,
        },
        Bytes::from_static(&[0; 8]),
        Bytes::new(),
    );
    assert_eq!((core.stats().frames, core.stats().video_bytes), (0, 0));
    let _ = core.on_server(frame(1), au(), Bytes::new());
    assert_eq!((core.stats().frames, core.stats().video_bytes), (1, 4));
}

#[test]
fn stream_telemetry_readout_counts_immediate_success_not_packets_drains_or_presentations() {
    let now = std::time::Instant::now();
    let mut core = streaming();
    for (id, result, ms) in [(1, Ok(Some(picture(2))), 5.0), (2, Ok(None), 20.0)] {
        let _ = core.on_server(frame(id), au(), Bytes::new());
        let mut decoded = done(id, result);
        decoded.decode_ms = ms;
        let _ = core.decoded(decoded);
    }
    let _ = core.drained(Ok(Some(picture(2))));
    let _ = core.on_server(frame(3), au(), Bytes::new());
    let mut failed = done(3, Err(sw_error()));
    failed.decode_ms = 50.0;
    let _ = core.decoded(failed);
    let _ = core.drained(Err(sw_error()));
    let _ = core.drained(Ok(None));
    assert_eq!(
        (
            core.stats().frames,
            core.stats().acks,
            core.stats().presented
        ),
        (3, 3, 2)
    );
    let mut sampler = crate::stream_stats::StreamSampler::new(now);
    sampler.observe(now + std::time::Duration::from_secs(1), core.stats());
    let sample = sampler.latest().expect("sample");
    assert_eq!(sample.received_fps, 3.0);
    assert_eq!(sample.decode_ms, 5.0);
    assert_eq!(sample.fps, 1.0);
    assert_eq!(sample.decode_call_ms, 25.0);
    assert_eq!(
        sample.text(),
        "GPU→?  1 fps  0.0 Mbit/s  decode 5.0 ms  1920x1080 @30"
    );
    sampler.observe(now + std::time::Duration::from_secs(2), core.stats());
    let idle = sampler.latest().expect("idle");
    assert_eq!(
        (
            idle.fps,
            idle.received_fps,
            idle.decode_ms,
            idle.decode_call_ms
        ),
        (0.0, 0.0, 0.0, 0.0)
    );
}

#[test]
fn stream_telemetry_buffer_and_drain_only_readout_is_zero() {
    let now = std::time::Instant::now();
    let mut core = streaming();
    let _ = core.on_server(frame(1), au(), Bytes::new());
    let _ = core.decoded(done(1, Ok(None)));
    let _ = core.drained(Ok(Some(picture(2))));
    assert_eq!((core.stats().frames, core.stats().presented), (1, 1));
    let mut sampler = crate::stream_stats::StreamSampler::new(now);
    sampler.observe(now + std::time::Duration::from_secs(1), core.stats());
    let sample = sampler.latest().expect("sample");
    assert_eq!((sample.fps, sample.decode_ms), (0.0, 0.0));
    assert_eq!((sample.received_fps, sample.decode_call_ms), (1.0, 2.0));
}

#[test]
fn maps_revision_tracks_wheel_and_button_maps_and_copy_from_respects_flag() {
    use gliff_proto::msg::Axis;

    use super::SessionStats;
    use crate::decode::DecoderKind;
    use crate::keymap::Press;
    use crate::pointer::PointerEvent;

    let mut core = streaming();
    assert_eq!(core.maps_revision(), 0);

    let _ = core.on_ui(UiCmd::Pointer(PointerEvent::Motion { x: 1.0, y: 2.0 }));
    let _ = core.on_ui(UiCmd::Wheel {
        axis: Axis::Vertical,
        delta: 40,
    });
    let _ = core.on_ui(UiCmd::ScrollEnd);
    assert_eq!(
        core.maps_revision(),
        0,
        "motion, smooth scroll, and scroll stop must not bump maps_revision"
    );

    let mut expected_rev = 0u64;
    for (axis, delta) in [
        (Axis::Vertical, -120),
        (Axis::Vertical, 120),
        (Axis::Horizontal, 120),
        (Axis::Horizontal, -120),
    ] {
        let _ = core.on_ui(UiCmd::Wheel { axis, delta });
        expected_rev += 1;
        assert_eq!(core.maps_revision(), expected_rev);
    }

    let _ = core.on_ui(UiCmd::Pointer(PointerEvent::Button {
        button: 272,
        press: Press::Down,
    }));
    expected_rev += 1;
    assert_eq!(core.maps_revision(), expected_rev);

    let _ = core.on_ui(UiCmd::Pointer(PointerEvent::Button {
        button: 272,
        press: Press::Up,
    }));
    assert_eq!(
        core.maps_revision(),
        expected_rev,
        "button release does not change button_presses_sent"
    );

    let _ = core.on_server(frame(1), au(), Bytes::new());
    let _ = core.decoded(done(1, Ok(Some(picture(1920)))));

    let mut dst = SessionStats::default();
    dst.wheel_steps_sent.insert("sentinel".to_owned(), 99);
    dst.button_presses_sent.insert(999, 42);

    dst.copy_from(core.stats(), DecoderKind::Cpu, false);
    assert_eq!(dst.decoder, Some(DecoderKind::Cpu));
    assert_eq!(dst.frames, 1);
    assert_eq!(dst.acks, 1);
    assert_eq!(dst.presented, 1);
    assert_eq!(dst.smooth_scrolls_sent, 1);
    assert_eq!(dst.scroll_stops_sent, 1);
    assert_eq!(dst.decode_ms.count(), 1);
    assert_eq!(dst.wheel_steps_sent.get("sentinel"), Some(&99));
    assert_eq!(dst.wheel_steps_sent.get("vertical+"), None);
    assert_eq!(dst.button_presses_sent.get(&999), Some(&42));
    assert_eq!(dst.button_presses_sent.get(&272), None);

    let _ = core.on_ui(UiCmd::Wheel {
        axis: Axis::Vertical,
        delta: -120,
    });
    assert_eq!(core.maps_revision(), expected_rev + 1);

    dst.copy_from(core.stats(), DecoderKind::Gpu, true);
    assert_eq!(dst.decoder, Some(DecoderKind::Gpu));
    assert_eq!(dst.wheel_steps_sent.get("sentinel"), None);
    assert_eq!(dst.wheel_steps_sent.get("vertical+"), Some(&2));
    assert_eq!(dst.wheel_steps_sent.get("vertical-"), Some(&1));
    assert_eq!(dst.wheel_steps_sent.get("horizontal+"), Some(&1));
    assert_eq!(dst.wheel_steps_sent.get("horizontal-"), Some(&1));
    assert_eq!(dst.button_presses_sent.get(&999), None);
    assert_eq!(dst.button_presses_sent.get(&272), Some(&1));
}
