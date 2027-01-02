//! The client's session loop on its own thread: ssh, the protocol
//! [`Core`], the decoder, and the hand-off to the UI.

use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::task::Context;
use std::task::Poll;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use bytes::Bytes;
use gliff_proto::msg::ChromaMode;
use gliff_proto::msg::ClientMsg;
use gliff_proto::msg::ServerMsg;
use gliff_transport::Framed;
use tokio::io::AsyncWrite;
use tokio::io::BufWriter;
use tokio::process::Child;
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

use super::Action;
use super::Colour;
use super::ColourCounts;
use super::Core;
use super::Decoded;
use super::EndReason;
use super::ResizeReq;
use super::SessionStats;
use super::UiCmd;
use super::UiEvent;
use super::client_caps;
use super::hello;
use super::resync::Watch;
use crate::altgr::DEADLINE_MS;
use crate::clip_link;
use crate::clip_link::EngineThread;
use crate::clip_link::Port;
use crate::connect::SshFailure;
use crate::connect::from_spawn_error;
use crate::connect::log_line;
use crate::decode::DecodeError;
use crate::decode::DecoderKind;
use crate::decode::VideoDecoder;
use crate::frame_slot::FrameSlot;
use crate::h264;
use crate::input::InputOptions;
use crate::keymap::Press;
use crate::link::Inbound;
use crate::link::read_server;
use crate::pointer::PointerEvent;
use crate::process_tree::ProcessTree;
use crate::ssh::SshSpec;
use crate::ssh::diagnose;
use crate::ssh::spawn;
use crate::yuv::GpuDeviceSlot;
use crate::yuv::YuvFrame;

/// With a held frame and no input for this long, flush the decoder (as
/// upstream's `IDLE_DRAIN`, net.rs).
pub const IDLE_DRAIN: Duration = Duration::from_millis(150);
/// How long after a key arrives the AltGr filter's deadline has passed: the
/// filter waits [`DEADLINE_MS`] and gives up when more than that has gone.
const KEY_HOLD: Duration = Duration::from_millis(DEADLINE_MS as u64 + 1);
/// How long after the last wheel message an open smooth scroll ends: longer
/// than the gap between a touchpad's messages, including the inertia
/// Windows adds after the fingers lift.
const SCROLL_END_GAP: Duration = Duration::from_millis(150);
/// The most queued commands one coalescing pass reads, so a flood of mouse
/// motion cannot starve the socket.
const COALESCE_LIMIT: usize = 256;

/// How often a Sharp colour session logs its colour counts.
const COLOUR_REPORT: Duration = Duration::from_secs(5);
/// How long ssh may take to exit after Bye and stdin EOF.
pub const EXIT_WAIT: Duration = Duration::from_secs(5);

/// How long a lost link waits for ssh to exit before it stops looking for
/// ssh's reason: a connection that ssh failed to make exits at once.
const LINK_EXIT_WAIT: Duration = Duration::from_secs(1);

/// Wakes the UI thread from the session thread. Both calls must be cheap
/// and never block (the Win32 one is a `PostMessageW`).
pub trait Waker: Send + Sync + 'static {
    /// A picture is in the slot.
    fn frame(&self);
    /// An event is in the queue, or the session ended.
    fn event(&self);
}

/// What the session needs to start.
#[derive(Debug, Clone)]
pub struct Options {
    pub spec: SshSpec,
    /// The size the client advertises (`client_caps`).
    pub panel: (u32, u32),
    /// The first Resize, sent after HelloAck.
    pub initial: ResizeReq,
    /// The chroma modes the client offers (the machine's Sharp colour).
    pub colour: Colour,
    /// Keys: the layout, the chords and the policy.
    pub input: InputOptions,
    /// Try the GPU decoder first (the machine's GPU decode choice).
    pub gpu_decode: bool,
}

/// How the session ended, from [`SessionHandle::join`].
#[derive(Debug, Clone)]
pub struct SessionEnd {
    /// `None` only if the session thread failed before the protocol ran.
    pub reason: Option<EndReason>,
    /// ssh's exit code; `None` if it was killed or never started.
    pub ssh_exit: Option<i32>,
    /// Problems outside the protocol (spawn, write, wait), in order.
    pub errors: Vec<String>,
    pub stats: SessionStats,
    /// Pictures the frame slot replaced before the UI took them, read by
    /// [`SessionHandle::join`] (the session thread leaves it at 0).
    pub slot_dropped: u64,
    pub stderr_log: Option<PathBuf>,
}

/// Whether a whole run ended cleanly: every session said Bye and its ssh
/// exited 0, and none failed to start. A run that never opened a machine
/// (the window started empty and was closed) is clean.
pub fn run_was_clean(start_failures: u32, ends: &[SessionEnd]) -> bool {
    start_failures == 0
        && ends
            .iter()
            .all(|end| matches!(end.reason, Some(EndReason::Bye)) && end.ssh_exit == Some(0))
}

/// The UI's side of a running session.
pub struct SessionHandle {
    cmds: mpsc::UnboundedSender<UiCmd>,
    events: std::sync::mpsc::Receiver<UiEvent>,
    slot: Arc<FrameSlot>,
    stats: Arc<Mutex<SessionStats>>,
    thread: Option<std::thread::JoinHandle<SessionEnd>>,
    /// [`SshSpec::log_tag`](crate::ssh::SshSpec::log_tag) for the end line.
    tag: Option<u32>,
}

impl SessionHandle {
    /// Sends a command; after the session ended it is dropped.
    pub fn send(&self, cmd: UiCmd) {
        let _ = self.cmds.send(cmd);
    }

    /// The next queued event, without blocking.
    pub fn try_event(&self) -> Option<UiEvent> {
        self.events.try_recv().ok()
    }

    /// A sender for the hook thread, which feeds keys straight to the
    /// session.
    pub fn commands(&self) -> mpsc::UnboundedSender<UiCmd> {
        self.cmds.clone()
    }

    pub fn slot(&self) -> &Arc<FrameSlot> {
        &self.slot
    }

    /// A snapshot of the counters.
    pub fn stats(&self) -> SessionStats {
        crate::sync::lock(&self.stats).clone()
    }

    pub fn is_finished(&self) -> bool {
        self.thread
            .as_ref()
            .is_none_or(std::thread::JoinHandle::is_finished)
    }

    /// Waits for the thread and writes the session end line. Send
    /// [`UiCmd::Bye`] first, or this waits for the server to end the session.
    pub fn join(mut self) -> SessionEnd {
        let stats = self.stats();
        let end = match self.thread.take().map(std::thread::JoinHandle::join) {
            Some(Ok(end)) => end,
            Some(Err(_)) => SessionEnd {
                reason: None,
                ssh_exit: None,
                errors: vec!["session thread panicked".to_owned()],
                stats,
                slot_dropped: 0,
                stderr_log: None,
            },
            None => SessionEnd {
                reason: None,
                ssh_exit: None,
                errors: vec!["session already joined".to_owned()],
                stats,
                slot_dropped: 0,
                stderr_log: None,
            },
        };
        let end = SessionEnd {
            slot_dropped: self.slot.dropped(),
            ..end
        };
        let tail = if end.ssh_exit == Some(0) {
            None
        } else {
            end.stderr_log
                .as_deref()
                .and_then(crate::end_log::read_stderr_tail)
        };
        crate::logging::line(&crate::end_log::session_end_line(
            self.tag,
            &end,
            tail.as_deref(),
        ));
        end
    }
}

/// Starts the session thread. Dropping every clone of the handle's
/// command sender (dropping the handle) says Bye.
pub fn start(opts: Options, waker: Arc<dyn Waker>) -> std::io::Result<SessionHandle> {
    start_with_clipboard(opts, waker, None)
}

/// [`start`], with the clipboard engine run on the session's link when a
/// [`Port`] is given. Without one the server's clipboard traffic is dropped
/// and nothing is offered.
pub fn start_with_clipboard(
    opts: Options,
    waker: Arc<dyn Waker>,
    clipboard: Option<Port>,
) -> std::io::Result<SessionHandle> {
    start_with_gpu(opts, waker, clipboard, None)
}

/// [`start_with_clipboard`], optionally sharing the presenter's GPU device slot
/// so decoded frames stay on VRAM and live sessions rebind on device reset.
pub fn start_with_gpu(
    opts: Options,
    waker: Arc<dyn Waker>,
    clipboard: Option<Port>,
    gpu_slot: Option<GpuDeviceSlot>,
) -> std::io::Result<SessionHandle> {
    let (cmds, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, events) = std::sync::mpsc::channel();
    let slot = Arc::new(FrameSlot::default());
    let stats = Arc::new(Mutex::new(SessionStats::default()));
    let tag = opts.spec.log_tag;
    let thread = std::thread::Builder::new()
        .name("gliff-session".to_owned())
        .spawn({
            let (slot, stats) = (slot.clone(), stats.clone());
            move || {
                let out = Out {
                    events: event_tx,
                    slot,
                    stats,
                    waker,
                };
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                match runtime {
                    Ok(runtime) => {
                        let mut end = runtime.block_on(run(opts, cmd_rx, out, clipboard, gpu_slot));
                        end.errors.extend(close_runtime(runtime));
                        end
                    }
                    Err(e) => out.fail(format!("runtime: {e}")),
                }
            }
        })?;
    Ok(SessionHandle {
        cmds,
        events,
        slot,
        stats,
        thread: Some(thread),
        tag,
    })
}

/// How long the session thread waits, after the session ended, for work its
/// runtime still runs on blocking threads.
pub(crate) const RUNTIME_CLOSE_WAIT: Duration = Duration::from_secs(1);

/// Shuts the session's runtime down once the session has ended. Says what
/// was left running, if anything was.
fn close_runtime(runtime: Runtime) -> Option<String> {
    let started = Instant::now();
    runtime.shutdown_timeout(RUNTIME_CLOSE_WAIT);
    (started.elapsed() >= RUNTIME_CLOSE_WAIT).then(|| {
        format!(
            "session runtime: blocking work still running {}s after the session ended, left behind",
            RUNTIME_CLOSE_WAIT.as_secs()
        )
    })
}

/// Where the loop's results go.
struct Out {
    events: std::sync::mpsc::Sender<UiEvent>,
    slot: Arc<FrameSlot>,
    stats: Arc<Mutex<SessionStats>>,
    waker: Arc<dyn Waker>,
}

impl Out {
    fn event(&self, event: UiEvent) {
        let _ = self.events.send(event);
        self.waker.event();
    }

    /// Copies `stats` with `decoder` into the shared slot in place, without
    /// reallocating the histogram or cloning unchanged breakdown maps.
    fn update(&self, stats: &SessionStats, decoder: DecoderKind, maps_changed: bool) {
        crate::sync::lock(&self.stats).copy_from(stats, decoder, maps_changed);
    }

    /// Stores `stats` with `decoder` set, and returns that copy. The copy
    /// written into [`SessionEnd`] has to carry the decoder: the core's own
    /// counters never do, and a session that ends before the one-second
    /// stats tick would otherwise leave no video label.
    fn publish(&self, stats: &SessionStats, decoder: DecoderKind) -> SessionStats {
        let mut guard = crate::sync::lock(&self.stats);
        guard.copy_from(stats, decoder, true);
        guard.clone()
    }

    /// A session that never reached the protocol: tell the UI it ended.
    fn fail(&self, error: String) -> SessionEnd {
        self.fail_with(EndReason::Link(error.clone()), error)
    }

    /// [`Out::fail`] with the reason the UI is told.
    fn fail_with(&self, reason: EndReason, error: String) -> SessionEnd {
        self.event(UiEvent::Ended(reason.clone()));
        SessionEnd {
            reason: Some(reason),
            ssh_exit: None,
            errors: vec![error],
            stats: SessionStats::default(),
            slot_dropped: 0,
            stderr_log: None,
        }
    }
}

/// How many server messages wait for the session at most. The reader waits
/// when the queue is full, so a server that sends faster than the session
/// consumes is slowed by the pipe instead of filling memory.
const INBOUND_QUEUE: usize = 32;

type InboundRx = mpsc::Receiver<(Instant, Result<Inbound, String>)>;

enum DecodeReq {
    Decode {
        frame_id: u64,
        main: Bytes,
        aux: Bytes,
    },
    Reset(ChromaMode),
    Flush,
}

enum DecodeDone {
    Decoded {
        frame_id: u64,
        result: Result<Option<YuvFrame>, DecodeError>,
        decode_ms: f32,
        before: DecoderKind,
        kind: DecoderKind,
        has_pending: bool,
        notes: Vec<String>,
    },
    Reset {
        error: Option<String>,
        before: DecoderKind,
        kind: DecoderKind,
        has_pending: bool,
        notes: Vec<String>,
    },
    Flushed {
        result: Result<Option<YuvFrame>, DecodeError>,
        kind: DecoderKind,
        has_pending: bool,
        notes: Vec<String>,
    },
}

struct DecodeWorker {
    req_tx: Option<std::sync::mpsc::Sender<DecodeReq>>,
    done_rx: mpsc::UnboundedReceiver<DecodeDone>,
    thread: Option<std::thread::JoinHandle<()>>,
    kind: DecoderKind,
    has_pending: bool,
    in_flight: usize,
}

impl DecodeWorker {
    fn start(
        gpu_decode: bool,
        gpu_slot: Option<GpuDeviceSlot>,
    ) -> Result<(Self, Vec<String>), String> {
        let (req_tx, req_rx) = std::sync::mpsc::channel::<DecodeReq>();
        let (done_tx, done_rx) = mpsc::unbounded_channel::<DecodeDone>();
        let (init_tx, init_rx) =
            std::sync::mpsc::sync_channel::<Result<(DecoderKind, Vec<String>), String>>(1);
        let thread = std::thread::Builder::new()
            .name("gliff-decode".to_owned())
            .spawn(move || {
                let (mut bound_gen, initial_dev) = match &gpu_slot {
                    Some(slot) => slot.snapshot(),
                    None => (0, None),
                };
                let mut awaiting_idr = false;
                let mut decoder = match VideoDecoder::new_with_gpu(gpu_decode, initial_dev) {
                    Ok(d) => d,
                    Err(e) => {
                        let _ = init_tx.send(Err(e.to_string()));
                        return;
                    }
                };
                let notes = decoder.take_notes();
                let kind = decoder.kind();
                if init_tx.send(Ok((kind, notes))).is_err() {
                    return;
                }
                while let Ok(req) = req_rx.recv() {
                    let msg = match req {
                        DecodeReq::Decode {
                            frame_id,
                            main,
                            aux,
                        } => {
                            let before = decoder.kind();
                            let t = Instant::now();
                            let has_keyframe = |m: &[u8], a: &[u8]| {
                                h264::has_sps(m) && (a.is_empty() || h264::has_sps(a))
                            };
                            let mut rebound_error = None;
                            if gpu_decode
                                && let Some(slot) = &gpu_slot
                                && slot.generation() != bound_gen
                            {
                                let (new_gen, dev) = slot.snapshot();
                                bound_gen = new_gen;
                                match decoder.rebind_gpu(dev) {
                                    Ok(()) => {
                                        if !has_keyframe(&main, &aux) {
                                            awaiting_idr = true;
                                            rebound_error = Some(DecodeError::Gpu(
                                                "GPU device recreated; awaiting keyframe"
                                                    .to_owned(),
                                            ));
                                        }
                                    }
                                    Err(e) => rebound_error = Some(e),
                                }
                            }
                            let result = if let Some(err) = rebound_error {
                                Err(err)
                            } else if awaiting_idr {
                                if has_keyframe(&main, &aux) {
                                    awaiting_idr = false;
                                    decoder.decode(&main, &aux)
                                } else {
                                    Err(DecodeError::Gpu(
                                        "GPU device recreated; awaiting keyframe".to_owned(),
                                    ))
                                }
                            } else {
                                decoder.decode(&main, &aux)
                            };
                            let decode_ms = (t.elapsed().as_secs_f64() * 1000.0) as f32;
                            DecodeDone::Decoded {
                                frame_id,
                                result,
                                decode_ms,
                                before,
                                kind: decoder.kind(),
                                has_pending: decoder.has_pending(),
                                notes: decoder.take_notes(),
                            }
                        }
                        DecodeReq::Reset(chroma) => {
                            let before = decoder.kind();
                            awaiting_idr = false;
                            let error = if gpu_decode
                                && let Some(slot) = &gpu_slot
                                && slot.generation() != bound_gen
                            {
                                let (new_gen, dev) = slot.snapshot();
                                bound_gen = new_gen;
                                let res = decoder.rebind_gpu_for(dev, chroma);
                                if res.is_ok() {
                                    awaiting_idr = true;
                                }
                                res
                            } else {
                                decoder.reset(chroma)
                            }
                            .err()
                            .map(|e| e.to_string());
                            DecodeDone::Reset {
                                error,
                                before,
                                kind: decoder.kind(),
                                has_pending: decoder.has_pending(),
                                notes: decoder.take_notes(),
                            }
                        }
                        DecodeReq::Flush => {
                            let result = decoder.flush();
                            DecodeDone::Flushed {
                                result,
                                kind: decoder.kind(),
                                has_pending: decoder.has_pending(),
                                notes: decoder.take_notes(),
                            }
                        }
                    };
                    if done_tx.send(msg).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| format!("decode thread: {e}"))?;
        let (kind, notes) = match init_rx.recv() {
            Ok(Ok(ok)) => ok,
            Ok(Err(e)) => {
                let _ = thread.join();
                return Err(e);
            }
            Err(_) => {
                let _ = thread.join();
                return Err("decode thread ended during start".to_owned());
            }
        };
        Ok((
            Self {
                req_tx: Some(req_tx),
                done_rx,
                thread: Some(thread),
                kind,
                has_pending: false,
                in_flight: 0,
            },
            notes,
        ))
    }

    fn send(&mut self, req: DecodeReq) {
        if let Some(tx) = &self.req_tx
            && tx.send(req).is_ok()
        {
            self.in_flight += 1;
        }
    }

    fn in_flight(&self) -> bool {
        self.in_flight > 0
    }

    fn kind(&self) -> DecoderKind {
        self.kind
    }

    fn has_pending(&self) -> bool {
        self.has_pending
    }

    async fn recv(&mut self) -> Option<DecodeDone> {
        let done = self.done_rx.recv().await?;
        self.in_flight = self.in_flight.saturating_sub(1);
        match &done {
            DecodeDone::Decoded {
                kind, has_pending, ..
            }
            | DecodeDone::Reset {
                kind, has_pending, ..
            }
            | DecodeDone::Flushed {
                kind, has_pending, ..
            } => {
                self.kind = *kind;
                self.has_pending = *has_pending;
            }
        }
        Some(done)
    }

    fn take_panic(&mut self) -> Option<String> {
        let thread = self.thread.take()?;
        match thread.join() {
            Ok(()) => None,
            Err(payload) => {
                let msg = payload
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                    .unwrap_or("unknown panic");
                Some(format!("decode thread panicked: {msg}"))
            }
        }
    }

    fn stop(mut self) {
        self.req_tx = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

async fn run(
    opts: Options,
    mut cmds: mpsc::UnboundedReceiver<UiCmd>,
    out: Out,
    clipboard: Option<Port>,
    gpu_slot: Option<GpuDeviceSlot>,
) -> SessionEnd {
    let (decode, init_notes) = match DecodeWorker::start(opts.gpu_decode, gpu_slot) {
        Ok(started) => started,
        Err(e) => return out.fail(format!("decoder: {e}")),
    };
    let tag = opts.spec.log_tag;
    for note in init_notes {
        crate::logging::line(&format!("{}: {note}", session_name(tag)));
    }
    let link = match spawn(&opts.spec) {
        Ok(link) => link,
        Err(e) => {
            let _ = tokio::task::spawn_blocking(move || decode.stop()).await;
            let error = format!("spawn ssh: {e}");
            return match from_spawn_error(&e) {
                SshFailure::ClientMissing => {
                    let failure = SshFailure::ClientMissing;
                    crate::logging::line(&log_line(&failure, &opts.spec.target, None, &error));
                    out.fail_with(EndReason::Ssh(failure), error)
                }
                _ => out.fail(error),
            };
        }
    };
    let stderr_log = link.stderr_log.clone();
    let mut child = link.child;
    let tree = link.tree;
    let (tx, rx) = mpsc::unbounded_channel();
    let engine = clipboard.and_then(|port| {
        let writer_tx = tx.clone();
        let send: clip_link::SendToServer = Arc::new(move |msg, payload| {
            let _ = writer_tx.send((ClientMsg::from(msg), payload));
        });
        match clip_link::spawn(port, send) {
            Ok(engine) => Some(engine),
            Err(e) => {
                crate::clip_log::emit(crate::clip_log::Event::StartFailed {
                    component: crate::clip_log::StartComponent::Engine,
                    kind: e.kind(),
                });
                None
            }
        }
    });
    let writer = tokio::spawn(write_loop(link.stdin, rx));
    let (in_tx, mut in_rx) = mpsc::channel(INBOUND_QUEUE);
    let reader = tokio::spawn(read_loop(Framed::new(link.stdout), in_tx));
    let mut session = Session {
        core: Core::new(opts.initial)
            .with_colour(opts.colour)
            .with_pipeline(opts.input.pipeline()),
        decode,
        tx: Some(tx),
        engine,
        out,
        published_maps_revision: 0,
        spec: opts.spec.clone(),
        stderr_log: stderr_log.clone(),
        reason: None,
        errors: Vec::new(),
        key_clock: None,
        wheel_clock: None,
        watch: Watch::default(),
        colour_since: Instant::now(),
        decode_window: opts.gpu_decode.then(Vec::new),
    };
    session.publish_stats();
    session.send(
        hello(
            client_caps(opts.panel, opts.colour),
            opts.input.keymap.clone(),
        ),
        Bytes::new(),
    );
    session.run(&mut in_rx, &mut cmds, Some(&mut child)).await;
    session.tx = None;
    let final_decoder_kind = session.decode.kind();
    let decode_worker = session.decode;
    let _ = tokio::task::spawn_blocking(move || decode_worker.stop()).await;
    if let Some(engine) = session.engine.take() {
        let _ = tokio::task::spawn_blocking(move || engine.stop()).await;
    }
    let deadline = tokio::time::Instant::now() + EXIT_WAIT;
    let ssh_exit = match tokio::time::timeout_at(deadline, writer).await {
        Ok(written) => {
            match written {
                Ok(Ok(())) => {}
                Ok(Err(e)) => session.errors.push(format!("write: {e}")),
                Err(e) => session.errors.push(format!("writer: {e}")),
            }
            finish(&mut child, &tree, &mut in_rx, deadline, &mut session.errors).await
        }
        Err(_) => {
            session.errors.push(format!(
                "ssh still not taking input {}s after Bye",
                EXIT_WAIT.as_secs()
            ));
            end_ssh(&mut child, &tree).await;
            None
        }
    };
    reader.abort();
    let stats = session
        .out
        .publish(session.core.stats(), final_decoder_kind);
    session.out.waker.event();
    SessionEnd {
        reason: session.reason,
        ssh_exit,
        errors: session.errors,
        stats,
        slot_dropped: 0,
        stderr_log: Some(stderr_log),
    }
}

/// Drains the server's output to EOF, so a server still writing is never
/// blocked, then waits for ssh; at `deadline` ([`EXIT_WAIT`] after Bye) ends
/// ssh and its helpers with [`end_ssh`].
async fn finish(
    child: &mut Child,
    tree: &ProcessTree,
    inbound: &mut InboundRx,
    deadline: tokio::time::Instant,
    errors: &mut Vec<String>,
) -> Option<i32> {
    let drain = async {
        while inbound.recv().await.is_some() {}
        child.wait().await
    };
    match tokio::time::timeout_at(deadline, drain).await {
        Ok(Ok(status)) => status.code(),
        Ok(Err(e)) => {
            errors.push(format!("wait: {e}"));
            None
        }
        Err(_) => {
            errors.push(format!(
                "ssh still running {}s after Bye and stdin EOF",
                EXIT_WAIT.as_secs()
            ));
            end_ssh(child, tree).await;
            None
        }
    }
}

/// Ends ssh's whole [`ProcessTree`], so no helper keeps its pipes open, then
/// kills and reaps ssh.
async fn end_ssh(child: &mut Child, tree: &ProcessTree) {
    tree.end();
    let _ = child.kill().await;
}

/// Capacity of the outbound pipe buffer: holds a burst of small control/input
/// messages or one clipboard chunk so header, CBOR body, and payload go out in
/// a single pipe write instead of separate `write` / `WriteFile` calls.
const WRITE_BUF_CAPACITY: usize = 64 * 1024;
const WRITE_BATCH_MAX_MSGS: usize = 64;
const WRITE_BATCH_MAX_BYTES: usize = 48 * 1024;

/// Buffers writes to `W` and defers `Framed`'s per-message `flush()` while
/// another message is already queued in the writer channel.
struct BatchWriter<W> {
    inner: BufWriter<W>,
    flush_on_call: Arc<AtomicBool>,
}

impl<W: AsyncWrite + Unpin> BatchWriter<W> {
    fn new(stream: W, flush_on_call: Arc<AtomicBool>) -> Self {
        Self {
            inner: BufWriter::with_capacity(WRITE_BUF_CAPACITY, stream),
            flush_on_call,
        }
    }
}

impl<W: AsyncWrite + Unpin> AsyncWrite for BatchWriter<W> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.flush_on_call.load(Ordering::Relaxed) {
            Pin::new(&mut self.inner).poll_flush(cx)
        } else {
            Poll::Ready(Ok(()))
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

pub(crate) async fn write_loop<W: AsyncWrite + Unpin>(
    stdin: W,
    mut rx: mpsc::UnboundedReceiver<(ClientMsg, Bytes)>,
) -> Result<(), gliff_transport::Error> {
    let flush_on_call = Arc::new(AtomicBool::new(true));
    let mut writer = Framed::new(BatchWriter::new(stdin, Arc::clone(&flush_on_call)));
    while let Some(mut item) = rx.recv().await {
        let mut batched = 0usize;
        let mut bytes = 0usize;
        loop {
            let (msg, payload) = item;
            batched += 1;
            bytes += payload.len() + 64;
            let next = if batched < WRITE_BATCH_MAX_MSGS && bytes < WRITE_BATCH_MAX_BYTES {
                rx.try_recv().ok()
            } else {
                None
            };
            flush_on_call.store(next.is_none(), Ordering::Relaxed);
            writer.write_msg_with_payloads(&msg, &[&payload]).await?;
            match next {
                Some(queued) => item = queued,
                None => break,
            }
        }
    }
    Ok(())
}

/// `read_server` is not cancel-safe, so it runs whole on its own task.
async fn read_loop(
    mut reader: Framed<tokio::process::ChildStdout>,
    tx: mpsc::Sender<(Instant, Result<Inbound, String>)>,
) {
    loop {
        let item = read_server(&mut reader).await;
        let end = item.is_err();
        let item = item.map_err(|e| match e {
            gliff_transport::Error::Closed => "closed".to_owned(),
            e => e.to_string(),
        });
        if tx.send((Instant::now(), item)).await.is_err() || end {
            break;
        }
    }
}

struct Session {
    core: Core,
    decode: DecodeWorker,
    tx: Option<mpsc::UnboundedSender<(ClientMsg, Bytes)>>,
    /// The clipboard engine, when the clipboard is on.
    engine: Option<EngineThread>,
    out: Out,
    published_maps_revision: u64,
    /// What ssh was asked to do, and where its stderr went, to say why a
    /// link that never came up did not.
    spec: SshSpec,
    stderr_log: PathBuf,
    reason: Option<EndReason>,
    errors: Vec<String>,
    /// The newest key's clocks, so the AltGr deadline can be checked in the
    /// hook's clock without reading it.
    key_clock: Option<KeyClock>,
    /// When the newest wheel message arrived, for ending a smooth scroll.
    wheel_clock: Option<WheelClock>,
    /// Input the server has not answered with a picture, for resyncing a
    /// server that went quiet.
    watch: Watch,
    /// Start of the colour counts' current window.
    colour_since: Instant,
    /// With GPU decode on, the decode times of the current report window,
    /// for the `decode` line; `None` with it off, so nothing is logged.
    decode_window: Option<Vec<f32>>,
}

/// The hook time of a key and when it arrived here.
#[derive(Clone, Copy, Debug)]
struct KeyClock {
    time_ms: u32,
    arrived: Instant,
}

impl KeyClock {
    /// When the AltGr filter gives up on the key. It is fixed by the key's
    /// arrival, so waking for something else does not move it.
    fn deadline(self) -> Instant {
        self.arrived + KEY_HOLD
    }

    /// The hook's clock at `now`.
    fn hook_ms(self, now: Instant) -> u32 {
        let elapsed = now.saturating_duration_since(self.arrived);
        self.time_ms.wrapping_add(elapsed.as_millis() as u32)
    }
}

/// When the newest wheel message arrived. One clock serves both axes, so
/// every open smooth scroll ends together.
#[derive(Clone, Copy, Debug)]
struct WheelClock {
    arrived: Instant,
}

impl WheelClock {
    /// When an open smooth scroll ends. It is fixed by the newest wheel
    /// message, so waking for something else does not move it.
    fn deadline(self) -> Instant {
        self.arrived + SCROLL_END_GAP
    }
}

impl Session {
    fn publish_stats(&mut self) {
        let rev = self.core.maps_revision();
        let maps_changed = rev != self.published_maps_revision;
        self.out
            .update(self.core.stats(), self.decode.kind(), maps_changed);
        self.published_maps_revision = rev;
    }

    async fn run(
        &mut self,
        inbound: &mut InboundRx,
        cmds: &mut mpsc::UnboundedReceiver<UiCmd>,
        mut ssh: Option<&mut Child>,
    ) {
        let mut last_frame = Instant::now();
        let mut cmd_buf = Vec::new();
        while !self.core.is_ended() {
            self.tick_if_due();
            self.resync_if_due();
            let key_due = self.key_due();
            let scroll_due = self.scroll_due();
            let resync_due = self.watch.due();
            let decoding = self.decode.in_flight();
            let idle = !decoding && self.decode.has_pending();
            tokio::select! {
                done = self.decode.recv(), if decoding => {
                    self.on_decode_done(done, ssh.as_deref_mut(), &mut last_frame)
                        .await;
                }
                item = inbound.recv(), if !decoding => match item {
                    Some((at, Ok(inbound))) => {
                        match inbound.msg {
                            ServerMsg::VideoFrame { .. } => {
                                last_frame = at;
                                self.watch.answered();
                            }
                            ServerMsg::StreamConfig { .. } => self.watch.answered(),
                            _ => {}
                        }
                        let actions = self.core.on_server(inbound.msg, inbound.main, inbound.aux);
                        self.perform(actions);
                    }
                    Some((_, Err(e))) => self.link_lost(ssh.as_deref_mut(), format!("read: {e}")).await,
                    None => self.link_lost(ssh.as_deref_mut(), "reader ended".to_owned()).await,
                },
                cmd = cmds.recv() => {
                    let cmd = cmd.unwrap_or(UiCmd::Bye);
                    coalesce_motion_into(cmd, cmds, &mut cmd_buf);
                    for cmd in cmd_buf.drain(..) {
                        if matches!(cmd, UiCmd::Bye) {
                            while self.decode.in_flight() && !self.core.is_ended() {
                                let done = self.decode.recv().await;
                                self.on_decode_done(done, ssh.as_deref_mut(), &mut last_frame)
                                    .await;
                            }
                            if self.core.is_ended() {
                                break;
                            }
                        }
                        self.on_cmd(cmd);
                    }
                }
                () = tokio::time::sleep_until(key_due.unwrap_or_else(Instant::now).into()), if key_due.is_some() => {
                    self.tick_if_due();
                }
                () = tokio::time::sleep_until(scroll_due.unwrap_or_else(Instant::now).into()), if scroll_due.is_some() && cmds.is_empty() => {
                    self.end_scroll_if_due();
                }
                () = tokio::time::sleep_until(resync_due.unwrap_or_else(Instant::now).into()), if resync_due.is_some() => {
                    self.resync_if_due();
                }
                () = tokio::time::sleep_until((last_frame + IDLE_DRAIN).into()), if idle => {
                    self.decode.send(DecodeReq::Flush);
                }
            }
            self.publish_stats();
            if self.colour_since.elapsed() >= COLOUR_REPORT {
                let secs = self.colour_since.elapsed().as_secs_f64();
                self.report_colour();
                self.report_decode(secs);
            }
        }
        let secs = self.colour_since.elapsed().as_secs_f64();
        self.report_colour();
        self.report_decode(secs);
    }

    async fn on_decode_done(
        &mut self,
        done: Option<DecodeDone>,
        ssh: Option<&mut Child>,
        last_frame: &mut Instant,
    ) {
        match done {
            Some(DecodeDone::Decoded {
                frame_id,
                result,
                decode_ms,
                before,
                kind,
                notes,
                ..
            }) => {
                self.log_notes(notes);
                if kind != before {
                    self.report_decode_as(before);
                }
                if let Some(window) = &mut self.decode_window {
                    window.push(decode_ms);
                }
                let actions = self.core.decoded(Decoded {
                    frame_id,
                    result,
                    decode_ms,
                    now_ms: now_ms(),
                });
                self.perform(actions);
            }
            Some(DecodeDone::Reset {
                error,
                before,
                kind,
                notes,
                ..
            }) => {
                if let Some(e) = error {
                    self.errors.push(format!("decoder reset: {e}"));
                }
                self.log_notes(notes);
                if kind != before {
                    self.report_decode_as(before);
                }
            }
            Some(DecodeDone::Flushed { result, notes, .. }) => {
                self.log_notes(notes);
                let actions = self.core.drained(result);
                self.perform(actions);
                *last_frame = Instant::now();
            }
            None => {
                let reason = self
                    .decode
                    .take_panic()
                    .unwrap_or_else(|| "decode thread ended".to_owned());
                self.link_lost(ssh, reason).await;
            }
        }
    }

    /// With GPU decode on, logs the decoder in use and its decode times
    /// over the last `secs` seconds, if it decoded anything.
    fn report_decode(&mut self, secs: f64) {
        let kind = self.decode.kind();
        self.report_decode_window(secs, kind);
    }

    /// Logs the window so far as `kind`'s, at a fallback.
    fn report_decode_as(&mut self, kind: DecoderKind) {
        let secs = self.colour_since.elapsed().as_secs_f64();
        self.report_decode_window(secs, kind);
    }

    fn report_decode_window(&mut self, secs: f64, kind: DecoderKind) {
        if let Some(window) = &mut self.decode_window
            && !window.is_empty()
        {
            crate::logging::line(&decode_line(self.spec.log_tag, secs, kind.name(), window));
            window.clear();
        }
    }

    /// Writes the decoder's notes (a fallback) to the log.
    fn log_notes(&self, notes: Vec<String>) {
        for note in notes {
            crate::logging::line(&format!("{}: {note}", session_name(self.spec.log_tag)));
        }
    }

    /// Logs the colour counts since the last report, for a Sharp colour
    /// session that received or showed anything, and starts a new window.
    fn report_colour(&mut self) {
        let secs = self.colour_since.elapsed().as_secs_f64();
        self.colour_since = Instant::now();
        if let Some((chroma, counts)) = self.core.take_colour()
            && !counts.is_empty()
        {
            crate::logging::line(&colour_line(self.spec.log_tag, secs, chroma, &counts));
        }
    }

    fn on_cmd(&mut self, cmd: UiCmd) {
        if let UiCmd::Key(key) = &cmd {
            self.key_clock = Some(KeyClock {
                time_ms: key.time_ms,
                arrived: Instant::now(),
            });
        }
        if let UiCmd::Wheel { .. } = &cmd {
            self.wheel_clock = Some(WheelClock {
                arrived: Instant::now(),
            });
        }
        if is_stimulus(&cmd) && self.core.stats().configs > 0 {
            self.watch.input(Instant::now());
        }
        let actions = self.core.on_ui(cmd);
        self.perform(actions);
    }

    /// Resyncs when the watch says unanswered input has waited long enough,
    /// and logs the counters that tell a dead server from a slow one.
    fn resync_if_due(&mut self) {
        let unanswered = self.watch.unanswered();
        if !self.watch.take(Instant::now()) {
            return;
        }
        let actions = self.core.resync();
        let stats = self.core.stats();
        let what = if actions.is_empty() {
            "no resync on a mirrored screen"
        } else {
            "resync"
        };
        crate::logging::line(&format!(
            "{what}: {unanswered} inputs unanswered; frames {}, presented {}, acks {}, configs {}",
            stats.frames, stats.presented, stats.acks, stats.configs
        ));
        if !actions.is_empty() {
            crate::logging::line(&format!(
                "resync: told the remote Win, Ctrl, Alt and Shift are up, except the {} key(s) \
                 the user holds",
                stats.keys_down
            ));
        }
        self.perform(actions);
    }

    /// When the AltGr filter's deadline falls, while it holds a key.
    fn key_due(&self) -> Option<Instant> {
        self.key_clock
            .filter(|_| self.core.input_holding())
            .map(KeyClock::deadline)
    }

    fn tick_if_due(&mut self) {
        let now = Instant::now();
        if let (Some(due), Some(clock)) = (self.key_due(), self.key_clock)
            && now >= due
        {
            self.on_cmd(UiCmd::Tick(clock.hook_ms(now)));
        }
    }

    /// When an open smooth scroll ends; see [`WheelClock::deadline`].
    fn scroll_due(&self) -> Option<Instant> {
        self.wheel_clock
            .filter(|_| self.core.input_scrolling())
            .map(WheelClock::deadline)
    }

    /// Ends the open smooth scrolls once [`Self::scroll_due`] has passed. The
    /// deadline is cleared even when the Core drops the command (an ended
    /// session), so the loop never spins on a deadline in the past.
    fn end_scroll_if_due(&mut self) {
        if self.scroll_due().is_some_and(|due| Instant::now() >= due) {
            self.wheel_clock = None;
            self.on_cmd(UiCmd::ScrollEnd);
        }
    }

    /// The server's side closed or broke without an Error: end the Core
    /// with Bye (nothing more is sent) and report the link.
    async fn link_lost(&mut self, ssh: Option<&mut Child>, error: String) {
        self.tx = None;
        let _ = self.core.on_ui(UiCmd::Bye);
        let reason = self.explain_link(ssh, error).await;
        self.reason = Some(reason.clone());
        self.out.event(UiEvent::Ended(reason));
    }

    /// Why the link is gone. A link that never reached StreamConfig, whose
    /// ssh has exited and said something, gets ssh's own reason in plain
    /// words ([`classify`](crate::connect::classify)), and the log gets the
    /// whole message. Otherwise the reason is what the loop saw: ssh is
    /// still running (it is not the cause), the session had been working (a
    /// failure now is a lost connection, not a failed one to connect), or
    /// ssh printed nothing to add.
    async fn explain_link(&mut self, ssh: Option<&mut Child>, error: String) -> EndReason {
        if self.core.stats().configs > 0 {
            return EndReason::Link(error);
        }
        let Some(ssh) = ssh else {
            return EndReason::Link(error);
        };
        let exit = match tokio::time::timeout(LINK_EXIT_WAIT, ssh.wait()).await {
            Ok(Ok(status)) => status.code(),
            _ => return EndReason::Link(error),
        };
        match diagnose(&self.stderr_log, exit) {
            SshFailure::Other { last_line } if last_line.is_empty() => EndReason::Link(error),
            failure => {
                crate::logging::line(&log_line(
                    &failure,
                    &self.spec.target,
                    exit,
                    &self.spec.log_name(),
                ));
                EndReason::Ssh(failure)
            }
        }
    }

    fn send(&self, msg: ClientMsg, payload: Bytes) {
        if let Some(tx) = &self.tx {
            if let ClientMsg::Locks { caps, num } = &msg {
                crate::logging::line(&format!(
                    "{}: locks: caps={caps} num={num}",
                    session_name(self.spec.log_tag)
                ));
            }
            let _ = tx.send((msg, payload));
        }
    }

    fn perform(&mut self, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Send(msg, payload) => self.send(msg, payload),
                Action::Clipboard(msg, payload) => {
                    if let Some(engine) = &self.engine {
                        engine.peer(msg, payload);
                    }
                }
                Action::Decode {
                    frame_id,
                    main,
                    aux,
                } => {
                    self.decode.send(DecodeReq::Decode {
                        frame_id,
                        main,
                        aux,
                    });
                }
                Action::ResetDecoder(chroma) => {
                    self.decode.send(DecodeReq::Reset(chroma));
                }
                Action::Present(picture) => {
                    let _ = self.out.slot.put(picture);
                    self.out.waker.frame();
                }
                Action::Ui(event) => {
                    if matches!(&event, UiEvent::StreamConfig(_)) {
                        self.publish_stats();
                    }
                    if let UiEvent::Ended(reason) = &event {
                        self.reason.get_or_insert_with(|| reason.clone());
                    }
                    self.out.event(event);
                }
            }
        }
    }
}

/// Whether the user did something a working server answers with a picture:
/// a press (not a release or a motion) or a scroll.
fn is_stimulus(cmd: &UiCmd) -> bool {
    match cmd {
        UiCmd::Key(key) => key.press == Press::Down,
        UiCmd::Keys(keys) => keys.iter().any(|k| k.press == Press::Down),
        UiCmd::Pointer(PointerEvent::Button { press, .. }) => *press == Press::Down,
        UiCmd::Wheel { .. } => true,
        _ => false,
    }
}

/// `first` and what is already queued behind it, with each run of pointer
/// motions reduced to its last (the server only needs where the pointer is).
/// Everything else keeps its order.
fn coalesce_motion_into(
    first: UiCmd,
    rx: &mut mpsc::UnboundedReceiver<UiCmd>,
    out: &mut Vec<UiCmd>,
) {
    out.clear();
    let is_motion = |cmd: &UiCmd| matches!(cmd, UiCmd::Pointer(PointerEvent::Motion { .. }));
    let mut current = first;
    for _ in 0..COALESCE_LIMIT {
        let Ok(next) = rx.try_recv() else {
            break;
        };
        if !(is_motion(&current) && is_motion(&next)) {
            out.push(current);
        }
        current = next;
    }
    out.push(current);
}

#[cfg(test)]
fn coalesce_motion(first: UiCmd, rx: &mut mpsc::UnboundedReceiver<UiCmd>) -> Vec<UiCmd> {
    let mut out = Vec::new();
    coalesce_motion_into(first, rx, &mut out);
    out
}

/// One colour report: what arrived, what the decoders made of it, and
/// what was shown, over the last `secs` seconds.
fn colour_line(
    tag: Option<u32>,
    secs: f64,
    chroma: Option<ChromaMode>,
    c: &ColourCounts,
) -> String {
    let session = tag.map_or_else(|| "session".to_owned(), |n| format!("session {n}"));
    let stream = chroma.map_or_else(|| "none yet".to_owned(), |c| format!("{c:?}"));
    format!(
        "{session}: sharp colour, last {secs:.1} s: stream {stream}; frames {}, with aux {}, \
         without aux {}, stray aux {}; shown 4:4:4 {}, shown 4:2:0 {}; decode errors: \
         out of step {}, size mismatch {}, other {}",
        c.frames,
        c.with_aux,
        c.without_aux,
        c.stray_aux,
        c.full,
        c.half,
        c.out_of_step,
        c.size_mismatch,
        c.other_errors,
    )
}

/// "session N", or "session" for an untagged one.
pub(crate) fn session_name(tag: Option<u32>) -> String {
    tag.map_or_else(|| "session".to_owned(), |n| format!("session {n}"))
}

/// One decode report: the decoder in use and the time per decode call (one
/// call per received unit; median and 95th percentile) over the last
/// `secs` seconds.
fn decode_line(tag: Option<u32>, secs: f64, decoder: &str, times: &mut [f32]) -> String {
    times.sort_by(f32::total_cmp);
    let at = |q: f64| times[((times.len() - 1) as f64 * q).round() as usize];
    format!(
        "{}: decode, last {secs:.1} s: decoder {decoder}, units {}, ms p50 {:.2} p95 {:.2}",
        session_name(tag),
        times.len(),
        at(0.5),
        at(0.95),
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests;
