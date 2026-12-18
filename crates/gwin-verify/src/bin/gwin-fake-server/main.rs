//! A stand-in for `gliff-server --stdio`, used only to prove `gwin-verify
//! ssh` and `gwin-verify stream` on a host without the real server. Not a
//! server: it models the behaviour of upstream gliff-server at the revision
//! pinned in the workspace `Cargo.toml` that those checks rest on (see
//! `model.rs`).
//!
//! Order: read Hello, write HelloAck
//! for the output `gliff-<pid>`, one Ping, then StreamConfig at the clamped
//! first mode, then stream. That Ping is the only one. A client Ping is
//! answered with Pong. Nothing sends a Ping on a timer. A Bye before the
//! first Pong, or the pipe closing without a Bye, exits non-zero, so
//! `exit_after_bye` proves the client answered the Ping and said Bye.
//!
//! Shutdown: after Bye it exits only once the client closes stdin.
//!
//! Video is real H.264 from `gliff_sw::Encoder`, upstream's CPU encoder,
//! of the shared test pattern (`pattern.rs`) with its moving square.
//!
//! `GWIN_FAKE_SERVER` picks a fault: `wedge` (stop after HelloAck),
//! `wrong-mode` (report the other desktop mode), `bad-exit` (exit 3 after a
//! correct Bye), `linger` (never exit after Bye), `stall` (send nothing
//! for 7 s, 2 s after the Resize), `drop` (leave every 15th P frame off the
//! wire), `ignore-resize`, `level60` (rewrite the SPS level to 6.0),
//! `no-pattern` (a plain desktop) and `misplaced` (hyprctl shows the
//! pattern window on another monitor), `hold30` (the ladder never steps
//! up from level 1, so the cap stays 30, as seen against a real server) and
//! `cap15` (the ladder steps down to level 2, 15 fps, with its
//! StreamConfig), `error` (after the first StreamConfig, send server error
//! 300 "fake error on purpose", or the text of the file named by
//! `GWIN_FAKE_ERROR_FILE`, then exit 0 once stdin closes),
//! `ended-by-host` (after the first StreamConfig, send server error 257,
//! `ERROR_ENDED_BY_HOST`, with "The host ended the session", then exit 0
//! once stdin closes),
//! `incompatible` (answer Hello with error 2 "fake incompatible on purpose"
//! instead of HelloAck, then exit 0 once stdin closes) and `crash` (after
//! the first StreamConfig, write "fake-server: crashed on purpose" to
//! stderr and exit 1, with no Bye). `reload` models a
//! compositor reload: 1 s after the first Resize the output is lost, as when
//! a runtime mode is discarded. The server keeps its own record, so it sends
//! no frame, no StreamConfig and no further Ping, and returns early on a Resize
//! equal to that record; a Resize that differs sets the
//! mode again and ends the fault. `cursor` is not a
//! fault: it sends one 4x4 `CursorShape` after the first StreamConfig, for
//! the client's session driver test.
//!
//! `--version` prints `gliff-server 0.4.1` (the number is
//! `GWIN_FAKE_SERVER_VERSION` when set). It needs no protocol and no fault.
//!
//! `GWIN_FAKE_SERVER_FEATURES`, when set, overrides the comma-separated list of
//! protocol features advertised in `HelloAck` (an empty value advertises none).
//! When unset, `gliff_proto::msg::features()` is advertised.
//!
//! `GWIN_FAKE_TINT=r,g,b` is not a fault either: it draws one flat colour in
//! place of the grid, so a test with several fake servers can tell their
//! pictures apart.
//!
//! `GWIN_FAKE_HYPR_DIR`, when set, is where it writes `monitors.json` and
//! `clients.json` for `scripts/fake-bin/hyprctl`.
//!
//! `GWIN_FAKE_INPUT_LOG`, when set, is a file it appends what it received
//! to, one JSON line per key, button, wheel step, Resize and clipboard offer,
//! and a last line with the keys still held at Bye (see `input_log.rs`).

mod input_log;

use gwin_verify::model;

#[allow(
    dead_code,
    reason = "shared with gwin-verify; the compare half is unused here"
)]
#[path = "../../pattern.rs"]
mod pattern;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use gliff_proto::msg::ChromaMode;
use gliff_proto::msg::ClientMsg;
use gliff_proto::msg::Codec;
use gliff_proto::msg::ERROR_ENDED_BY_HOST;
use gliff_proto::msg::OutputInfo;
use gliff_proto::msg::PROTOCOL_VERSION;
use gliff_proto::msg::Rect;
use gliff_proto::msg::ServerMsg;
use gliff_proto::msg::SessionInfo;
use gliff_proto::msg::VideoPipeline;
use gliff_proto::msg::features;
use gliff_sw::Encoder;
use gliff_sw::EncoderSettings;
use gliff_transport::Framed;
use gliff_windows::h264::set_level_idc;
use tokio::io::AsyncRead;
use tokio::io::Stdout;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::input_log::InputLog;
use crate::pattern::Content;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    Wedge,
    WrongMode,
    BadExit,
    Linger,
    Stall,
    Drop,
    IgnoreResize,
    Level60,
    NoPattern,
    Misplaced,
    Hold30,
    Cap15,
    Cursor,
    Reload,
    /// Server error 300 after the first StreamConfig. Exit 0 after stdin closes.
    Error,
    /// `ERROR_ENDED_BY_HOST` after the first StreamConfig. Exit 0 after stdin closes.
    EndedByHost,
    /// Error code 2 instead of HelloAck. Exit 0 after stdin closes.
    Incompatible,
    /// Exit 1 after the first StreamConfig, with one stderr line and no Bye.
    Crash,
}

impl Fault {
    fn from_env() -> anyhow::Result<Self> {
        let value = std::env::var("GWIN_FAKE_SERVER").unwrap_or_default();
        Ok(match value.as_str() {
            "" => Self::None,
            "wedge" => Self::Wedge,
            "wrong-mode" => Self::WrongMode,
            "bad-exit" => Self::BadExit,
            "linger" => Self::Linger,
            "stall" => Self::Stall,
            "drop" => Self::Drop,
            "ignore-resize" => Self::IgnoreResize,
            "level60" => Self::Level60,
            "no-pattern" => Self::NoPattern,
            "misplaced" => Self::Misplaced,
            "hold30" => Self::Hold30,
            "cap15" => Self::Cap15,
            "cursor" => Self::Cursor,
            "reload" => Self::Reload,
            "error" => Self::Error,
            "ended-by-host" => Self::EndedByHost,
            "incompatible" => Self::Incompatible,
            "crash" => Self::Crash,
            other => anyhow::bail!("unknown GWIN_FAKE_SERVER={other}"),
        })
    }
}

/// The server error a fault sends after the first StreamConfig, if it ends
/// the session that way.
fn fault_notice(fault: Fault) -> Option<ServerMsg> {
    match fault {
        Fault::Error => Some(ServerMsg::error(300, error_text())),
        Fault::EndedByHost => Some(ServerMsg::error(
            ERROR_ENDED_BY_HOST,
            "The host ended the session",
        )),
        _ => None,
    }
}

/// `GWIN_FAKE_ERROR_FILE` when set, otherwise the stock error text.
fn error_text() -> String {
    std::env::var_os("GWIN_FAKE_ERROR_FILE")
        .and_then(|path| std::fs::read(path).ok())
        .map_or_else(
            || "fake error on purpose".to_owned(),
            |bytes| String::from_utf8_lossy(&bytes).into_owned(),
        )
}

/// The stall fault: when it starts after the Resize, and how long.
const STALL_AFTER: Duration = Duration::from_secs(2);
const STALL_FOR: Duration = Duration::from_secs(7);
/// The reload fault: how long after the Resize the output is lost.
const RELOAD_AFTER: Duration = Duration::from_secs(1);
/// The drop fault leaves every this-many-th P frame off the wire.
const DROP_EVERY: u64 = 15;
/// The `cap15` fault's ladder level 2 cap.
const CAP15_FPS: u32 = 15;
/// How many frame intervals the schedule may fall behind before it restarts
/// from now. It bounds the burst after a late wake-up, so a capped stream
/// stays within a frame or two of its cap over any window.
const MAX_LAG_FRAMES: u32 = 2;
/// The fake's home monitor, for hyprctl.
const HOME: (u32, u32) = (2560, 1600);

/// `GWIN_FAKE_SERVER_FEATURES=a,b`: override the feature list in `HelloAck`
/// (an empty string advertises none). Defaults to upstream's `features()`.
#[allow(
    clippy::disallowed_methods,
    reason = "fake server advertises upstream server features, not client features"
)]
fn features_from_env() -> Vec<String> {
    match std::env::var("GWIN_FAKE_SERVER_FEATURES") {
        Ok(value) => value
            .split(',')
            .map(str::trim)
            .filter(|feature| !feature.is_empty())
            .map(str::to_owned)
            .collect(),
        Err(_) => features(),
    }
}

/// `GWIN_FAKE_TINT=r,g,b`: draw one flat colour instead of the grid, so
/// several fake servers in one test show different pictures.
fn tint_from_env() -> Option<[u8; 3]> {
    let text = std::env::var("GWIN_FAKE_TINT").ok()?;
    let parts: Vec<u8> = text
        .split(',')
        .filter_map(|p| p.trim().parse().ok())
        .collect();
    <[u8; 3]>::try_from(parts).ok()
}

fn main() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let local = tokio::task::LocalSet::new();
    local.block_on(&runtime, serve())
}

async fn serve() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--version") {
        let number = std::env::var("GWIN_FAKE_SERVER_VERSION").unwrap_or_else(|_| "0.4.1".into());
        println!("gliff-server {number}");
        return Ok(());
    }
    let fault = Fault::from_env()?;
    anyhow::ensure!(
        args.first().map(String::as_str) == Some("--stdio"),
        "usage: gwin-fake-server --stdio [--headless | --output NAME]"
    );
    let headless = args.iter().any(|a| a == "--headless");
    let name = args
        .iter()
        .position(|a| a == "--output")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .map(|name| {
            if name == "auto" {
                "HDMI-A-1".to_owned()
            } else {
                name
            }
        })
        .unwrap_or_else(|| format!("gliff-{}", std::process::id()));
    let mut input_log = InputLog::from_env()?;
    let mut reader = Framed::new(tokio::io::stdin());
    let writer = Framed::new(tokio::io::stdout());
    let hello = reader.read_msg::<ClientMsg>().await?;
    input_log.record(&hello)?;
    let caps_max = match hello {
        ClientMsg::Hello { version, caps, .. } if version == PROTOCOL_VERSION => {
            (caps.max_width, caps.max_height)
        }
        other => anyhow::bail!("expected Hello v{PROTOCOL_VERSION}, got {other:?}"),
    };
    let mode = model::initial_mode(caps_max);
    let mut server = Server::new(writer, fault, name, mode, caps_max)?;
    if fault == Fault::Incompatible {
        server
            .writer
            .write_msg(&ServerMsg::Error {
                code: 2,
                message: "fake incompatible on purpose".to_owned(),
                version: Some(PROTOCOL_VERSION),
            })
            .await?;
        wait_for_stdin_close(reader).await;
        return Ok(());
    }
    server
        .writer
        .write_msg(&ServerMsg::HelloAck {
            version: PROTOCOL_VERSION,
            session: SessionInfo {
                headless: headless != (fault == Fault::WrongMode),
                output: server.output.name.clone(),
            },
            outputs: vec![OutputInfo {
                name: server.output.name.clone(),
                width: mode.0,
                height: mode.1,
                scale_milli: 1000,
            }],
            features: features_from_env(),
        })
        .await?;
    if fault == Fault::Wedge {
        std::future::pending::<()>().await;
    }
    server.write_hypr()?;
    let first_ping = now_ms();
    server
        .writer
        .write_msg(&ServerMsg::Ping { t: first_ping })
        .await?;
    server.send_config().await?;
    if let Some(notice) = fault_notice(fault) {
        server.writer.write_msg(&notice).await?;
        wait_for_stdin_close(reader).await;
        return Ok(());
    }
    if fault == Fault::Crash {
        eprintln!("fake-server: crashed on purpose");
        let _ = std::io::Write::flush(&mut std::io::stderr());
        std::process::exit(1);
    }
    if fault == Fault::Cursor {
        server.send_cursor().await?;
    }
    let mut inbound = spawn_reader(reader);
    let mut ponged = false;
    let mut next_frame = Instant::now();
    loop {
        tokio::select! {
            msg = inbound.recv() => match msg {
                Some(ClientMsg::Pong { t }) if t == first_ping => ponged = true,
                Some(ClientMsg::Bye) if ponged => {
                    input_log.bye()?;
                    break;
                }
                Some(ClientMsg::Bye) => anyhow::bail!("Bye before Pong"),
                Some(msg) => {
                    input_log.record(&msg)?;
                    server.on_client(msg).await?
                }
                None => anyhow::bail!("closed without Bye"),
            },
            _ = tokio::time::sleep_until(next_frame) => {
                next_frame = server.tick(next_frame).await?;
            }
        }
    }
    server.remove_hypr()?;
    match fault {
        Fault::BadExit => std::process::exit(3),
        Fault::Linger => std::future::pending::<()>().await,
        _ => {}
    }
    Ok(())
}

struct Output {
    name: String,
    width: u32,
    height: u32,
    scale: f32,
}

struct Server {
    writer: Framed<Stdout>,
    fault: Fault,
    caps_max: (u32, u32),
    output: Output,
    /// The coded size (`base_stream`; the fake has no scale levels).
    stream: (u32, u32),
    encoder: Encoder,
    want_keyframe: bool,
    fps_cap: u32,
    /// When the ladder last changed level or the cap last blocked a frame.
    hold_from: Instant,
    frame_id: u64,
    sent_p_frames: u64,
    inflight: VecDeque<(u64, usize)>,
    largest_frame: usize,
    last_frame: usize,
    content: Content,
    background: Vec<u8>,
    scratch: Vec<u8>,
    tick: u64,
    resized_at: Option<Instant>,
    /// The `reload` fault has struck and no differing Resize has come since.
    lost: bool,
    /// The `reload` fault strikes once.
    reloaded: bool,
    hypr_dir: Option<PathBuf>,
}

impl Server {
    fn new(
        writer: Framed<Stdout>,
        fault: Fault,
        name: String,
        mode: (u32, u32),
        caps_max: (u32, u32),
    ) -> anyhow::Result<Self> {
        let stream = model::fit_extent(mode.0, mode.1, model::CPU_ENCODER_MAX);
        let content = match (fault, tint_from_env()) {
            (Fault::NoPattern, _) => Content::Desktop,
            (_, Some(rgb)) => Content::Flat(rgb),
            _ => Content::Pattern,
        };
        let mut server = Self {
            writer,
            fault,
            caps_max,
            output: Output {
                name,
                width: mode.0,
                height: mode.1,
                scale: 1.0,
            },
            stream,
            encoder: encoder(stream, model::START_FPS)?,
            want_keyframe: true,
            fps_cap: model::START_FPS,
            hold_from: Instant::now(),
            frame_id: 0,
            sent_p_frames: 0,
            inflight: VecDeque::new(),
            largest_frame: 0,
            last_frame: 0,
            content,
            background: Vec::new(),
            scratch: Vec::new(),
            tick: 0,
            resized_at: None,
            lost: false,
            reloaded: false,
            hypr_dir: std::env::var_os("GWIN_FAKE_HYPR_DIR").map(PathBuf::from),
        };
        pattern::background(stream.0, stream.1, content, &mut server.background);
        Ok(server)
    }

    /// A 4x4 BGRA arrow-ish shape: one opaque black pixel in a clear
    /// square, hot spot (1, 2).
    async fn send_cursor(&mut self) -> anyhow::Result<()> {
        let mut argb = vec![0u8; 4 * 4 * 4];
        argb[..4].copy_from_slice(&[0, 0, 0, 255]);
        let msg = ServerMsg::CursorShape {
            id: 7,
            width: 4,
            height: 4,
            hot_x: 1,
            hot_y: 2,
            argb_len: argb.len() as u32,
        };
        Ok(self.writer.write_msg_with_payloads(&msg, &[&argb]).await?)
    }

    /// View = base_stream, empty extradata
    /// (parameter sets in-band), scale_milli from the output.
    async fn send_config(&mut self) -> anyhow::Result<()> {
        let msg = ServerMsg::StreamConfig {
            codec: Codec::H264,
            chroma: ChromaMode::Single420,
            pipeline: Some(VideoPipeline::Cpu),
            width: self.stream.0,
            height: self.stream.1,
            scale_milli: model::scale_milli(self.output.scale, self.stream.0, self.output.width),
            extradata: Vec::new(),
            aux_extradata: None,
            view_width: self.stream.0,
            view_height: self.stream.1,
            fps_cap: self.fps_cap,
        };
        Ok(self.writer.write_msg(&msg).await?)
    }

    async fn on_client(&mut self, msg: ClientMsg) -> anyhow::Result<()> {
        match msg {
            ClientMsg::FrameAck { frame_id, .. } => {
                while self.inflight.front().is_some_and(|(id, _)| *id <= frame_id) {
                    self.inflight.pop_front();
                }
            }
            ClientMsg::RequestKeyframe => self.want_keyframe = true,
            ClientMsg::Resize {
                width,
                height,
                scale,
            } if self.fault != Fault::IgnoreResize => self.resize(width, height, scale).await?,
            ClientMsg::Ping { t } => {
                self.writer
                    .write_msg(&ServerMsg::Pong {
                        t,
                        server_now_ms: now_ms(),
                    })
                    .await?
            }
            _ => {}
        }
        Ok(())
    }

    /// Upstream's `Resize` handling for a headless output.
    async fn resize(&mut self, width: u32, height: u32, scale: f32) -> anyhow::Result<()> {
        let Some(((width, height), scale)) =
            model::resize_mode((width, height), scale, self.caps_max)
        else {
            return Ok(());
        };
        let same_size = (width, height) == (self.output.width, self.output.height);
        if same_size && (scale - self.output.scale).abs() < 0.01 {
            return Ok(());
        }
        if !same_size {
            let base = model::fit_extent(width, height, model::CPU_ENCODER_MAX);
            self.encoder = encoder(base, self.fps_cap)?;
            self.want_keyframe = true;
            self.stream = base;
            self.output.width = width;
            self.output.height = height;
            pattern::background(base.0, base.1, self.content, &mut self.background);
        }
        self.output.scale = scale;
        self.resized_at = Some(Instant::now());
        self.lost = false;
        self.write_hypr()?;
        self.send_config().await
    }

    /// True while the `reload` fault has the output lost; strikes once.
    fn lost(&mut self) -> bool {
        if self.fault == Fault::Reload
            && !self.reloaded
            && self
                .resized_at
                .is_some_and(|at| at.elapsed() >= RELOAD_AFTER)
        {
            self.reloaded = true;
            self.lost = true;
        }
        self.lost
    }

    fn stalled(&self) -> bool {
        match (self.fault, self.resized_at) {
            (Fault::Stall, Some(at)) => {
                let since = at.elapsed();
                since >= STALL_AFTER && since < STALL_AFTER + STALL_FOR
            }
            _ => false,
        }
    }

    /// One pacing tick: sends the frame due at `due` if the byte cap has room,
    /// steps the ladder, and returns when the next frame is due.
    async fn tick(&mut self, due: Instant) -> anyhow::Result<Instant> {
        let now = Instant::now();
        let interval = Duration::from_secs_f64(1.0 / f64::from(self.fps_cap.max(1)));
        if self.stalled() || self.lost() {
            return Ok(now + Duration::from_millis(20));
        }
        let inflight: u64 = self.inflight.iter().map(|(_, n)| *n as u64).sum();
        let cap = model::cap_bytes(self.largest_frame);
        if !model::has_room(inflight, self.last_frame as u64, cap) {
            self.hold_from = now;
            return Ok(now + Duration::from_millis(2));
        }
        self.send_frame().await?;
        if self.fps_cap == model::START_FPS
            && self.fault != Fault::Hold30
            && now.duration_since(self.hold_from) >= Duration::from_millis(model::HOLD_UP_MS)
        {
            self.fps_cap = if self.fault == Fault::Cap15 {
                CAP15_FPS
            } else {
                model::MAX_FPS
            };
            self.encoder.set_rate(bitrate(self.stream), self.fps_cap);
            self.hold_from = now;
            self.send_config().await?;
        }
        let next = due + interval;
        Ok(
            if now.saturating_duration_since(next) > interval * MAX_LAG_FRAMES {
                now
            } else {
                next
            },
        )
    }

    async fn send_frame(&mut self) -> anyhow::Result<()> {
        self.scratch.clone_from(&self.background);
        pattern::square(self.stream.0, self.stream.1, self.tick, &mut self.scratch);
        self.tick += 1;
        let force = std::mem::take(&mut self.want_keyframe);
        let mut encoded = self.encoder.encode_bgra(&self.scratch, force)?;
        if encoded.main.is_empty() {
            return Ok(());
        }
        if encoded.keyframe && self.fault == Fault::Level60 {
            set_level_idc(&mut encoded.main, 60);
        }
        let frame_id = self.frame_id;
        self.frame_id += 1;
        if !encoded.keyframe {
            self.sent_p_frames += 1;
            if self.fault == Fault::Drop && self.sent_p_frames.is_multiple_of(DROP_EVERY) {
                return Ok(());
            }
        }
        let main = encoded.main;
        let msg = ServerMsg::VideoFrame {
            frame_id,
            pts_us: now_ms() * 1000,
            keyframe: encoded.keyframe,
            damage: vec![Rect {
                x: 0,
                y: 0,
                width: self.stream.0 as i32,
                height: self.stream.1 as i32,
            }],
            data_len: main.len() as u32,
            aux_len: 0,
        };
        self.writer.write_msg_with_payloads(&msg, &[&main]).await?;
        self.inflight.push_back((frame_id, main.len()));
        self.largest_frame = self.largest_frame.max(main.len());
        self.last_frame = main.len();
        Ok(())
    }

    /// The output is gone: hyprctl falls back to the home monitor alone.
    fn remove_hypr(&self) -> anyhow::Result<()> {
        let Some(dir) = &self.hypr_dir else {
            return Ok(());
        };
        for name in ["monitors.json", "clients.json"] {
            match std::fs::remove_file(dir.join(name)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    /// hyprctl-shaped state: the home monitor, the session output to its
    /// right, and the pattern window (on the output, or on the home
    /// monitor for `misplaced`).
    fn write_hypr(&self) -> anyhow::Result<()> {
        let Some(dir) = &self.hypr_dir else {
            return Ok(());
        };
        std::fs::create_dir_all(dir)?;
        let output_x = HOME.0;
        let (lw, lh) = (
            (self.output.width as f32 / self.output.scale).round() as u32,
            (self.output.height as f32 / self.output.scale).round() as u32,
        );
        let monitors = serde_json::json!([
            {"id": 0, "name": "eDP-1", "width": HOME.0, "height": HOME.1, "x": 0, "y": 0, "scale": 1.0},
            {"id": 1, "name": self.output.name, "width": self.output.width, "height": self.output.height,
             "x": output_x, "y": 0, "scale": self.output.scale},
        ]);
        let window = match self.fault {
            Fault::Misplaced => serde_json::json!({"title": "gwin-pattern", "monitor": 0,
                "at": [0, 0], "size": [HOME.0, HOME.1], "fullscreen": 2}),
            _ => serde_json::json!({"title": "gwin-pattern", "monitor": 1,
                "at": [output_x, 0], "size": [lw, lh], "fullscreen": 2}),
        };
        let clients = serde_json::json!([
            {"title": "Alacritty", "monitor": 0, "at": [0, 0], "size": [1280, 1600], "fullscreen": 0},
            window,
        ]);
        std::fs::write(dir.join("monitors.json"), monitors.to_string())?;
        std::fs::write(dir.join("clients.json"), clients.to_string())?;
        Ok(())
    }
}

fn bitrate(stream: (u32, u32)) -> u32 {
    (stream.0 * stream.1 * 8).clamp(2_000_000, 40_000_000)
}

fn encoder(stream: (u32, u32), fps: u32) -> anyhow::Result<Encoder> {
    Ok(Encoder::new(
        EncoderSettings {
            width: stream.0,
            height: stream.1,
            bitrate: bitrate(stream),
            framerate: fps,
        },
        false,
    )?)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Read until stdin closes. A Bye and a close without one both end here,
/// and the caller exits 0.
async fn wait_for_stdin_close(mut reader: Framed<tokio::io::Stdin>) {
    while reader.read_msg::<ClientMsg>().await.is_ok() {}
}

/// Upstream's `spawn_reader`: read until EOF or an error on a local task
/// and hand each message over a channel. Nothing stops it on Bye.
fn spawn_reader<R>(mut reader: Framed<R>) -> mpsc::UnboundedReceiver<ClientMsg>
where
    R: AsyncRead + Unpin + 'static,
{
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::task::spawn_local(async move {
        while let Ok(msg) = reader.read_msg::<ClientMsg>().await {
            if tx.send(msg).is_err() {
                break;
            }
        }
    });
    rx
}
