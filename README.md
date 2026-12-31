# gliff-win

A Windows client for [Gliff](https://github.com/omacom/gliff), the remote
desktop for Hyprland. gliff-win shows the Hyprland session of another machine
in a normal, resizable Windows window, with one tab for each machine. All it
needs between the two machines is ssh: no open ports, no accounts, no relay.

This is version 0.8. It works and is used daily, and has been tried on one
set of hardware. See [Not in 0.8](#not-in-08) and
[Verification](#verification).

## Status and contributing

gliff-win is a personal project that I use daily and share as-is. It is MIT
licensed. I fix what breaks for me and merge good changes when I have time.
There is no support and no promised response time.

Bug reports with a clear repro are welcome. Small, focused pull requests are
welcome. See [CONTRIBUTING.md](CONTRIBUTING.md). Report security problems
privately through the Security tab, see [SECURITY.md](SECURITY.md).

## What you get

- **A tab for each machine.** The tab strip shows the full machine name, for
  example `user@203.0.113.7`, and a dot for the state of the session. The
  window title, the taskbar button and Alt+Tab show that same name first
  (`user@203.0.113.7 — gliff`), so the machine stays readable when the
  taskbar cuts the title from the right. With no tab shown, or a name that
  is empty once trimmed, the title is `gliff`. Drag a tab to move it. You
  can open as many as you like and switch with a chord.
- **An address bar.** Type `user@host` or a name from your ssh config and press
  Enter. A list button shows the machines you used before.
- **A panel when a connection fails.** It says in plain words what went wrong,
  offers the buttons that make sense (try again, edit the address, details),
  and links to [docs/ssh-keys.md](docs/ssh-keys.md) when a key is the problem.
- **The remote screen, fitted into your window.** By default the window
  mirrors the remote machine's focused screen, as the Linux client does, and
  the picture keeps its shape. `--headless` (or *Own screen* in the tab menu)
  asks the server for a private screen that follows your window instead, and
  `--output` mirrors a named screen. A private screen is one more output of the
  remote machine's Hyprland session, not a separate session. Unlocking the lock
  screen through gliff unlocks the remote machine's physical monitors as well,
  and connecting can turn those monitors back on. Anyone at the remote machine
  can then see the desktop and use its keyboard and mouse while you work.
- **Own screen scale, per machine.** *Auto* follows the Windows display
  scale; 125%, 160% and 200% stay fixed. The choice is greyed out while the
  tab mirrors the remote screen.
- **Sharp video.** H.264 decoded on the GPU by default and presented with Direct3D 11 at
  vsync. *Sharp colour*, a choice per machine, asks for full-resolution
  colour (4:4:4), so coloured text stays crisp. *GPU decode*, another choice
  per machine, is on by default and falls back to the CPU (OpenH264) on its
  own; untick it to decode on the CPU ([details](docs/settings.md#gpu-decode)). The strip's fullscreen button, the window menu or `F11` (while Windows has
  the keyboard) toggles borderless fullscreen. The window leaves fullscreen when
  the shown tab stops reconnecting or is ended by the host, while a brief
  reconnect stays fullscreen.
- **Connection statistics.** Click the graph button beside fullscreen to show
  or hide a live readout over the active tab's picture. It is off at startup
  and never takes the keyboard or pointer.
- **Keyboard and mouse.** Every key, including Super chords, goes to Hyprland
  while the window has the keyboard and the shown tab is connected. Your Windows
  layout is sent as an XKB keymap. A mouse wheel scrolls in notches; a precision
  touchpad scrolls smoothly. `Ctrl+Alt+Home` gives the keyboard back to Windows.
- **A log that says why things ended.** The client log has one line for each
  session that ends: the reason, ssh's exit code and, after an ssh error, the
  last lines ssh printed, with secrets hidden. One more line says why the
  client exited. See
  [Why a session or the client ended](#why-a-session-or-the-client-ended).
- **Clipboard.** Copy and paste text, images and files in both directions.
  Nothing is sent until something pastes, except a tab switch, which
  fetches a still-promised remote copy once before offering it. Remote
  copies stay out of Win+V history and cloud sync. A copy made on one
  machine is offered to the machine in the tab you switch to next, so you
  can paste it there. Copied files do not cross between tabs.
- **ssh is the only transport and the only authentication.** The server opens
  no port, and the client never asks for a password.
- **The stock `gliff-server` and upstream's protocol**, unchanged.

## Requirements

- **Windows machine:** Windows 11 with the OpenSSH client (`ssh.exe`), and an
  ssh key (for example in ssh-agent) that the remote machine accepts without a
  prompt. [docs/ssh-keys.md](docs/ssh-keys.md) has the commands. Windows 10
  has not been tried. The OpenSSH client that ships with Windows 11 does not
  offer a post-quantum key exchange. To use a newer `ssh.exe`, see
  [docs/post-quantum-ssh.md](docs/post-quantum-ssh.md).
- **Remote machine:** Hyprland with a running session, `sshd`, and
  `gliff-server` from [omacom/gliff](https://github.com/omacom/gliff),
  **v0.4.1 or later**. Earlier versions lack the Vulkan Video encoding fix
  that some GPU drivers need. Without it the server falls back to CPU encoding,
  which stops at 3840x2160. For the clipboard, install `wl-clipboard` there
  too. See the upstream project for installing the server.
- **To build:** Rust 1.89 or later. The repository pins the exact toolchain in
  `rust-toolchain.toml`.

## Install

Download `gliff-win-vX.Y.Z-x86_64-pc-windows-msvc.zip` from the
[Releases page](https://github.com/wynandt/gliff-win/releases), unzip it
anywhere and run `gliff-windows.exe`. It needs no installer and no other
files. The zip also holds `gwin-verify.exe` (the check program), `LICENSE.txt`,
`NOTICE.txt`, `README.md` and `CHANGELOG.md`.

To check the download, compare its hash with the line for it in the release's
`SHA256SUMS` file. In PowerShell:

```
Get-FileHash .\gliff-win-vX.Y.Z-x86_64-pc-windows-msvc.zip
```

Each release also carries a build provenance attestation, which the GitHub CLI
checks with `gh attestation verify <file> --repo wynandt/gliff-win`.

**Releases from 0.2.1 on are signed** with an Azure Artifact Signing certificate.
To check the signature, right-click the `.exe` file, choose **Properties**, then
the **Digital Signatures** tab, and select the signature to view its details. You
can also verify it with `signtool`:

```
signtool verify /pa gliff-windows.exe
```

For older or unsigned builds, the first time you run one, Windows SmartScreen may
show "Windows protected your PC" with "Unknown publisher". If the hash matched,
choose **More info**, then **Run anyway**. Ticking **Unblock** in the zip's
Properties before you unzip it skips the prompt.

### Build from source

On Windows, with the Visual Studio Build Tools (the C++ workload) and `nasm`
(`scripts/install-nasm-windows.ps1` installs it; CI builds this way):

```
cargo build --release --workspace --locked
```

The programs land in `target\release\`.

Or cross-build from Linux with
[cargo-xwin](https://github.com/rust-cross/cargo-xwin). This needs `nasm` and
LLVM 19 `clang-cl` on `PATH`:

```
cargo xwin build --workspace --release --locked --target x86_64-pc-windows-msvc
```

The programs land in `target/x86_64-pc-windows-msvc/release/`. Copy
`gliff-windows.exe` to the Windows machine.

## Use

**First things to know**

- `Ctrl+Alt+Home` gives the keyboard back to Windows.
- Win+L locks Windows by default. Press `Ctrl+Alt+L` to send Super+L to the
  remote machine, or turn on *Send Win+L* (one switch for every machine).
  That switch stays off until you opt in, so the client does not change the
  Windows lock setting on its own.

Start the client with no arguments to get the address bar:

```
gliff-windows.exe
```

Or name the machines to open, one tab each:

```
gliff-windows.exe user@203.0.113.7 user@203.0.113.8
```

A target is `user@host` or a name from your ssh config. It goes to `ssh.exe`
unchanged after a check, so ssh config aliases work. A `host:port` and a
`ssh://` URL are refused; ssh takes a port from its own configuration (see
[settings](docs/settings.md#recent-hosts)). The first target is shown, the
others connect in the background. With no target, the client reopens the
machines the last run left open.

Starting the client again with a target adds it to the window that is already
open. With no target, that window is brought forward. After that hand-over the
window re-checks whether it is in front and has the keyboard, and takes the
grab when it does. Windows may refuse to bring forward a window that is
already visible behind another; a minimized window is restored. If the
single-instance lock cannot be created or checked, the client shows a message
box that names the error, writes that error on the exit line, and stops before
it opens a window.

### The tab strip

Each tab shows the machine's full name and a dot:

| Dot | State |
|---|---|
| Stopped | No session. The tab stays so you can start it again. |
| Connecting | ssh and the server are starting. |
| Live | The session is running. |
| Reconnecting | The session ended for a reason that can pass, and the tab is trying again. |
| Failed | The tab stopped. A connection failure shows the panel. A session the host ended says so after the machine name in the window title. |

- **Click a tab** to show it. After you disconnect a tab, a click only shows
  it until its previous session has finished closing (usually under a second,
  at most about six seconds); click again to connect then. Once the window
  itself is closing, a click starts no session. **Click the `+`**
  to open the address bar, type a target and press Enter to connect. The list
  button next to it shows recent machines; its menu can forget one.
  Right-click in the address bar for Cut, Copy, Paste and Select All.
- **Right-click a tab** for Connect, Reconnect, Disconnect, Copy address,
  Connection settings and Forget. Forget removes the tab. Copy address puts
  `user@host` on the Windows clipboard. Connection settings is a submenu: how
  that machine is shown (mirror or own screen), its Own screen scale (Auto,
  125%, 160% or 200%, greyed out while mirroring), its Max frame rate (60,
  120, 144, 240 fps, or Match monitor), whether it shares the clipboard,
  Sharp colour, GPU decode, and *Send Win+L* for every machine. A row that
  a flag or `config.toml` has decided for every machine is greyed, with a line
  under it that says which, such as "Locked: this window was started with
  --output, which applies to every machine." See [Options](#options).
- **Middle-click a tab** to stop it if it has a session or is starting one,
  and to forget it if it has none (stopped or failed). The dot does the same when you click it.
- **Too many tabs** for the width? A chevron opens a menu of them.
- **Fullscreen** hides the strip. Move the pointer to the top edge and it
  slides in; move away and it slides out. The edge and the margin use the
  same scale as the strip. The window leaves fullscreen when the shown tab stops
  reconnecting or is ended by the host; a brief reconnect or a hidden tab
  stopping stays fullscreen.

When resizing the remote desktop, returning to an earlier window size still
requests that final size, even if the remote has not applied the first resize.
Duplicate requests are compared with the latest requested size and scale.

A remote clipboard copy stays on the Windows clipboard when you switch tabs,
and is offered to the machine in the tab you switch to, except files and
copies marked as secrets. The bytes are fetched from the owning session
once before that offer, so the newly shown machine can paste them. If the
fetch fails, nothing is offered. The tab that supplied the copy is not
offered it back until that copy has been relayed. After a relay, returning
to that tab, or losing the second tab, offers the held copy back so a
machine opened under two addresses still pastes. An empty clipboard offer
from another tab cannot withdraw that copy; the owning tab can withdraw
its own offer.

### Stream statistics

Click the graph button beside fullscreen to show or hide statistics over the
active tab's picture. Statistics are off at startup. Switching tabs shows that
session's statistics. The readout never takes the keyboard or pointer.

The readout shows white monospace text over 60% black, composited over the
video. It shows server and actual client decoder tiers, FPS, video payload
Mbit/s, mean decode time, stream and remote view dimensions, and the server cap.
Like Linux, FPS counts successful immediate decode outputs, not received packets,
idle-drained pictures, or actual presentations. Decode time averages only those
successful calls. Backend work differs, so timings need not match numerically.
Values update about once a second, including idle intervals. Bandwidth counts
both video payloads, not SSH overhead or clipboard traffic. Diagnostic
`received_fps` and `decode_call_ms` retain received-packet FPS and the mean of
all measured decode calls, including buffering and errors but not idle drains.

With `--stats-out`, each session's optional `stream` object contains the same
sample used by the readout. Match the session ID and sample sequence when
comparing values. Existing top-level diagnostic fields retain their behavior.

### When a connection fails

The panel names the problem in plain words, for example "The machine did not
accept a key from this computer.", and has the buttons that fit: **Try
again**, **Check again**, **Edit address**, **Details** (ssh's own text) and
**Close**. Try again and Check again both start that tab's connection again.
It reads ssh's own message, and the full text stays in
`ssh-stderr-<n>.log` in the log folder. For key problems it links to the
matching step in [docs/ssh-keys.md](docs/ssh-keys.md), which also has a table of
every message.

### Why a session or the client ended

The client log (`gliff-windows-YYYY-MM-DD.log` in the log folder) has one
line for each session that ends and one line when the client exits, so a bug
report can say why without guessing:

    session 2: ended: the link was lost: closed; ssh exit 1; ssh stderr tail: gliff-server: out of memory
    client exit: the window was closed; exit code 1; sessions: 1 clean, 1 not clean, 0 failed to start

A session line names the reason (the client said Bye, the host ended the
session, the server sent an error, the server is incompatible, the link was
lost, or ssh failed) and ssh's exit code. When ssh exits with an error, the line ends with the last lines ssh
printed: at most 6 lines of 200 characters, joined by ` | `. Before the tail
goes in the log, file paths become "(a file)", and host key fingerprints, key
text, long hex digests and the values of password, token and secret settings
become "(hidden)". A private key block becomes "(private key hidden)". Control
and invisible characters (such as line breaks, escape codes and text-direction
marks) are removed. All of this happens before a line is cut, so a cut never
leaves part of a secret. The server's error text and the link error get the
same treatment. The client reads the stderr file only when it is a plain file
with one name: not a symbolic link, junction, folder or hard link. Otherwise
the tail says "(not read: the file is not a plain file)" and nothing is read
from it. The full text stays in `ssh-stderr-<n>.log`.

The exit line names why the client ended: the window was closed (and whether a
session did not say Bye within 3 seconds), Windows is signing out or shutting
down, another client was already running, or an error stopped it. It also has
the exit code and, after a normal close, how many sessions ended cleanly.
When the single-instance lock cannot be created or checked, the exit line
names that error, a message box shows the same text, and the process stops
before a window exists. A second start while a client is already running
still adds a target to the open window, or brings that window forward when
there is no target.

After you close the window, the client exits within about six seconds, even
when a link has stopped answering. Each session gives the server and ssh 5
seconds to exit after Bye. Then the client ends ssh together with every helper
ssh started from your ssh config, such as a `ProxyCommand`, the ssh behind a
`ProxyJump`, or a `LocalCommand`, so no helper outlives the session. That
session's line then has `errors: ssh still running 5s after Bye and stdin
EOF`.

A session that ends because the link dropped, ssh dropped, or the server
reported an error it might recover from is tried again by itself, up to five
times with a growing wait. A refused key, a changed host key, and a session
the host ended on purpose are left stopped. When the host ends the session
(gliff-server 0.5.0 sends error 257), the window title names the machine and
then says "Disconnected by the host. Click the tab to reconnect." Click the
tab, or right-click it and choose Reconnect, to start it again.

### Keyboard

While the window has the keyboard, every key goes to the remote machine.
On gliff-server 0.5.0 or later, Caps Lock and Num Lock follow the Windows
keys. The client sends that state when the session starts, when the window
gains the keyboard, when the tab is shown, and when either lock changes,
including a change made while the window was in the background. Those two
keys stay on Windows, so the remote lock is set to the Windows state and is
not toggled a second time by the key itself. On an older server the client
still forwards the keys and does not send the state. With Num Lock on in
Windows, the keypad can then arrive as arrow and navigation keys.

On `gliff-server` 0.5.2 or later (which lists `client-repeat`, upstream pull
request #210), Windows drives key repeat for held non-modifier,
non-lock keys: repeat delay and rate follow Windows settings, and a delayed
key release cannot cause runaway repeats on the remote machine. On an older
server, repeated presses for held keys are dropped so the remote's own
repeat is not doubled.

| Chord | What it does |
|---|---|
| `Ctrl+Alt+Home` | Gives the keyboard back to Windows. Click the picture to take it again. |
| `Ctrl+Alt+PageDown` | Next tab. |
| `Ctrl+Alt+PageUp` | Previous tab. |
| `Ctrl+Alt+1` to `9` | Tab by position. |
| `Ctrl+Alt+L` | Sends Super+L to the remote machine. Win+L still locks Windows, unless *Send Win+L* is on. |
| `Win+Shift+S` | Stays on Windows, so a snip goes to the Windows clipboard and from there to the remote machine. |

All of these can be changed in `config.toml`, and all but the release chord can
also be turned off; see
[docs/settings.md](docs/settings.md). On a compact keyboard, `Home` is
`Fn+Left`.

**The client logs no keystrokes.** Its log and its statistics file never say
which key was pressed or in what order. They hold counts (how many
keys were down, how many times the keyboard hook was installed again), the
names of modifier keys only (Win, Ctrl, Alt, Shift; left or right) when a
modifier was let go of or was down at an event, and the keyboard layout name. A clipboard
line holds sizes and times, never what was copied. The log says nothing about the
pointer's position or about other programs' windows. Every line has the time it
was written, so a line that says the release chord was used, or that a local
chord was kept on Windows (its modifiers, never its key), also says when. With
the default list the only local chord is `Win+Shift+S`. It is bounded: a file
stops growing at 4 MiB, and the client keeps the newest 14 daily files. A
panic while one line is being written still leaves the later lines in the
file. When the log was never opened, or a write fails, that line is absent
and the client continues.

### Clipboard

Copy on one machine and paste on the other: text, pictures and files. The
other side only learns what kinds of data are available, and the data moves
when something pastes. Switching tabs fetches a still-promised remote copy
once, then offers it to the machine now shown, including a copy made on the
machine you just left, so you can paste it there. Copied files and secrets
do not cross between tabs.
A paste over 32 MiB is refused. Text read from the
Windows clipboard stops at twice that plus 4096 bytes; PNG, JPEG, GIF, HTML
and rich text stop at 32 MiB plus 4096 bytes. The server trusts the machine
it is connected to and withholds nothing from the clipboard, including an
item copied in another tab before you switched to it. Use
`--no-clipboard` on a host you do not trust. Limits, formats and the file
rules are in [docs/clipboard.md](docs/clipboard.md).

### Options

| Option | Meaning |
|---|---|
| `--server-path <PATH>` | The `gliff-server` to run: an absolute path, or a command name on the remote `PATH`. One word only: letters, digits and `/ . _ + -`. It cannot carry flags. Default `gliff-server`. |
| `--headless` | A private remote screen sized to the window, instead of mirroring the focused one. Every machine; it beats the tab menu's *Show as*. |
| `--output <NAME>` | Mirror this remote output (for example `DP-1`) instead of the focused one. Cannot be combined with `--headless`. |
| `--max-fps <FPS>` | Maximum frame rate ceiling for `gliff-server` (`5` to `240`, or `monitor` to match the window's Windows monitor refresh rate; default `60`). Values other than `60` pass `--max-fps` to `gliff-server` (requires server support). Every machine; beats the tab menu's *Max frame rate*. |
| `--ssh <SSH>` | The ssh client to run. Default `%SystemRoot%\System32\OpenSSH\ssh.exe`, or `ssh.exe` when that file does not exist. |
| `--adapter <monitor\|high-performance\|minimum-power>` | Which GPU presents (and decodes when zero-copy GPU decode is active). Default `monitor`, the GPU that drives the window's monitor. Listing a GPU's outputs ends only when there are no more; any other failure stops Direct3D setup instead of choosing another GPU. |
| `--stats-out <FILE>` | Write session and present statistics as JSON about once a second and at exit. |
| `--log-dir <DIR>` | Where the client log and ssh's stderr go. Default `%LOCALAPPDATA%\gliff-windows\logs`. |
| `--release-chord <CHORD>` | The chord that gives the keyboard back. Default `ctrl+alt+home`; `shift+esc` is the upstream one. It cannot be turned off: `none` is refused. |
| `--grab-follows <focus\|hover>` | The keyboard follows the focused window (default) or the pointer. With `focus`, the client also lets go of the keyboard when it finds that another program's window is in front, even if Windows sent no focus message. |
| `--grab-timeout-secs <N>` | Let go of the keyboard after N seconds. Off by default. |
| `--injected-keys <forward\|local>` | Keys that other programs inject (auto-type): send them (default) or keep them on Windows. |
| `--forward-media-keys` | Send volume and media keys to the remote machine instead of keeping them on Windows. |
| `--super-l <chord\|registry\|off>` | How Super+L gets through. Default `chord`: the client changes no Windows setting, Win+L locks Windows and `Ctrl+Alt+L` sends Super+L. `registry` turns *Send Win+L* on for every machine; `chord` and `off` turn it off for every machine. Without the flag, the tab menu's *Send Win+L* switch decides for every machine; read [Win+L and the lock setting](docs/windows-quirks.md#winl-and-the-lock-setting) first. |
| `--super-l-chord <CHORD>` | The chord that sends Super+L. Default `ctrl+alt+l`. |
| `--local-chords <LIST>` | Chords that stay on Windows while the keyboard is captured. Default `win+shift+s`; `none` keeps nothing. |
| `--side-buttons <upstream\|linux-mouse>` | Which codes the two thumb buttons send. Default `upstream`. |
| `--no-clipboard` | Turn the clipboard off for every machine; it beats the tab menu's *Share clipboard*. |
| `--clipboard-history` | Let remote copies appear in Win+V history and cloud sync. |
| `--config-dir <DIR>` | Read settings from this folder instead of `%APPDATA%\gliff-windows\`. |
| `--print-settings` | Print the settings as JSON and exit. Needs no target. |

Most options can also be set in `config.toml` in the config folder
(`%APPDATA%\gliff-windows\`, or `--config-dir`, or the environment variable
`GLIFF_WINDOWS_CONFIG_DIR`). A flag beats the file, and the file beats the
default. `--print-settings` shows the result and where each value came from.
The keys, the defaults and the chord rules are in
[docs/settings.md](docs/settings.md).

**Connection choices for one machine.** Right-click a tab and open
*Connection settings* to choose, for that machine only, *Show as* (mirror the
remote screen, or its own screen), *Scale* (`Auto`, `125%`, `160%` or `200%`
for Own screen; greyed out in Mirror mode), *Max frame rate* (`60 fps`,
`120 fps`, `144 fps`, `240 fps`, or `Match monitor`), *Share clipboard*, *Sharp
colour* (full-resolution colour, off by default) and *GPU decode* (on by
default). *Send Win+L* is in the same menu and applies to every machine (off
by default; it applies at once). The
choice is saved in `config.toml` at once. The screen, the max frame rate, the
colour and the decoder apply the next time the tab connects. *Scale* on a live
Own screen tab applies at once: the client sends a Resize on the running
session, so there is no reconnect and the remote output and its windows stay. A
hidden tab takes the new scale when it is shown next. A tab with no session
keeps the choice for the next connect. *Reconnect now to apply* is not offered
for a Scale-only change. It is still offered when Show as, Max frame rate,
Sharp colour or GPU decode differs from the live session, and it reconnects
that tab in one click. A flag (`--headless`, `--output`, `--max-fps`,
`--no-clipboard`, `--super-l`) applies to every machine and beats the menu: the
menu then shows the choice greyed, with the reason. There is no settings window
yet. See [docs/settings.md](docs/settings.md#connection-choices-for-one-machine).

With *Own screen*, the remote screen is sized to the window in physical pixels
and uses the machine's *Scale* choice (`Auto` follows the Windows display
scale, or a fixed `125%`, `160%` or `200%`). A Scale pick on a live Own screen
tab sends that scale on the running session at once. Hyprland may round the
scale, and the output size so the scale divides it. Changing the scale in the
remote desktop's own display settings is not supported and blanks the picture
for 10 seconds or more
([details](docs/settings.md#scale)).

## Not in 0.8

- **System tray.** The window is the only place the client lives. A tray
  needs its own design for what closing the window means.
- **Settings window.** Settings live in `config.toml` and flags. A window that
  edits them is designed ([docs/settings.md](docs/settings.md)), not built.
- **A theme choice.** The native title bar and native popup and system menus
  follow Windows' app light or dark appearance and defer to contrast themes.
  The strip and panel still use one fixed dark palette.
  There is no light theme for those yet. See [What's missing](#whats-missing).
- **ssh key management.** gliff-win uses your own `ssh` and keys. It does not
  create, copy or store keys, and never asks for a password. The guide is
  [docs/ssh-keys.md](docs/ssh-keys.md).
- **HTML and rich text on the clipboard.** The code is built and tested on the
  build machine, but the hardware gate has no case for it yet, so it is not
  claimed. Text, images and files are.
- **Clipboard files that stream without a spool.**

## What's missing

Gaps against the Linux Gliff client (0.5.2), most noticeable first. "Not planned yet"
means no document in this repository plans it.

1. **Sound.** gliff-win plays no audio and sends no microphone. The Linux
   Gliff 0.5.2 has none either, so this is a gap in the protocol, not only in
   this client. Not planned yet.
2. **Sharp coloured text is off by default.** The Linux client asks for
   full-resolution colour (4:4:4) by default. gliff-win asks for it only for a
   machine whose *Sharp colour* choice is on; otherwise it asks for 4:2:0,
   which smears coloured text a little. A server that encodes on the CPU sends
   4:2:0 unless it runs with `--full-chroma`
   ([details](docs/settings.md#sharp-colour)).
3. **GPU decode is per-machine and zero-copy by default.** The Linux client
   chooses with `--video cpu|gpu`. gliff-win decodes on the GPU by default,
   per machine, sharing the presenter's Direct3D 11 video device so NV12
   pictures stay on VRAM and convert to 4:2:0 or 4:4:4 directly in HLSL
   (falling back to standalone copy-back GPU or CPU OpenH264 on its own). If
   the picture glitches, untick *GPU decode* for that machine and reconnect
   ([details](docs/settings.md#gpu-decode)).
4. **System tray and start with Windows.** Not in the Linux client 0.5.2
   either. Here the tray is designed, not built. Planned for a
   later release.
5. **A settings window.** The seven connection choices for one machine, "Show
   as" (mirror or own screen), "Scale" (Auto, 125%, 160% or 200% for Own
   screen), "Max frame rate" (60, 120, 144, 240 fps, or Match monitor), "Share
   clipboard", "Sharp colour" and "GPU decode" are in a tab's right-click
   menu under *Connection settings*, with *Send Win+L* for every machine.
   Share clipboard and Send Win+L apply at once. Scale on a live Own screen tab applies at once
   with a Resize on the running session (a hidden tab takes it when next shown;
   *Reconnect now to apply* is not offered for a Scale-only change). Show as,
   Max frame rate, Sharp colour and GPU decode apply the next time the tab
   connects.
   Everything else is flags and `config.toml`; there is no window that edits
   them. The Linux client 0.5.2 has no settings window either, but its open
   pull request [omacom/gliff#98](https://github.com/omacom/gliff/pull/98) adds
   one, and the design here follows it. Planned for a later release.
6. **Light and dark theme.** The native title bar and native popup and system
   menus follow Windows' app light or dark appearance (and defer to contrast
   themes). The strip and panel still use a fixed dark palette. The
   Linux client follows its desktop theme. The plan is to follow the Windows app
   theme for the rest of the window, in a later release.
7. **Several monitors and mixed scales.** The window asks to be per-monitor
   DPI aware before it creates a window. If Windows refuses that request, the
   client log records the failure and the window still opens. Moving the
   window between monitors of different scale, or a scale change while it
   runs, is untested. Planned, not started.
8. **A progress bar and Cancel for big pastes.** The Linux client shows one
   after the first second. Here progress is a log line and a slow paste shows
   nothing. Planned if real use shows a need.
9. **HTML and rich text on the clipboard.** Built and host-tested, but not
   proven on hardware. Copy and cut also act as copy only. Windows "virtual
   files" are not built: files go through a spool folder, as in the Linux client.
   Planned if real use shows a need.
10. **Touch and pen.** The Linux client turns the first finger into a left
    click. gliff-win has no touch code of its own and no pen support. Whether
    Windows' own touch-to-mouse conversion gives a usable result is untested.
    Not planned yet.
11. **Release hotkey choices.** The Linux client takes `double-escape` or
    `none`. gliff-win takes any chord of keys, such as `shift+esc`, and the
    default is `ctrl+alt+home`. It cannot be turned off: `--release-chord none`
    stops the client at start, and `release_chord = "none"` in `config.toml` is
    ignored and logged. Not planned yet.
12. **A package or installer.** The Linux client ships as a package.
    gliff-win ships as a zip of the programs on the Releases page, with no
    installer. Releases from 0.2.1 on are code-signed.

The full list of limits and open issues is in [KNOWN-ISSUES.md](KNOWN-ISSUES.md).

Not in either client: HDR, gamepads, a UDP video path and AV1 for screens wider
than 4096 pixels (upstream lists the last two as not built).

## If something does not work

- **The connection fails.** Read the panel first, then
  [docs/ssh-keys.md](docs/ssh-keys.md). ssh's own message is in
  `ssh-stderr-<n>.log` in the log folder (one file per session; the first is
  0). A typical cause is that the host key is not in `known_hosts` yet: run
  `ssh user@host` once in a terminal.
- **`gliff-server` is not found.** A non-interactive ssh shell may not have it
  on its `PATH`. Pass `--server-path`, or set `server_path` in `config.toml`.
- **The keyboard is stuck in the window.** Press `Ctrl+Alt+Home`, then click
  the picture to take it again. On a compact keyboard press `Fn+Left`. A
  keypad 7 key does not work for this.
- **A Win, Ctrl, Alt or Shift key seems to stay down in Windows after the
  keyboard comes back** (a plain key acts as a shortcut). Press and release
  the key once. If it keeps happening, the log line
  `keyboard hook silent` says when the keyboard hook was lost and put back,
  and whether the key that showed it was a Win, Ctrl, Alt or Shift key (any
  other key is just "another key"); see
  [docs/windows-quirks.md](docs/windows-quirks.md). Each time the hook is put
  back, the client tells the remote machine that every Win, Ctrl, Alt and
  Shift key you are not holding is up, including one it still counted as
  down, so the remote machine does not keep a modifier down either.
- **Win+L locks Windows, not the remote machine.** By default the client
  changes no Windows lock setting, so Win+L locks Windows even while the window
  has the keyboard. Press `Ctrl+Alt+L` to send Super+L to the remote machine
  (on a tiling window manager such as Hyprland, Super+L is a focus binding,
  not a lock). To send the real Win+L, right-click the tab, open *Connection
  settings* and tick *Send Win+L*: Windows lock shortcuts are then off while
  the window has the keyboard, and back 300 ms after it loses the keyboard
  (at once if you untick it). If Win+L locked Windows while the window had
  the keyboard and *Send Win+L* was off, a one-time box in the centre of the
  picture offers **Enable** after you unlock. Windows takes a Win key as down before the client sees it,
  so each time the client keeps a Win key's Up for the remote machine it also
  gives Windows an Up for that key; otherwise a plain key could act as a Win
  shortcut after the keyboard comes back. See
  [docs/windows-quirks.md](docs/windows-quirks.md#winl-and-the-lock-setting).
- **A paste does not arrive.** The log records each offer, request and
  transfer with its serial; see [docs/clipboard.md](docs/clipboard.md).
- **The screen stops answering after the remote compositor reloads.** The
  client asks the server for its output again after 3 s, and the title names
  the machine and then reads "re-syncing the display"
  ([docs/windows-quirks.md](docs/windows-quirks.md#the-remote-compositor-reloads)).

## Verification

What is proven, and where. Numbers are from this repository's records.

- **Digital signatures:** How to check a signed release: run `signtool verify /pa <file>`
  on Windows, or right-click the exe, choose Properties, then the Digital Signatures
  tab. Releases from 0.2.1 on are signed with an Azure Artifact Signing certificate.
- **Unit and integration tests:** `cargo test --workspace --locked` runs about
  1,600 tests with no failures (6 more are ignored). About 1,200 of them are in the
  client's library. The counts are rounded because they change with every fix. They run on Linux against a fake server and need no second machine.
- **Held keys:** `formal/held-keys/run` model-checks that keys the client
  sends to the remote machine are released again, and that Windows is not
  left holding a key the user has let go of. It is part of `scripts/check`
  and of CI. See formal/held-keys.
- **Pictures of the UI:** `gwin-verify strip-shot` draws the tab strip's scenes
  at 100, 125, 150 and 200%, 104 pictures, and judges each (no overlap, dot size, the
  Failed dot's red, names whole). `gwin-verify panel-shot` draws the failure
  panel for each of the fourteen failures at the same four scales, 56 pictures,
  and judges them. `gwin-verify rescue-shot` draws the Win+L rescue box in a
  normal and a narrow picture at the same four scales. None of them opens a
  window or touches input.
- **Hardware gates** on a real Windows 11 machine against a real
  `gliff-server`:
  - Keys and pointer (an earlier build): 40 of 40 key checks, 20 of 20 pointer clicks at 200%,
    9 of 9 Super+L lock steps, 8 of 8 manual chords. See
    [docs/windows-quirks.md](docs/windows-quirks.md#tested-where).
  - Clipboard: `gwin-verify clipboard` passed for text, images and files.
    HTML and rich text have no case yet. See
    [docs/clipboard.md](docs/clipboard.md#hardware-gate).
- **Not yet shown on real machines:** the tab strip, address bar and failure
  panel are verified by tests and the pictures above, and by daily use, but
  have no recorded hardware gate of their own. The lists of what is not
  tested are in
  [docs/windows-quirks.md](docs/windows-quirks.md#not-tested-anywhere).
- **Feature map:**
  [.cursor/skills/verify-gliff-win/features](.cursor/skills/verify-gliff-win/features)
  lists each user-facing feature and the check that exercises it. Native
  journeys that have not been run are marked unexecuted there.
- **Live round trip:** [scripts/e2e.ps1](scripts/e2e.ps1) runs this client
  against `gliff-server --headless` on a Linux Hyprland host (frames, resize,
  clipboard both ways, keymap, reconnect, sharp colour, GPU decode). Pass
  `-HyprlandSignature` when the host has more than one live Hyprland session.
  It prints one PASS, FAIL or SKIP line per check. What it changes, and what
  it refuses to touch, is in [docs/e2e.md](docs/e2e.md).

To run the checks yourself:

```
scripts/check              # lints, held-keys, fmt, clippy, tests, then the Windows clippy and release build
scripts/check --host-only  # the same without the Windows steps
scripts/check-known-issues # fail if KNOWN-ISSUES.md or docs/ present a closed GitHub issue as open
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\e2e.ps1 -Host user@linux-host -Client .\target\release\gliff-windows.exe
```

`scripts/check-known-issues` reads KNOWN-ISSUES.md and `docs/`, asks GitHub
whether each issue those pages present as open or known is still open, and
fails naming every closed one with file and line. The release workflow runs
it before anything is built.

## More

- [docs/PRODUCT.md](docs/PRODUCT.md): product principles, target users,
  explicit non-goals, and how gliff-win tracks upstream Gliff.
- [docs/DESIGN.md](docs/DESIGN.md): Windows UX, architecture, pipeline,
  input/clipboard, and reconnect principles.
- [docs/SECURITY.md](docs/SECURITY.md): practical threat model, trust
  boundaries, and in-scope vs out-of-scope threats.
- [docs/windows-quirks.md](docs/windows-quirks.md): what Windows does that the
  client works around, and where each thing was tested.
- [docs/clipboard.md](docs/clipboard.md): what copies, how, and the limits.
- [docs/ssh-keys.md](docs/ssh-keys.md): the commands to set up ssh keys, and
  what each connect error means.
- [docs/post-quantum-ssh.md](docs/post-quantum-ssh.md): how to use an `ssh.exe`
  that offers a post-quantum key exchange.
- [docs/settings.md](docs/settings.md): the settings file, its keys, and the
  recent hosts list.
- [docs/e2e.md](docs/e2e.md): the live Windows-to-Linux round trip.
- [The verification map](.cursor/skills/verify-gliff-win/features):
  user-facing features and the checks that exercise them.
- [KNOWN-ISSUES.md](KNOWN-ISSUES.md): what is off by default, not built, not
  tested, or still open.

## License

MIT, see [LICENSE](LICENSE), which names both copyright holders: Wynand
Theunissen for this project's changes and Kevin McConnell for upstream Gliff.
Parts of the code are derived from upstream Gliff, which is also MIT; see
[NOTICE](NOTICE). The application icon is the upstream Gliff icon
([assets/gliff.svg](assets/gliff.svg)), also MIT, Copyright (c) 2026 Kevin
McConnell. OpenH264 is compiled from source, so Cisco's binary patent
grant does not apply to it.
