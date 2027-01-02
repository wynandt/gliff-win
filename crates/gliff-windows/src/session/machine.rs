//! `Core`: the client's protocol state machine, with no I/O.
//!
//! A port of the upstream client's session loop (`gliff::net::session`). Each server message, decode result and UI command goes in,
//! and the [`Action`]s the driver must perform come out, in order. The
//! driver owns the socket, the decoder and the clock; `Core` owns the
//! protocol rules, the pending-geometry FIFO and the counters.

use std::collections::BTreeMap;
use std::collections::VecDeque;

use bytes::Bytes;
use gliff_proto::msg::Axis;
use gliff_proto::msg::ChromaMode;
use gliff_proto::msg::ClientMsg;
use gliff_proto::msg::ClipboardMsg;
use gliff_proto::msg::Codec;
use gliff_proto::msg::ERROR_ENDED_BY_HOST;
use gliff_proto::msg::FEATURE_CLIENT_REPEAT;
use gliff_proto::msg::FEATURE_LOCK_STATE;
use gliff_proto::msg::PROTOCOL_VERSION;
use gliff_proto::msg::ServerMsg;
use gliff_proto::msg::SessionInfo;
use gliff_proto::msg::VideoPipeline;
use gliff_proto::msg::is_incompatible;
use gliff_proto::msg::version_mismatch;

use crate::altgr::RawKey;
use crate::cursor_image::CursorImage;
use crate::decode::DecodeError;
use crate::input::KeyPipeline;
use crate::input::KeyPolicy;
use crate::keymap::Chord;
use crate::keymap::Evdev;
use crate::keymap::KeyEvent;
use crate::keymap::RepeatMode;
use crate::pointer::PointerEvent;
use crate::session::Colour;
use crate::session::Histogram;
use crate::session::input_side::InputSide;
use crate::session::input_side::KeyOut;
use crate::yuv::Sampling;
use crate::yuv::YuvFrame;

/// The largest stream the client accepts (upstream `validate_stream_size`).
pub const MAX_DECODE: (u32, u32) = (4096, 4096);

/// A window-size request, in physical pixels at the protocol scale
/// (dpi / 96, never raw DPI).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResizeReq {
    pub width: u32,
    pub height: u32,
    pub scale: f32,
}

impl ResizeReq {
    /// The width a resync steps by, in pixels.
    pub const NUDGE: u32 = 32;

    /// A request the server cannot take for the one it already holds: the
    /// width changes by [`Self::NUDGE`] (narrower, unless that leaves under
    /// 320 px).
    pub fn nudged(self) -> Self {
        let width = if self.width >= 320 + Self::NUDGE {
            self.width - Self::NUDGE
        } else {
            self.width + Self::NUDGE
        };
        Self { width, ..self }
    }

    fn to_msg(self) -> ClientMsg {
        ClientMsg::Resize {
            width: self.width,
            height: self.height,
            scale: self.scale,
        }
    }
}

/// The geometry an access unit was encoded under: the coded stream size,
/// the view (the output region it shows) and the server's effective scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub stream: (u32, u32),
    pub view: (u32, u32),
    pub scale_milli: u32,
}

/// Whether a StreamConfig replaced the decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecoderChange {
    /// The coded stream (width, height, chroma) changed, or this is the
    /// first config.
    Reset,
    /// A pace-only or scale-only change; the decoder keeps its state.
    Kept,
}

/// What a StreamConfig told the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamInfo {
    pub geometry: Geometry,
    pub fps_cap: u32,
    /// The colour the server picked (Dual420 only when Sharp colour offered it).
    pub chroma: ChromaMode,
    pub pipeline: Option<VideoPipeline>,
    pub decoder: DecoderChange,
}

/// A decoded picture with the geometry of the access unit that made it.
#[derive(Debug)]
pub struct Picture {
    /// Tight I420; it also carries when the decoder released it.
    pub frame: YuvFrame,
    pub geometry: Geometry,
    /// The `frame_id` of the access unit this picture came from.
    pub frame_id: u64,
}

impl PartialEq for Picture {
    fn eq(&self, other: &Self) -> bool {
        self.geometry == other.geometry
            && self.frame_id == other.frame_id
            && self.frame == other.frame
    }
}

/// Why a session ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndReason {
    /// The client said Bye.
    Bye,
    /// A version or capability mismatch (an error code below 256, or a
    /// HelloAck with another protocol version).
    Incompatible(String),
    /// The host ended the session on purpose (`ERROR_ENDED_BY_HOST`).
    /// The string is the server's message. The client does not reconnect.
    EndedByHost(String),
    /// Any other server Error.
    ServerError { code: u16, message: String },
    /// The server broke the protocol.
    Link(String),
    /// ssh failed before the session began, and its own words said why
    /// ([`crate::connect::classify`]).
    Ssh(crate::connect::SshFailure),
}

/// Events for the UI (or, in `gwin-verify`, for the check).
#[derive(Debug, Clone, PartialEq)]
pub enum UiEvent {
    Connected(SessionInfo),
    StreamConfig(StreamInfo),
    /// A `CursorShape` while streaming (`CursorPos` is ignored, as
    /// upstream: the local pointer is the cursor).
    Cursor(CursorImage),
    Ended(EndReason),
    /// The release chord completed: the UI gives the keyboard back to
    /// Windows.
    GrabReleased,
    /// A resync started: the server stopped answering and the client asked
    /// it for its output again.
    Resyncing,
    /// The first picture after a resync: the server is answering again.
    Resynced,
    /// The server listed `lock-state`. The UI sends [`UiCmd::Locks`].
    LockSync,
}

/// Commands from the UI (and, for keys, from the hook thread).
#[derive(Debug, Clone, PartialEq)]
pub enum UiCmd {
    /// Deduplicated: the same request twice sends one Resize.
    Resize(ResizeReq),
    Bye,
    /// A key from the hook or the legacy-message watchdog.
    Key(RawKey),
    /// Events already in evdev terms (Super+L from the hover hook).
    Keys(Vec<KeyEvent>),
    /// The AltGr filter's timer.
    Tick(u32),
    /// A pointer event, in remote coordinates.
    Pointer(PointerEvent),
    /// A raw wheel delta, in Windows units.
    Wheel {
        axis: Axis,
        delta: i16,
    },
    /// No wheel message has come for a while: end any open smooth scroll.
    ScrollEnd,
    /// An Up for every held key and button and a stop for an open smooth
    /// scroll (focus loss, lock, desktop switch).
    ReleaseInput,
    /// The Windows layout changed: new XKB text.
    Keymap(String),
    /// The hook saw the release chord and has already taken the keyboard
    /// back: release every held key and tell the UI. Handled in every phase
    /// until the session ends.
    ReleaseGrab,
    /// The keyboard hook was installed again in the middle of a grab: an Up
    /// for every modifier the user is not holding, in case the remote missed
    /// one. `user_holds`: the modifiers the hook saw the user press and not
    /// let go of. A modifier the session still holds but the user does not
    /// is released too.
    ClearModifiers {
        user_holds: Vec<Evdev>,
    },
    /// The Windows Caps Lock and Num Lock toggle state.
    Locks {
        caps: bool,
        num: bool,
    },
    /// Ask the server for a fresh IDR (e.g. after a GPU device reset).
    RequestKeyframe,
}

/// What the driver must do, in the order given.
#[derive(Debug, PartialEq)]
pub enum Action {
    /// Write this message, then this payload (empty for every message
    /// the client sends so far), through the writer task.
    Send(ClientMsg, Bytes),
    /// Decode `main` (and `aux`, which is empty unless the stream is
    /// Dual420), then call [`Core::decoded`] with the result.
    Decode {
        frame_id: u64,
        main: Bytes,
        aux: Bytes,
    },
    /// Replace the decoder with one for this chroma before the next
    /// [`Action::Decode`].
    ResetDecoder(ChromaMode),
    /// Hand the picture to the frame slot.
    Present(Picture),
    Ui(UiEvent),
    /// A clipboard message from the server, with the payload a `Data`
    /// message declared (empty otherwise), for the clipboard engine.
    Clipboard(ClipboardMsg, Bytes),
}

/// One finished decode, for [`Core::decoded`].
#[derive(Debug)]
pub struct Decoded {
    pub frame_id: u64,
    pub result: Result<Option<YuvFrame>, DecodeError>,
    /// How long the decode call took.
    pub decode_ms: f32,
    /// Wall clock in ms since the Unix epoch, for `FrameAck::decoded_at_ms`.
    pub now_ms: u64,
}

/// Counters for the session.
#[derive(Debug, Clone, Default)]
pub struct SessionStats {
    pub video_bytes: u64,
    pub decode_total_ms: f64,
    /// Decode calls returning a picture immediately, excluding idle drains.
    pub immediate_frames: u64,
    pub immediate_decode_total_ms: f64,
    pub stream_info: Option<StreamInfo>,
    pub decoder: Option<crate::decode::DecoderKind>,
    /// VideoFrames received.
    pub frames: u64,
    /// FrameAcks emitted.
    pub acks: u64,
    pub decode_errors: u64,
    /// Idle drains that failed.
    pub drain_errors: u64,
    pub keyframe_requests: u64,
    /// Pictures handed to the frame slot.
    pub presented: u64,
    pub configs: u64,
    pub resets: u64,
    pub resizes_sent: u64,
    /// Resyncs started (see [`Core::resync`]).
    pub resyncs: u64,
    pub decode_ms: Histogram,
    /// Wheel steps sent, by axis and the sign of the step as sent, as
    /// Wayland counts: "vertical+" (down), "vertical-" (up), "horizontal+"
    /// (right), "horizontal-" (left).
    pub wheel_steps_sent: BTreeMap<String, u64>,
    /// Smooth scroll events sent (a part of a notch, `discrete` empty).
    pub smooth_scrolls_sent: u64,
    /// Ends of a smooth scroll (`stop`) sent.
    pub scroll_stops_sent: u64,
    /// Button presses sent, by Linux button code.
    pub button_presses_sent: BTreeMap<u32, u64>,
    /// Keys held down now (sent Down, no Up yet): zero in a session that is
    /// not shown, whatever was held when it was switched away from.
    pub keys_down: u32,
    /// Buttons held down now, likewise.
    pub buttons_down: u32,
}

impl SessionStats {
    /// Copies `other` into `self` in place without reallocating the histogram
    /// buckets, refreshing the wheel/button maps only when `maps_changed`.
    pub(crate) fn copy_from(
        &mut self,
        other: &Self,
        decoder: crate::decode::DecoderKind,
        maps_changed: bool,
    ) {
        self.video_bytes = other.video_bytes;
        self.decode_total_ms = other.decode_total_ms;
        self.immediate_frames = other.immediate_frames;
        self.immediate_decode_total_ms = other.immediate_decode_total_ms;
        self.stream_info = other.stream_info;
        self.decoder = Some(decoder);
        self.frames = other.frames;
        self.acks = other.acks;
        self.decode_errors = other.decode_errors;
        self.drain_errors = other.drain_errors;
        self.keyframe_requests = other.keyframe_requests;
        self.presented = other.presented;
        self.configs = other.configs;
        self.resets = other.resets;
        self.resizes_sent = other.resizes_sent;
        self.resyncs = other.resyncs;
        self.decode_ms.copy_from(&other.decode_ms);
        if maps_changed {
            self.wheel_steps_sent.clone_from(&other.wheel_steps_sent);
            self.button_presses_sent
                .clone_from(&other.button_presses_sent);
        }
        self.smooth_scrolls_sent = other.smooth_scrolls_sent;
        self.scroll_stops_sent = other.scroll_stops_sent;
        self.keys_down = other.keys_down;
        self.buttons_down = other.buttons_down;
    }

    /// Counts the wheel steps, smooth scrolls and button presses in a message
    /// sent. Returns true when either breakdown map changed.
    fn count_sent(&mut self, msg: &ClientMsg) -> bool {
        match msg {
            ClientMsg::PointerAxis {
                axis,
                discrete: Some(steps),
                ..
            } if *steps != 0 => {
                let key = match (axis, *steps > 0) {
                    (Axis::Vertical, true) => "vertical+",
                    (Axis::Vertical, false) => "vertical-",
                    (Axis::Horizontal, true) => "horizontal+",
                    (Axis::Horizontal, false) => "horizontal-",
                };
                let add = u64::from(steps.unsigned_abs());
                if let Some(count) = self.wheel_steps_sent.get_mut(key) {
                    *count += add;
                } else {
                    self.wheel_steps_sent.insert(key.to_owned(), add);
                }
                true
            }
            ClientMsg::PointerAxis {
                discrete: None,
                stop: true,
                ..
            } => {
                self.scroll_stops_sent += 1;
                false
            }
            ClientMsg::PointerAxis { discrete: None, .. } => {
                self.smooth_scrolls_sent += 1;
                false
            }
            ClientMsg::PointerButton {
                button,
                pressed: true,
            } => {
                *self.button_presses_sent.entry(*button).or_default() += 1;
                true
            }
            _ => false,
        }
    }
}

/// What happened to the colour of the pictures since the last
/// [`Core::take_colour`]: proof that a Sharp colour (Dual420) stream's
/// second half arrives, decodes and is shown as 4:4:4. Counters only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ColourCounts {
    /// VideoFrames received.
    pub frames: u64,
    /// Dual420 frames that carried their aux half; both halves went to the
    /// decoders.
    pub with_aux: u64,
    /// Dual420 frames without their aux half: dropped, keyframe asked.
    pub without_aux: u64,
    /// Aux halves on a Single420 stream: dropped, keyframe asked.
    pub stray_aux: u64,
    /// Pictures handed on with full colour (main and aux recombined).
    pub full: u64,
    /// Pictures handed on with 4:2:0 colour.
    pub half: u64,
    /// Decodes where one half gave a picture and the other did not.
    pub out_of_step: u64,
    /// Decodes whose main and aux pictures differed in size.
    pub size_mismatch: u64,
    /// Any other decode error.
    pub other_errors: u64,
}

impl ColourCounts {
    /// True when nothing was counted.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    AwaitHelloAck,
    AwaitStreamConfig,
    Streaming,
    Ended,
}

/// The current coded stream, for deciding whether a StreamConfig resets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Coded {
    size: (u32, u32),
    chroma: ChromaMode,
}

/// The client's protocol state machine; see the module docs.
#[derive(Debug)]
pub struct Core {
    phase: Phase,
    /// The Resize sent right after HelloAck (`--headless` starts clamped to
    /// 1920x1080, so the client must ask for its size).
    initial: ResizeReq,
    /// The newest layout the window sent before the HelloAck: the window
    /// sends each layout once, so one dropped here would never be resent.
    pending_keymap: Option<String>,
    last_resize: Option<ResizeReq>,
    /// A resync was sent and no picture has arrived since.
    resyncing: bool,
    /// The server's output is a private headless one (HelloAck's `headless`);
    /// true until the HelloAck says otherwise.
    headless: bool,
    /// What `client_caps` offered; a StreamConfig for anything else ends
    /// the session.
    colour: Colour,
    coded: Option<Coded>,
    geometry: Option<Geometry>,
    /// (frame_id, geometry) of each unit fed to the decoder and not yet
    /// released, oldest first (upstream `in_decoder`).
    in_decoder: VecDeque<(u64, Geometry)>,
    stats: SessionStats,
    /// Incremented whenever `stats.wheel_steps_sent` or
    /// `stats.button_presses_sent` changes, so the driver skips cloning those
    /// maps on iterations that did not touch them.
    maps_revision: u64,
    /// Counted since the last [`Core::take_colour`].
    colour_counts: ColourCounts,
    input: InputSide,
}

impl Core {
    /// A core that will ask for `initial` once the server's HelloAck is in.
    pub fn new(initial: ResizeReq) -> Self {
        Self {
            phase: Phase::AwaitHelloAck,
            initial,
            pending_keymap: None,
            last_resize: None,
            resyncing: false,
            headless: true,
            colour: Colour::Standard,
            coded: None,
            geometry: None,
            in_decoder: VecDeque::new(),
            stats: SessionStats::default(),
            maps_revision: 0,
            colour_counts: ColourCounts::default(),
            input: InputSide::new(KeyPipeline::new(
                Chord::ctrl_alt_home(),
                KeyPolicy::default(),
            )),
        }
    }

    /// The colour the Hello offered (`Colour::Standard` unless set).
    pub fn with_colour(mut self, colour: Colour) -> Self {
        self.colour = colour;
        self
    }

    /// Replaces the key pipeline (the release chord, the stand-in chord and
    /// the key policy come from the command line).
    pub fn with_pipeline(mut self, pipeline: KeyPipeline) -> Self {
        self.input = InputSide::new(pipeline);
        self
    }

    /// True while the AltGr filter waits for a key, so the driver arms its
    /// timer.
    pub fn input_holding(&self) -> bool {
        self.input.holding()
    }

    /// True while a smooth scroll waits for [`UiCmd::ScrollEnd`].
    pub fn input_scrolling(&self) -> bool {
        self.input.scrolling()
    }

    pub fn stats(&self) -> &SessionStats {
        &self.stats
    }

    /// Monotonic counter bumped whenever the wheel/button breakdown maps in
    /// [`Self::stats`] change.
    pub(crate) fn maps_revision(&self) -> u64 {
        self.maps_revision
    }

    /// With Sharp colour offered: the current stream's chroma (`None` before
    /// the first StreamConfig) and the colour counts since the last call,
    /// which restart at zero. `None` when Sharp colour was not offered.
    pub fn take_colour(&mut self) -> Option<(Option<ChromaMode>, ColourCounts)> {
        let counts = std::mem::take(&mut self.colour_counts);
        (self.colour == Colour::Sharp).then(|| (self.coded.map(|c| c.chroma), counts))
    }

    /// Asks a server that stopped sending pictures for its output again: a
    /// Resize [`ResizeReq::nudged`] from the last one, then the last one. A
    /// server that reset its output behind its own record ignores a Resize
    /// equal to the record, and a different size makes it set the mode and send
    /// a `StreamConfig` (see windows-quirks.md, "The remote compositor
    /// reloads"). `Resynced` follows with the first picture. Nothing happens
    /// before the first Resize or once the session has ended, and never for a
    /// mirrored screen: only a headless output the compositor reset has a
    /// mode behind the server's record, and a real output keeps its own.
    ///
    /// The Resizes are followed by an Up for every modifier the user does not
    /// hold: the remote may have missed one while it stalled.
    pub fn resync(&mut self) -> Vec<Action> {
        let (Phase::Streaming, Some(real), true) = (self.phase, self.last_resize, self.headless)
        else {
            return Vec::new();
        };
        self.resyncing = true;
        self.stats.resyncs += 1;
        self.stats.resizes_sent += 2;
        let mut actions = vec![
            Action::Ui(UiEvent::Resyncing),
            send(real.nudged().to_msg()),
            send(real.to_msg()),
        ];
        actions.extend(self.input.clear_modifiers().into_iter().map(send));
        actions
    }

    /// True once the session has ended; every later input is ignored.
    pub fn is_ended(&self) -> bool {
        self.phase == Phase::Ended
    }

    /// One server message with its payloads (see `link::read_server`).
    pub fn on_server(&mut self, msg: ServerMsg, main: Bytes, aux: Bytes) -> Vec<Action> {
        match (self.phase, msg) {
            (Phase::Ended, _) => Vec::new(),
            (_, ServerMsg::Ping { t }) => vec![send(ClientMsg::Pong { t })],
            (_, ServerMsg::Error { code, message, .. }) => {
                let message = bounded_message(&message);
                let reason = if is_incompatible(code) {
                    EndReason::Incompatible(message)
                } else if code == ERROR_ENDED_BY_HOST {
                    EndReason::EndedByHost(message)
                } else {
                    EndReason::ServerError { code, message }
                };
                self.end(reason)
            }
            (
                Phase::AwaitHelloAck,
                ServerMsg::HelloAck {
                    version,
                    session,
                    features,
                    ..
                },
            ) => self.on_hello_ack(version, session, features),
            (Phase::AwaitStreamConfig | Phase::Streaming, msg @ ServerMsg::StreamConfig { .. }) => {
                self.on_stream_config(msg)
            }
            (Phase::Streaming, ServerMsg::VideoFrame { frame_id, .. }) => {
                self.on_video_frame(frame_id, main, aux)
            }
            (
                Phase::Streaming,
                ServerMsg::CursorShape {
                    id,
                    width,
                    height,
                    hot_x,
                    hot_y,
                    ..
                },
            ) => vec![Action::Ui(UiEvent::Cursor(CursorImage {
                id,
                width,
                height,
                hot: (hot_x, hot_y),
                argb: main,
            }))],
            (Phase::Streaming | Phase::AwaitStreamConfig, msg) if is_clipboard(&msg) => msg
                .into_clipboard()
                .map(|clip| vec![Action::Clipboard(clip, main)])
                .unwrap_or_default(),
            (Phase::Streaming | Phase::AwaitStreamConfig, ServerMsg::HelloAck { .. }) => Vec::new(),
            (Phase::Streaming, _) => Vec::new(),
            (Phase::AwaitHelloAck | Phase::AwaitStreamConfig, other) => self.end(EndReason::Link(
                format!("unexpected message before StreamConfig: {}", name(&other)),
            )),
        }
    }

    /// The result of an [`Action::Decode`]. The FrameAck comes first,
    /// whatever the result.
    pub fn decoded(&mut self, done: Decoded) -> Vec<Action> {
        if self.phase == Phase::Ended {
            return Vec::new();
        }
        self.stats.decode_ms.record(done.decode_ms);
        self.stats.decode_total_ms += f64::from(done.decode_ms);
        let mut actions = vec![self.ack(done.frame_id, done.now_ms)];
        match done.result {
            Ok(Some(frame)) => {
                self.stats.immediate_frames += 1;
                self.stats.immediate_decode_total_ms += f64::from(done.decode_ms);
                actions.push(self.present(frame, done.frame_id));
            }
            Ok(None) => {}
            Err(e) => {
                self.stats.decode_errors += 1;
                let counter = match e {
                    DecodeError::OutOfStep => &mut self.colour_counts.out_of_step,
                    DecodeError::AuxSize { .. } => &mut self.colour_counts.size_mismatch,
                    _ => &mut self.colour_counts.other_errors,
                };
                *counter += 1;
                self.in_decoder.clear();
                actions.push(self.request_keyframe());
            }
        }
        actions
    }

    /// The result of an idle drain (`CpuDecoder::flush`). Never acks: the
    /// unit was acked when it was fed. A failed drain is treated like a
    /// mid-stream decode error: the queue is dropped and a keyframe is
    /// asked for, so the driver does not keep flushing a dead decoder.
    pub fn drained(&mut self, result: Result<Option<YuvFrame>, DecodeError>) -> Vec<Action> {
        match (self.phase, result) {
            (Phase::Ended, _) | (_, Ok(None)) => Vec::new(),
            (_, Ok(Some(frame))) => {
                let fallback = self.in_decoder.back().map_or(0, |(id, _)| *id);
                vec![self.present(frame, fallback)]
            }
            (_, Err(_)) => {
                self.stats.drain_errors += 1;
                self.in_decoder.clear();
                vec![self.request_keyframe()]
            }
        }
    }

    pub fn on_ui(&mut self, cmd: UiCmd) -> Vec<Action> {
        let actions = self.on_ui_cmd(cmd);
        (self.stats.keys_down, self.stats.buttons_down) = self.input.held();
        actions
    }

    fn on_ui_cmd(&mut self, cmd: UiCmd) -> Vec<Action> {
        match (self.phase, cmd) {
            (Phase::Ended, _) => Vec::new(),
            (Phase::AwaitHelloAck, UiCmd::Resize(req)) => {
                self.initial = req;
                Vec::new()
            }
            (_, UiCmd::Resize(req)) => self.resize(req).into_iter().collect(),
            (_, UiCmd::Bye) => {
                let mut actions: Vec<Action> =
                    self.input.release_all().into_iter().map(send).collect();
                actions.push(send(ClientMsg::Bye));
                actions.extend(self.end(EndReason::Bye));
                actions
            }
            (phase, UiCmd::ReleaseGrab) => {
                let mut actions = if phase == Phase::AwaitHelloAck {
                    self.input.release_all();
                    Vec::new()
                } else {
                    self.on_input(UiCmd::ReleaseInput)
                };
                actions.push(Action::Ui(UiEvent::GrabReleased));
                actions
            }
            (Phase::AwaitHelloAck, cmd @ (UiCmd::Key(_) | UiCmd::Tick(_))) => self
                .on_input(cmd)
                .into_iter()
                .filter(|action| matches!(action, Action::Ui(_)))
                .collect(),
            (Phase::AwaitHelloAck, UiCmd::ReleaseInput) => {
                self.input.release_all();
                Vec::new()
            }
            (Phase::AwaitHelloAck, UiCmd::Keymap(keymap)) => {
                self.pending_keymap = Some(keymap);
                Vec::new()
            }
            (Phase::Streaming, UiCmd::RequestKeyframe) => vec![self.request_keyframe()],
            (_, UiCmd::RequestKeyframe) => Vec::new(),
            (Phase::AwaitHelloAck, _) => Vec::new(),
            (_, cmd) => self.on_input(cmd),
        }
    }

    fn on_input(&mut self, cmd: UiCmd) -> Vec<Action> {
        let msgs = match cmd {
            UiCmd::Key(key) => return key_actions(self.input.key(key)),
            UiCmd::Tick(now_ms) => return key_actions(self.input.tick(now_ms)),
            UiCmd::Keys(events) => self.input.keys(events),
            UiCmd::Pointer(event) => self.input.pointer(event),
            UiCmd::Wheel { axis, delta } => self.input.wheel(axis, delta),
            UiCmd::ScrollEnd => self.input.scroll_end(),
            UiCmd::ReleaseInput => self.input.release_all(),
            UiCmd::Keymap(keymap) => vec![ClientMsg::Keymap { keymap }],
            UiCmd::ClearModifiers { user_holds } => {
                self.input.release_modifiers_not_held(&user_holds)
            }
            UiCmd::Locks { caps, num } => {
                if self.input.lock_sync() {
                    vec![ClientMsg::Locks { caps, num }]
                } else {
                    Vec::new()
                }
            }
            UiCmd::Resize(_) | UiCmd::Bye | UiCmd::ReleaseGrab | UiCmd::RequestKeyframe => {
                Vec::new()
            }
        };
        for msg in &msgs {
            if self.stats.count_sent(msg) {
                self.maps_revision = self.maps_revision.wrapping_add(1);
            }
        }
        msgs.into_iter().map(send).collect()
    }

    fn on_hello_ack(
        &mut self,
        version: u16,
        session: SessionInfo,
        features: Vec<String>,
    ) -> Vec<Action> {
        if version != PROTOCOL_VERSION {
            return self.end(EndReason::Incompatible(
                version_mismatch(PROTOCOL_VERSION, version).to_owned(),
            ));
        }
        self.phase = Phase::AwaitStreamConfig;
        self.headless = session.headless;
        self.input.suppress_pre_ack_keys();
        (self.stats.keys_down, self.stats.buttons_down) = self.input.held();
        let mut actions = vec![Action::Ui(UiEvent::Connected(session))];
        if features.iter().any(|feature| feature == FEATURE_LOCK_STATE) {
            self.input.set_lock_sync(true);
            actions.push(Action::Ui(UiEvent::LockSync));
        }
        if features
            .iter()
            .any(|feature| feature == FEATURE_CLIENT_REPEAT)
        {
            self.input.set_repeat_mode(RepeatMode::Client);
        }
        actions.extend(self.resize(self.initial));
        if let Some(keymap) = self.pending_keymap.take() {
            actions.extend(self.on_input(UiCmd::Keymap(keymap)));
        }
        actions
    }

    fn on_stream_config(&mut self, msg: ServerMsg) -> Vec<Action> {
        let ServerMsg::StreamConfig {
            codec,
            chroma,
            pipeline,
            width,
            height,
            scale_milli,
            view_width,
            view_height,
            fps_cap,
            ..
        } = msg
        else {
            return Vec::new();
        };
        if let Err(problem) = validate_stream(codec, chroma, (width, height), self.colour) {
            return self.end(EndReason::Link(problem));
        }
        let coded = Coded {
            size: (width, height),
            chroma,
        };
        let geometry = Geometry {
            stream: (width, height),
            view: (view_width, view_height),
            scale_milli,
        };
        self.stats.configs += 1;
        self.phase = Phase::Streaming;
        self.geometry = Some(geometry);
        let mut actions = Vec::new();
        let decoder = if self.coded == Some(coded) {
            DecoderChange::Kept
        } else {
            self.coded = Some(coded);
            self.in_decoder.clear();
            self.stats.resets += 1;
            actions.push(Action::ResetDecoder(chroma));
            DecoderChange::Reset
        };
        let info = StreamInfo {
            geometry,
            fps_cap,
            chroma,
            pipeline,
            decoder,
        };
        self.stats.stream_info = Some(info);
        actions.push(Action::Ui(UiEvent::StreamConfig(info)));
        actions
    }

    fn on_video_frame(&mut self, frame_id: u64, main: Bytes, aux: Bytes) -> Vec<Action> {
        self.stats.frames += 1;
        self.stats.video_bytes += (main.len() + aux.len()) as u64;
        self.colour_counts.frames += 1;
        let dual = self.coded.is_some_and(|c| c.chroma == ChromaMode::Dual420);
        match (dual, aux.is_empty()) {
            (true, false) => self.colour_counts.with_aux += 1,
            (true, true) => self.colour_counts.without_aux += 1,
            (false, false) => self.colour_counts.stray_aux += 1,
            (false, true) => {}
        }
        if dual == aux.is_empty() {
            // Upstream: gliff-server does not read `decoded_at_ms`.
            return vec![self.ack(frame_id, 0), self.request_keyframe()];
        }
        let geometry = self.current_geometry();
        self.in_decoder.push_back((frame_id, geometry));
        let mut actions = Vec::new();
        if std::mem::take(&mut self.resyncing) {
            actions.push(Action::Ui(UiEvent::Resynced));
        }
        actions.push(Action::Decode {
            frame_id,
            main,
            aux,
        });
        actions
    }

    fn resize(&mut self, req: ResizeReq) -> Option<Action> {
        if self.last_resize == Some(req) {
            return None;
        }
        self.last_resize = Some(req);
        self.stats.resizes_sent += 1;
        Some(send(req.to_msg()))
    }

    fn ack(&mut self, frame_id: u64, now_ms: u64) -> Action {
        self.stats.acks += 1;
        send(ClientMsg::FrameAck {
            frame_id,
            decoded_at_ms: now_ms,
        })
    }

    fn request_keyframe(&mut self) -> Action {
        self.stats.keyframe_requests += 1;
        send(ClientMsg::RequestKeyframe)
    }

    /// Pops the oldest queued unit for a released picture; with nothing
    /// queued it takes the current geometry and `fallback_id`.
    fn present(&mut self, frame: YuvFrame, fallback_id: u64) -> Action {
        let (frame_id, geometry) = self
            .in_decoder
            .pop_front()
            .unwrap_or_else(|| (fallback_id, self.current_geometry()));
        self.stats.presented += 1;
        match frame.sampling() {
            Sampling::Full => self.colour_counts.full += 1,
            Sampling::Half => self.colour_counts.half += 1,
        }
        Action::Present(Picture {
            frame,
            geometry,
            frame_id,
        })
    }

    fn current_geometry(&self) -> Geometry {
        self.geometry.unwrap_or(Geometry {
            stream: (0, 0),
            view: (0, 0),
            scale_milli: 0,
        })
    }

    fn end(&mut self, reason: EndReason) -> Vec<Action> {
        self.phase = Phase::Ended;
        vec![Action::Ui(UiEvent::Ended(reason))]
    }
}

fn key_actions(out: KeyOut) -> Vec<Action> {
    let mut actions: Vec<Action> = out.msgs.into_iter().map(send).collect();
    if out.released {
        actions.push(Action::Ui(UiEvent::GrabReleased));
    }
    actions
}

fn send(msg: ClientMsg) -> Action {
    Action::Send(msg, Bytes::new())
}

/// Only what `client_caps` advertised, at a size the decoder takes.
fn validate_stream(
    codec: Codec,
    chroma: ChromaMode,
    (width, height): (u32, u32),
    colour: Colour,
) -> Result<(), String> {
    if codec != Codec::H264 || !colour.offered().contains(&chroma) {
        let offered = match colour {
            Colour::Standard => "Single420",
            Colour::Sharp => "Dual420 and Single420",
        };
        return Err(format!(
            "unsupported stream {codec:?}/{chroma:?}; the client advertised H264/{offered} only"
        ));
    }
    let fits = width > 0
        && height > 0
        && width <= MAX_DECODE.0
        && height <= MAX_DECODE.1
        && width.is_multiple_of(2)
        && height.is_multiple_of(2);
    if fits {
        Ok(())
    } else {
        Err(format!(
            "invalid stream dimensions {width}x{height}; expected even dimensions within {}x{}",
            MAX_DECODE.0, MAX_DECODE.1
        ))
    }
}

/// The most characters of a server's error text that are kept: the text goes
/// to the log and the screen, and a server may send a megabyte of it.
const MAX_ERROR_CHARS: usize = 512;

/// The server's error text cut to [`MAX_ERROR_CHARS`], with control
/// characters (a line break could fake a log line) shown as `?`.
fn bounded_message(message: &str) -> String {
    let mut out: String = message
        .chars()
        .take(MAX_ERROR_CHARS)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    if message.chars().nth(MAX_ERROR_CHARS).is_some() {
        out.push('…');
    }
    out
}

/// Whether the server message is one of the five clipboard messages.
fn is_clipboard(msg: &ServerMsg) -> bool {
    matches!(
        msg,
        ServerMsg::ClipboardOffer { .. }
            | ServerMsg::ClipboardRequest { .. }
            | ServerMsg::ClipboardData { .. }
            | ServerMsg::ClipboardAck { .. }
            | ServerMsg::ClipboardAbort { .. }
    )
}

/// The variant name, for errors (the payload can be large).
fn name(msg: &ServerMsg) -> &'static str {
    match msg {
        ServerMsg::HelloAck { .. } => "HelloAck",
        ServerMsg::StreamConfig { .. } => "StreamConfig",
        ServerMsg::VideoFrame { .. } => "VideoFrame",
        ServerMsg::CursorShape { .. } => "CursorShape",
        ServerMsg::CursorPos { .. } => "CursorPos",
        ServerMsg::Pong { .. } => "Pong",
        ServerMsg::Ping { .. } => "Ping",
        ServerMsg::Error { .. } => "Error",
        _ => "a clipboard message",
    }
}

#[cfg(test)]
mod tests;
