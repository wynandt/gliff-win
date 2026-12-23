# Design principles

Windows UX and architectural principles for `gliff-win`, grounded in the current crate layout (`crates/gliff-windows` and `crates/gwin-verify`).

## Architectural split: pure core, thin Win32 shell

- **Keep logic platform-independent.** State machines, parsers, layout math, draw lists, and policies live in pure Rust modules tested on Linux (`cargo test --workspace --locked`), including `tabs`, `session::Core`, `reconnect`, `resize_gate`, `key_ledger`, `altgr`, `caption`, `config`, `history`, `clip_core`, `clip_files`, `failure_panel`, `strip`, and `end_log`.
- **Keep Win32 at the edges.** Thin `#[cfg(windows)]` modules (`app`, `window`, `window_input`, `present`, `gpu_decode`, `hook`, `grab`, `clip_win`, `caption_win`, `strip_win`, `panel_win`, `lockreg`, `single_instance::win`) gather OS facts, call pure decision functions, and execute returned effects (`tabs::Effect`, `session::Action`, `strip::draw::Op`, `caption::CaptionAppearance`) in order.
- **Enforce structural boundaries with linters and clippy.**
  - `scripts/lint-registry` restricts Windows registry access to `lockreg.rs` (and future `autostart_reg.rs`).
  - `scripts/lint-clip-log` restricts clipboard logging to `clip_log.rs` with text-free types.
  - `scripts/lint-ssh` blocks weakened SSH options and key tools in production sources.
  - Workspace lints deny `unwrap_used`, `wildcard_imports`, `enum_glob_use`, `undocumented_unsafe_blocks`, and `unsafe_op_in_unsafe_fn`.

## Native Windows chrome and UX conventions

- **Standard Win32 window, per-monitor DPI v2:** Request per-monitor DPI awareness v2 before creating the window; size, render, and convert pointer coordinates in physical pixels with `dpi / 96` protocol scale.
- **Native title bar follows Windows appearance (`caption`, `caption_win`):** Query high-contrast mode (`SPI_GETHIGHCONTRAST`) and WinRT `UISettings` foreground brightness (`5 * G + 2 * R + B > 8 * 128`) without touching the registry. Apply `DWMWA_USE_IMMERSIVE_DARK_MODE` only when contrast is off and app mode is dark; turn it off under a contrast theme so Windows paints contrast colours; leave the system default untouched if queries fail. Re-apply on `WM_THEMECHANGED`, `WM_SYSCOLORCHANGE`, and `WM_SETTINGCHANGE` (`ImmersiveColorSet` or `SPI_SETHIGHCONTRAST`). The tab strip and failure panel currently use a fixed dark palette (`palette`).
- **Machine-first window and taskbar title (`tabs::window_title`, `ShownTitle`):** Always put the shown machine name first (`user@host — gliff`, or `user@host — gliff - reconnecting...` / `session ended (...)` / `re-syncing the display`), and `gliff` when no tab is shown. Because the Windows taskbar and Alt+Tab truncate from the right, the machine remains readable. `ShownTitle` skips redundant `SetWindowTextW` calls.
- **Clear tab states and calm fullscreen:** Each tab shows the full target and a 5-state dot (`Stopped`, `Connecting`, `Live`, `Reconnecting`, `Failed`). Borderless fullscreen (`F11`, strip button, or window menu) hides the strip and reveals it when the pointer hits the top edge. Fullscreen exits automatically when the shown tab gives up or is ended by the host, but stays fullscreen across a brief reconnect or a hidden tab stopping.
- **Non-intrusive overlays and explicit setting precedence:** The stream-stats overlay renders over video without taking keyboard or pointer focus. CLI flags override per-machine `[overrides."target"]`, which overrides `[settings]` in `config.toml`, which overrides defaults. When a CLI flag locks a per-machine choice, the tab menu disables that row and states why. Live *Scale* changes send an in-place `Resize` instead of reconnecting.

## Low-latency decode and present pipeline

- **Isolate blocking work by thread:**
  - UI thread owns the Win32 message loop and Direct3D 11 presenter.
  - Each live session runs its own thread (`session::driver`) hosting a tokio runtime, SSH stdio framing, `session::Core`, and video decode.
  - The low-level keyboard hook (`hook`) runs on its own thread.
  - The Windows clipboard message-only window (`clip_win`) and transfer engine (`clip_engine`) run on dedicated threads so network pastes never stall frames or input.
- **Zero-copy GPU decode by default (`gpu_decode`, `present`, `present.hlsl`):** Share the presenter's Direct3D 11 video device (`D3D11_CREATE_DEVICE_VIDEO_SUPPORT`, multithread-protected) with Media Foundation's `CLSID_MSH264DecoderMFT` in low-latency mode (`CODECAPI_AVLowLatencyMode`). Keep decoded NV12 surfaces in VRAM and convert 4:2:0 (`ps_nv12`) or Dual420 4:4:4 (`ps_dual_nv12`) to BT.709 RGB directly in HLSL before blitting to the viewport. Reject non-D3D11 software Media Foundation samples and fall back automatically to standalone copy-back GPU or session-sticky OpenH264 CPU decode (`decode::CpuDecoder`) backed by `YuvPool`.
- **1-deep latest-wins frame hand-off (`frame_slot`, `present`):** Decoded pictures pass from session to UI through a single-slot `FrameSlot` where a newer picture replaces an untaken one (counted as a drop rather than queuing latency). Present on a 2-buffer DXGI flip-model (`DXGI_SWAP_EFFECT_FLIP_DISCARD`) waitable swap chain with frame latency 1 and `Present(1, 0)` vsync. On `DXGI_ERROR_DEVICE_REMOVED` or `DXGI_ERROR_DEVICE_RESET`, rebuild the presenter on the same `HWND` and rebind `GpuDeviceSlot`.
- **Gated resizes and in-place compositor recovery (`resize_gate`, `session::resync`):** Debounce interactive resizes (200 ms hold, immediate on drag end or `WM_DPICHANGED`), clamp to even dimensions `>= 64`, and deduplicate against the latest *requested* geometry. When a headless session stalls after a remote Hyprland config reload (3+ unanswered inputs and 3 s of video silence), send a width-nudged `Resize` (`-32` px then actual size, rate-limited to once per 30 s) to recover the existing output in place rather than reconnecting and moving remote windows.

## Input, keyboard hook, and clipboard fidelity

- **Held-key safety across both machines (`hook`, `key_ledger`, `win_owed`, `formal/held-keys`):** Keep `WH_KEYBOARD_LL` work minimal on its dedicated thread to stay well under Windows' 1000 ms `LowLevelHooksTimeout`. `KeyLedger` outlives hook reinstalls, tracks Windows-side and remote-side down states separately, drops stale callbacks for events the window already received, and releases orphaned modifiers on grab end, tab switch, hook reinstall, resync, secure-desktop transition (250 ms poll), foreground loss (`foreground_watch`, 1 s poll in focus mode), and exit. On a tab switch, `tabs` moves the input route *before* releasing held keys on the old session (`route`). The core release invariants are model-checked in TLA+ (`formal/held-keys/run`).
- **Handle Windows input quirks explicitly:** Distinguish Pause and NumLock on scan `0x45`, drop `> 0xFF` simulated fake Shifts (`0x22A`/`0x236`) and `E0 2A` while forwarding real Right Shift (`E0 36`), hold AltGr's synthetic Left Ctrl up to 10 ms (`altgr`), sync `lock-state` and `client-repeat` when advertised, mask swallowed Win taps with `VK_E8`, and guard opt-in `Win+L` (`DisableLockWorkstation`) with a mutex, marker key, sleep/exit/panic cleanup, and `--lock-watchdog`. See [windows-quirks.md](windows-quirks.md).
- **Delayed, echo-free, tab-scoped clipboard (`clip_core`, `clip_win`, `clip_engine`):** Promise remote formats via `SetClipboardData(format, NULL)` and fetch bytes only on `WM_RENDERFORMAT`. Prevent echo loops with `EchoGuard` (clipboard owner, marker format, sequence number). Scope remote clipboard ownership to the originating tab so an empty offer from another tab never withdraws it.

## Error handling, persistence, and reconnect behavior

- **Actionable failure UI (`connect::diag`, `failure_panel`):** Classify SSH stderr and exit codes into `SshFailure` with plain-language wording, matching buttons (*Try again*, *Check again*, *Edit address*, *Details*, *Close*), and links into [ssh-keys.md](ssh-keys.md). Write one structured, scrubbed summary line per ended session and client exit (`end_log`).
- **Selective exponential reconnect (`reconnect`):** Retry transient failures (`Closed`, `Error`, `Refused`, `Unreachable`, `NameNotFound`, `Other`) up to 5 times with doubling waits (`1.5 s`, `3 s`, `6 s`, `12 s`, `24 s`, capped at `30 s`). Reset the retry counter only after `30 s` of continuous uptime so flapping sessions terminate instead of looping. Never auto-retry permanent or intentional ends (`HostUnknown`, `HostKeyChanged`, `KeyRefused`, `KeyFilePermissions`, `TooManyKeys`, `ClientMissing`, `ServerMissing`, `ServerOld`, `ProtocolMismatch`, `Incompatible`, `EndedByHost`).
- **Bounded shutdown and process-tree teardown (`process_tree`, `bounded_wait`):** Window close completes within ~6 s even on wedged connections: send `Bye`, give `ssh.exe` up to 5 s to exit, then terminate its Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) so `ProxyCommand`, `ProxyJump`, and `LocalCommand` helpers never linger.
- **Atomic, non-destructive persistence (`atomic_write`, `config::FileGuard`):** Write config, history, stats, and e2e files via unique sibling temp files and atomic rename (`write_atomic_no_retry` on the UI thread so transient AV locks never stall UI responsiveness). Config saves re-read before replacing, preserve unknown keys, and back up user-edited or damaged files to numbered `.replaced` or `.broken` copies first.

## Small, verifiable units

- **Fast host feedback:** Keep state transitions and rendering math verifiable on Linux without a desktop (`scripts/check --host-only`, ~1,600 workspace tests against `gwin-fake-server`).
- **Offscreen visual checks and goldens:** Check strip and failure-panel geometry across 100%, 125%, 150%, and 200% scales with `gwin-verify strip-shot`, `gwin-verify panel-shot`, and `failure_panel/panel.golden`.
- **Formal and live gates where they belong:** Model-check held-key release rules with `formal/held-keys/run`, compile/test Windows-only code on `x86_64-pc-windows-msvc`, and verify the live round trip against a real Hyprland host with `scripts/e2e.ps1` ([e2e.md](e2e.md)).
