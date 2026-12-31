# Known issues

What gliff-win does not do yet, what is off by default, what has not been
tested, and what is still open. Each item links to its issue or to the page
with the details. If you hit something that is not listed here, please open an
issue with a way to reproduce it.

## Choices per machine

These are built and can be switched per machine in the tab's *Connection
settings*. All are off by default except *GPU decode*, which is on, and
*Scale*, which defaults to *Auto*.

- **Scale** (for *Own screen*). Defaults to *Auto* (the Windows display scale);
  can be set per machine to `125%`, `160%`, or `200%` (`scale` in
  `[overrides."user@host"]`). Greyed out and ignored in *Mirror* mode. On a
  live Own screen tab a change applies at once with a Resize on the running
  session; a hidden tab takes it when next shown. *Show as*, *Sharp colour*
  and *GPU decode* still need a reconnect. See
  [docs/settings.md](docs/settings.md#scale).
- **Sharp colour.** Without it the client asks for a 4:2:0 stream, so coloured
  text is a little soft. A server that encodes on the CPU still sends 4:2:0
  unless it runs with `--full-chroma`; see
  [docs/settings.md](docs/settings.md#sharp-colour).
- **GPU decode** is on by default. Unticked, the client decodes H.264 on the
  CPU, and with *Sharp colour* it decodes two streams, so the decode work at
  least doubles. With it on, the decoder shares the presenter's Direct3D 11
  video device for zero-copy VRAM presentation (converting 4:2:0 and 4:4:4
  directly in HLSL), falling back to standalone copy-back GPU or CPU decode if
  needed; see [docs/settings.md](docs/settings.md#gpu-decode).
- **Send Win+L.** One switch for every machine, off by default. Without it
  Win+L locks Windows and `Ctrl+Alt+L` sends Super+L. With it on, Windows
  lock shortcuts are off while the window has the keyboard; see
  [docs/settings.md](docs/settings.md#send-winl).

## Not built yet

- **Sound.** No audio and no microphone. Gliff's protocol has none either.
- **System tray and start with Windows.**
- **A settings window.** The choices for one machine (Show as, Scale,
  Share clipboard, Sharp colour and GPU decode) and the global *Send Win+L*
  switch are in a tab's right-click menu. Everything else is a flag or a key
  in `config.toml`; see
  [docs/settings.md](docs/settings.md).
- **A light theme.** The tab strip and the failure panel are always dark.
  The native title bar and native popup and system menus follow Windows' app
  light or dark appearance, and do not paint over a contrast theme. See
  [Native caption](docs/windows-quirks.md#native-caption) and
  [Native popup and system menus](docs/windows-quirks.md#native-popup-and-system-menus).
- **Progress and Cancel for big pastes.** Progress is written to the log only.
- **Virtual files on the clipboard** (zip contents from Explorer, mail
  attachments), and streaming a big file without a spool folder. HTML and rich
  text are built but not proven on real machines. See
  [docs/clipboard.md](docs/clipboard.md#known-gaps).
- **Touch and pen input.**
- **An installer.** Releases are a zip of the programs, with no installer.
  Releases from 0.2.1 on are code-signed.
- **Automatic updates**
  ([#40](https://github.com/wynandt/gliff-win/issues/40)). Each new version
  is a zip on the Releases page. The client does not check for updates or
  install them.
- **Send the monitor refresh rate in Resize**
  ([#29](https://github.com/wynandt/gliff-win/issues/29)), after upstream
  [omacom/gliff#117](https://github.com/omacom/gliff/pull/117) merges.

## Not tested

The client has run on one Windows machine. Not tried yet
([details](docs/windows-quirks.md#not-tested-anywhere)):

- Windows 10, ARM, a Remote Desktop session.
- Sleep and resume. With *Send Win+L* on, this includes
  whether Windows locks on wake after a sleep that began while the window had
  the keyboard (the client clears the setting when told the computer is going
  to sleep).
- More than one monitor, monitors with different scales, or a scale change
  while the client runs.
- Keyboard layouts other than US and German, and any IME.
- Other GPUs and drivers, and `--adapter` beyond the default.
- *Sharp colour* on screen. On a Windows machine its decode was checked:
  the decode time, and GPU pictures against CPU pictures. The recombine and
  the shader are proved on the build machine only (a CPU model of the
  shader), not on a Windows screen.
- Third-party clipboard managers.
- With *Send Win+L* on (or `--super-l registry`, or
  `super_l = "registry"` in `config.toml`): whether
  the inactivity lock and a password-protected screen saver still lock Windows
  while the window has the keyboard. Until this is tested, do not rely on
  either to lock the machine while the window has the keyboard. The default
  (the switch off) changes no Windows setting.

## Open issues

- **A second launch may not bring a background window forward**
  ([#4](https://github.com/wynandt/gliff-win/issues/4), fixed in
  [#174](https://github.com/wynandt/gliff-win/pull/174); shipped in v0.8.0).
  After a hand-over the window re-checks focus and takes the keyboard grab
  when it is in front and has the keyboard. Windows can still refuse to
  bring forward a window that is visible behind another window; the second
  launch already grants the running process the right to set the foreground,
  and a minimized window is restored. Click the taskbar button if the window
  stays behind.
- **The keyboard hook could time out during a local chord**
  ([#5](https://github.com/wynandt/gliff-win/issues/5)). The hook sends a kept
  chord to Windows while it holds a lock, and Windows drops a hook that is too
  slow. Not seen yet; it needs a check under heavy load.
- **A lone Super key-up after a stall could open a launcher**
  ([#6](https://github.com/wynandt/gliff-win/issues/6), closed as not
  reproduced). When the client puts the keyboard hook back or re-syncs a
  private screen, it sends a key-up for every modifier you are not holding,
  Super included. Hyprland 0.56.2 ignores such a release. A desktop that acts
  on a lone Super release could open its launcher.
- **A delayed key release can cause runaway key repeats on `gliff-server`
  before v0.5.2**
  ([#152](https://github.com/wynandt/gliff-win/issues/152), fixed in
  [#153](https://github.com/wynandt/gliff-win/pull/153) and
  [#163](https://github.com/wynandt/gliff-win/pull/163); shipped in v0.7.0).
  A server that
  lists `client-repeat` (`gliff-server` v0.5.2 and later,
  [omacom/gliff#210](https://github.com/omacom/gliff/pull/210)) disables
  auto-repeat on its virtual keyboard, and Windows drives key repeat for
  held non-modifier, non-lock keys. Against an older server (v0.5.1 and
  earlier), the client drops repeated key-downs so the remote's own repeat
  is not doubled, and a delayed key-up can still trigger runaway repeats on
  the remote compositor.
- **Keypad keys can arrive as arrow keys on gliff-server before v0.5.0**
  ([#53](https://github.com/wynandt/gliff-win/issues/53), fixed in
  [#134](https://github.com/wynandt/gliff-win/pull/134); shipped in v0.6.0).
  A server that
  lists `lock-state` (gliff-server 0.5.0 and later) is told the Windows Caps
  Lock and Num Lock state when the session starts, when the window gains the
  keyboard, when that tab is shown, and when either lock changes. The lock
  keys stay on Windows, so the server is set to that state and is not
  toggled again by the key. A server that does not list `lock-state` is
  unchanged: the client still forwards the lock keys and does not send the
  state. With Num Lock on in Windows, keypad digits can reach that server as
  Home, End, arrows and Page keys. Reproduced on 18 November 2026 with stock
  gliff-server 0.4.3.
- **A refused clipboard read shows as a failed paste on gliff-server before
  v0.5.0**
  ([#28](https://github.com/wynandt/gliff-win/issues/28), closed with no
  client change: gliff-server v0.5.0 treats the abort as cancelled).
  Upstream merged
  [omacom/gliff#118](https://github.com/omacom/gliff/pull/118) without a
  reason field: `ClipboardAbort` is still only an id. This client's `refuse`
  already sends `Abort { id }`. On gliff-server v0.5.0 the pasting side's
  `Jobs::finish` (`gliff-transport`, `clipboard/progress.rs`) treats an abort
  that arrives before any bytes as cancelled, so it is never shown as an
  urgent failure, and that server is the fix for this issue. A server before
  v0.5.0 still shows the notification.
- **GPU decode could show a black or wrong-colour picture without falling
  back** ([#20](https://github.com/wynandt/gliff-win/issues/20)). Not seen on
  Windows. The client falls back to the CPU only when the GPU decoder reports
  an error. If the picture looks wrong, untick *GPU decode* and reconnect.
- **A fake right Shift with Num Lock on** has not been probed. Until it is, such
  a Shift is forwarded rather than dropped, so a real Shift is never lost; see
  [docs/windows-quirks.md](docs/windows-quirks.md#keyboard).
- **A touchpad scroll reaches the remote as a wheel scroll on gliff-server
  before v0.5.0.** It scrolls smoothly, but Hyprland's wheel binds can fire
  during it and applications add no kinetic scrolling. gliff-server v0.5.0
  sends the axis source after the axis (upstream pull request #141), so the
  same client scroll is a finger scroll there. See
  [docs/windows-quirks.md](docs/windows-quirks.md#pointer-and-dpi).
- **A click between the two halves of an AltGr press** carries a Ctrl; see
  [docs/windows-quirks.md](docs/windows-quirks.md#known-limitations).
- **`--output auto` can pick a leftover private screen** left by a server that
  was killed. Name the display with `--output NAME`; see
  [docs/settings.md](docs/settings.md#which-remote-screen-the-window-shows).
- **After the remote compositor reloads**, a private (headless) screen can
  stop updating until the client re-syncs it; see
  [docs/windows-quirks.md](docs/windows-quirks.md#the-remote-compositor-reloads).
- **A spool folder of a client that crashed** stays until the next client
  starts; see [docs/clipboard.md](docs/clipboard.md#known-gaps).
- **The release chord cannot be turned off.** `--release-chord none` is refused
  at start.

gliff-win needs `gliff-server` 0.4.1 or later on the remote machine.
