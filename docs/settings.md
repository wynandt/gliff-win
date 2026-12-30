# Settings

Precedence: command-line flags override per-machine `[overrides."target"]`,
which overrides `[settings]` in `%APPDATA%\gliff-windows\config.toml`, which
overrides defaults. *Send Win+L* is a global `[settings] super_l` value.
An older file may still have leftover per-machine `send_win_l` overrides;
see [Send Win+L](#send-winl). Run `gliff-windows --print-settings` (redirected to a
file or pipe on Windows, since the GUI subsystem has no console) for the
exact live schema, keys, defaults, and sources. Settings and history never
touch the Windows registry.

## Which remote screen the window shows

- **Mirror (default)** shows the remote machine's focused output (or `--output`
  name). If an earlier crashed session left an orphan `gliff-*` headless output
  behind on Hyprland, upstream `--output auto` may pick it until cleaned.
- **Own screen (`--headless`)** creates a private remote output sized to the
  window. **Security warning**: unlocking a private screen unlocks the same
  Hyprland session on any physical monitors attached to the remote machine.

## Connection choices for one machine

Each tab's *Connection settings* submenu edits `[overrides."target"]` for that
machine, except *Send Win+L*, which writes `[settings] super_l` for every
machine. When a CLI flag locks a choice globally, the row is disabled and
shows the reason. Most choices require *Reconnect now to apply*; **Scale**
and *Send Win+L* apply live.

## Scale

Own screen (`--headless`) supports `auto` (window DPI / 96), `125%`, `160%`,
and `200%`. Hyprland rounds fractional scales to its own supported grid (see
[docs/windows-quirks.md#pointer-and-dpi](windows-quirks.md#pointer-and-dpi)).

## Max frame rate

Caps the frame rate requested from `gliff-server` (`5` to `240` fps, or
`monitor` to match the window's Windows monitor refresh rate, clamped to
`5..=240` with 59 Hz rounded to 60 Hz for 59.94 Hz displays). The default is
`60` fps, which omits `--max-fps` so stock `gliff-server` builds keep working.
Selecting a non-60 ceiling in *Connection settings*, `[settings]` (`max_fps`),
or `--max-fps` passes `--max-fps <N>` to `gliff-server` at the next connect
(requires a server build with `--max-fps` support). Applies in both Mirror and
Own screen modes.

## Send Win+L

Opt-in for every machine (default: `super_l = "chord"`, the `Ctrl+Alt+L`
stand-in, zero Windows changes). The tab menu writes `super_l = "registry"`
when the switch is on and `super_l = "chord"` when it is off. Enabling it
temporarily sets `DisableLockWorkstation` while the window holds the
keyboard, which also disables Start-menu and Ctrl+Alt+Del locking while
grabbed. `--super-l` on the command line locks the menu row.
Read [docs/windows-quirks.md#winl-and-the-lock-setting](windows-quirks.md#winl-and-the-lock-setting)
before enabling.

An older `config.toml` may still have `send_win_l` in
`[overrides."user@host"]`. Those leftovers still load and still decide for
that machine until you use the menu switch (or the rescue box's **Enable**).
That first global write clears every leftover `send_win_l` and applies the
new value to every current and future machine.

If Win+L locks Windows while this window held the keyboard and *Send Win+L*
is still off, a one-time box in the centre of the picture offers **Enable**
after unlock. **Keep Ctrl+Alt+L** writes `win_l_prompt_dismissed = true` at
the top of `config.toml` and the box does not return.

## Sharp colour

Requests Dual420 full-resolution chroma with 4:2:0 fallback. Roughly doubles
decode cost. Servers built without `--full-chroma` enabled ignore the request
and fall back cleanly.

## GPU decode

Uses Media Foundation D3D11 video decode by default, sharing the presenter's
Direct3D 11 adapter (`--adapter`) so decoded NV12 textures stay on VRAM and
reconstruct 4:2:0 or 4:4:4 directly in HLSL (logged as
`decoder: gpu zero-copy (Media Foundation, D3D11 video on <adapter>)`). Falls
back automatically to standalone copy-back GPU decode or session-sticky OpenH264
CPU decode. Windows N editions without the Media Feature Pack fall back to CPU
decode.

## Recent hosts

`recent-hosts.toml` stores validated targets (`user@host`, bare host/alias, or
IPv6). `ssh://` URLs and `host:port` forms are intentionally rejected: configure
ports in `~/.ssh/config`.
