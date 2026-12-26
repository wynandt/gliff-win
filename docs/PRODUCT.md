# Product principles

`gliff-win` is a native Windows 11 desktop client for [Gliff](https://github.com/omacom/gliff), the remote desktop for Hyprland. It shows one or more remote Hyprland sessions in a single resizable, tabbed Windows window over stock OpenSSH (`ssh.exe`) and the unchanged `gliff-server` protocol: no listening ports, no accounts, no relay, and no installer.

## Target users

- **Primary user:** A Windows 11 user connecting daily to one or more Linux machines running Hyprland, `sshd`, and `gliff-server` (`v0.4.1` or later; `v0.5.2+` recommended for `client-repeat`, `lock-state`, smooth touchpad source, and clean clipboard abort handling), with non-interactive OpenSSH key auth already working (`ssh-agent` or `~/.ssh/config`).
- **Project posture:** A focused personal tool shared as-is under MIT ([CONTRIBUTING.md](../CONTRIBUTING.md)). Scope stays narrow so one maintainer can keep the client reliable without support promises.

## Core workflows

- **Tabbed multi-machine window:** Open targets from CLI arguments, the address bar, recent hosts, or restored tabs from the previous run (`config.toml`). One instance runs per config directory; a second launch hands its targets to the open window or brings it forward.
- **Mirror or Own screen per machine:** By default, mirror the remote focused screen (`--output auto`) or a named output (`--output NAME`). Opt into *Own screen* (`--headless`) for a private remote output sized to the Windows window. Per-machine choices in the tab right-click menu (*Connection settings*) control *Show as*, *Scale* (`Auto`, `125%`, `160%`, `200%`), *Max frame rate* (`60`–`240` fps or `Match monitor`), *Share clipboard*, *Sharp colour* (4:4:4), *GPU decode*. *Send Win+L* is in the same menu and applies to every machine.
- **Full keyboard and pointer forwarding:** Capture keys (including Super chords) while focused, transmit the active Windows keyboard layout as an XKB keymap, sync Caps/Num Lock (`lock-state`) and Windows-driven key repeat (`client-repeat`) when negotiated with the server, and forward wheel notches or smooth precision-touchpad scroll. Always keep a non-disableable escape chord (`Ctrl+Alt+Home` by default) and local snip chord (`Win+Shift+S`).
- **Lazy bidirectional clipboard:** Exchange text, images, and files across machines without transferring bytes until paste. Keep remote copies out of Windows `Win+V` history and cloud sync by default (`--clipboard-history` opts in); skip local password-manager secrets.
- **Plain-language failure and recovery:** Classify SSH failures into actionable messages with direct links to [ssh-keys.md](ssh-keys.md), automatically reconnect transient drops with bounded backoff, and write a single scrubbed summary line per ended session and client exit.

## Product principles

1. **SSH is the only transport and auth layer.** Reuse the user's `ssh.exe`, `~/.ssh/config`, `known_hosts`, and `ssh-agent`. Never prompt for passwords, create or edit keys, weaken SSH options, or listen on a socket.
2. **Respect the local Windows desktop.** Never leave stuck modifiers on either machine, orphan SSH helpers, or a stuck Windows lock policy. Changes to Windows policy (*Send Win+L*) are strictly opt-in, off by default, and self-heal on exit, sleep, crash, and restart.
3. **Portable, file-backed, registry-free state.** Ship as a standalone code-signed zip (`gliff-windows.exe` and `gwin-verify.exe`) with human-readable TOML under `%APPDATA%\gliff-windows\` and bounded daily logs under `%LOCALAPPDATA%\gliff-windows\logs`. Settings and host history never touch the Windows registry.
4. **Honest scope and proof over claims.** State clearly what is unbuilt, off by default, or untested ([KNOWN-ISSUES.md](../KNOWN-ISSUES.md)). Never claim native Windows UI journeys passed from host-only checks (`.cursor/skills/verify-gliff-win/features`).

## Explicit non-goals

- **No server, compositor, or protocol fork:** `gliff-server` and the wire protocol live upstream in [omacom/gliff](https://github.com/omacom/gliff). `gliff-win` is a Windows client only; it does not target Linux/macOS GUIs, non-Hyprland compositors, or client-only protocol forks.
- **No SSH key or password management:** No password dialogs, key generation, `ssh-copy-id`, `known_hosts` edits, or host-key auto-accept.
- **No custom transport, relay, or accounts:** No direct TCP/UDP streaming path, no broker service, no user accounts.
- **No audio, HDR, gamepads, or built-in auto-updater:** Audio is not part of the Gliff protocol; HDR, gamepads, and self-updating are out of scope. Releases are verified externally via `SHA256SUMS`, Azure Artifact Signing, and GitHub build-provenance attestations.
- **No unrequested desktop chrome:** Features that alter window-close semantics (such as a system tray) or duplicate `config.toml` (a full settings dialog) stay out until explicitly designed and built.

## Tracking upstream `omacom/gliff`

- **Single pinned revision:** `Cargo.toml` pins `gliff-proto`, `gliff-transport`, and `gliff-sw` to one deliberate upstream commit (`339e4bfdd22364e5b7181356a935e44b1b22dd5d`, tag `v0.5.2`). `scripts/lint-upstream-cite` ensures documentation and comments never drift to stale revisions.
- **Stock server compatibility:** Negotiate newer capabilities (`lock-state`, `client-repeat`) through `Hello`/`HelloAck` feature flags, and keep defaults compatible with stock `gliff-server` `v0.4.1+` (for example, omitting `--max-fps` at the default `60` fps).
- **Upstream semantics, Windows-native ergonomics:** Match upstream where protocol semantics matter (frame geometry FIFO, mirror/headless modes, Dual420 full chroma, lazy clipboard caps), while adapting UX and system integration to Windows (native Win32 window and title bar, Direct3D 11 + Media Foundation zero-copy decode, `Ctrl+Alt+Home` non-disableable release chord, per-machine connection choices, and exponential reconnect backoff gated on uptime).
