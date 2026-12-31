# Windows quirks

What Windows does that the client has to work around, and where each workaround
lives. Each entry says what Windows does, what the code does about it, and
where it has been tried. Known limits and open issues are in
[KNOWN-ISSUES.md](../KNOWN-ISSUES.md).

Read [Tested where](#tested-where) first: the client has run on one Windows
machine, and most entries below are true of that machine until someone shows
otherwise.

## Tested where

- **Windows:** one Windows 11 machine with one high-resolution display, at 200%
  scale for most runs and 150% for one. No other Windows version, no second
  display, no touch, pen or IME.
- **Remote machine:** one Hyprland machine. The final run used `gliff-server`
  0.4.1-1; the first full run used v0.4.0 with the Vulkan Video encoding fix
  applied (the exact build was not recorded).
- **Keyboard layouts:** US and German.
- **Results:** summarised in the table below. The raw logs are not part of
  this repository.

| Check | Result |
|---|---|
| `gwin-verify keys` | 40/40 on the first full run; 40/41 on the final build, whose one extra case failed from a test-order bug in the check, fixed with a replay test; the release group then passed 3/3 |
| `gwin-verify pointer` at 200% | 20/20, twice |
| `gwin-verify pointer` at 150% | 19/20 on the first run (all 9 clicks passed, one wheel notch dropped); 20/20 on the final build |
| `gwin-verify keys --only lock` (Super+L) | 9/9 (an earlier attempt was 8/9 from a human timing slip) |
| `gwin-verify keys --only manual` | 8/8 |
| Clipboard (text, images, files, both ways) | text, image and files passed on the second run (the first run failed files on a colon in a name, fixed); html and rtf have no gate case yet; see [clipboard.md](clipboard.md#hardware-gate) |

## Not tested anywhere

- Windows 10. It has not run there.
- More than one monitor, monitors with different scales, and a scale change
  while the client runs (planned).
- Touch, pen, an IME, sleep and resume, a Remote Desktop session, ARM.
- Keyboard layouts other than US and German. The layout table has about 25
  rows and is checked against xkeyboard-config, but only two layouts were typed
  on real hardware.
- Any other GPU or driver. The video path is CPU decode (or GPU decode when
  a machine's choice is on) and a D3D11 present, and the adapter choice (`--adapter`) is untested beyond the default.
- Third-party clipboard managers.
- The native caption colours (light, dark, contrast, and live theme switches).
  The choice and wiring are unit-tested; the caption pixels are not. See
  [Native caption](#native-caption).
- Contrast-theme colours on native popup and system menus. Dark-mode menus
  and a live light/dark switch were checked on one Windows 11 machine; see
  [Native popup and system menus](#native-popup-and-system-menus).

## Windows versions

- **A low-level hook gets at most 1000 ms.** `LowLevelHooksTimeout` is capped at
  1000 ms from Windows 10 1709. A hook that is slower is removed without notice.
  The client runs the hook on its own thread, does as little as possible there,
  and detects a silent removal: a key that arrives as a window message instead
  is forwarded and the hook is reinstalled (`hook_reinstalls` and `legacy_keys`
  in the stats file). `gwin-verify keys` has a check that stalls the hook for
  2.5 s on purpose; it reports "inconclusive", not a pass, when Windows did not
  drop the hook that time.
- **A callback Windows gave up on still finishes.** When the hook's time is up,
  Windows sends the key on to the window, but the callback goes on and hands
  the key over later as if nothing happened. By then the window has sent that
  key to the remote machine, and maybe its Up too, so a Down sent again would
  be held there for good. The ledger notes the time of every key message the
  window took, and the hook drops an event the window already took: that same
  event, or an older one of the same key. An event from the same millisecond
  that is the other press (the Up after the window's Down) is not dropped.
- **Keys that go down while no hook is looking.** For the moment between the
  removal and the new hook, Windows sees every key itself. A key that went down
  then has its Down counted by Windows, and if the new hook swallowed its Up,
  Windows would keep it down for good: a Win or Ctrl that never comes up turns
  the next plain key into a shortcut. The client therefore keeps a ledger of
  each key: whether Windows saw its Down, and whether the remote machine did
  (`key_ledger`). The ledger outlives the hook. The new hook starts from the keys
  Windows holds down, so an Up of a key Windows saw go down goes to Windows (and
  to the remote machine as well when it saw the Down), and the release chord
  works even if Ctrl and Alt went down in the gap. A key the hook lets through
  because no session is there, or because the session could not take it, is
  recorded the same way. When the grab ends, the hook asks the session to let go
  of every key it still holds. A key message names the generic Shift, Ctrl or
  Alt, the hook the left or right one, so the ledger files a message's key
  under the left or right key first: otherwise the Up the hook sees later
  finds no Down, and Windows keeps that Ctrl down. At a reinstall the client
  tells the remote that Win, Ctrl, Alt and Shift are up, except the keys the
  hook saw the user press and not let go of, and the session forgets any of
  them it still counted as down: a key whose Up no hook and no window saw
  (Windows took it for a shortcut, say) would otherwise stay down on the
  remote until that key is pressed again. It presses
  an Up on Windows only for a modifier Windows counts as down although the hook
  saw it come up. It presses no Up for a key the hook never saw move: Windows
  cannot tell a key that is held from one that is stuck, and a release would
  cut a chord the person is still holding. At the end of a grab, and in the
  sweep after a return from the lock screen or a secure prompt, the client lets
  go of every modifier Windows counts as down except one the hook saw go down
  and not come up, so a Ctrl+click or Shift+click on the window you switch to is
  not cut: the person's own Up reaches Windows. A modifier whose Down the hook
  never saw is still released at a grab end. With no grab there is no hook, so
  when a hook comes back after that, the client forgets what the old one saw:
  a key it saw go down may have come up unseen. When the client exits it lets
  go of every modifier Windows counts as down, held or not.
- **What counts as a silent hook.** A key message that reaches the window
  while the window grabs and the hook is also in grab mode, and that the hook
  did not note passing. A key the hook passes after the release chord, or with no
  session to send it to, is not a sign of a silent hook.
- **The log holds no keystrokes.** The line written when the hook was lost
  says how many keys were down and which of Win, Ctrl, Alt and Shift were among
  them, in that fixed order, and whether the key message that showed the
  silent hook was a Win, Ctrl, Alt or Shift key going down or up. It never
  names another key: every other key reads `another key`. A test checks that
  no other key can change that line.
- **Why the hook looked silent.** The same line adds facts that tell the causes
  apart, none of them a key:

  ```text
  keyboard hook silent: key sent from the window (1 so far), hook installed again; the key: another key Down; 0 keys down; message extra info: none; hook calls 12, last 85 us, slowest 310 us, last ran 412 ms ago, injected keys seen 0; hook noted this key within 5 s: no
  ```

  - `the key`: the key message the window got, as its modifier group (Win,
    Ctrl, Alt, Shift) or `another key`, and `Down` or `Up`.
  - `message extra info`: `set` when the key message carried extra info. A
    program that sends keys (an on-screen keyboard or an input method) usually
    sets it; a keyboard does not. Windows tells a window nothing more about
    where a key came from.
  - `hook calls` is the number of callbacks since the hook was installed, with
    how long the last and the slowest took in microseconds and how long ago
    the last one ended. A slowest time near the Windows limit (300 ms by
    default), or a long time since the last call, points at a hook that was
    slow or dropped. The line says `hook never called since installed` when no
    key reached it.
  - `injected keys seen` counts keys the hook saw flagged as sent by another
    program.
  - `hook noted this key within 5 s`: whether the hook had noted passing a key
    of the same kind (left and right Ctrl count as one) within 5 seconds
    either way. `yes` means the key's time did not match its note; `no` means
    the hook never handled it.
- **OpenSSH.** The client needs the OpenSSH client (`ssh.exe`). It starts
  `%SystemRoot%\System32\OpenSSH\ssh.exe` by full path. Only when that file
  does not exist does it fall back to the bare name `ssh.exe`, which Windows
  looks up in the client's own folder first. `--ssh PATH`, or `ssh` in
  the `[settings]` table of `config.toml`, names another one, and it always
  wins. The OpenSSH client that ships with Windows 11 does not offer a
  post-quantum key exchange. To use a newer `ssh.exe`, see
  [Use a post-quantum SSH key exchange](post-quantum-ssh.md).
- **Programs and DLLs the client starts.** The Open action on a file, folder or
  web address starts `%SystemRoot%\explorer.exe` by full path. The client
  is linked with `/DEPENDENTLOADFLAG:0x800` (`LOAD_LIBRARY_SEARCH_SYSTEM32`),
  so the DLLs it imports, and any it loads by name without a path, come from
  the system folder, not from the client's folder or the current folder.
  The client imports the Visual C++ runtime (`VCRUNTIME140.dll`), so that
  runtime must be installed in the system folder; a copy placed next to the
  client is not used.
- **What Windows' ssh says when a connection fails.** The failure classes in
  `connect/diag.rs` were first made from OpenSSH on Linux. The same cases were
  then captured from OpenSSH for Windows 9.5p2 (`ssh.exe` from Windows itself),
  and live in `crates/gliff-windows/tests/ssh_corpus/windows-openssh-9.5p2/`;
  `scripts/capture-ssh-corpus-windows.ps1` makes them again. Only the cases that
  need no server could be captured that way. An unknown or changed host key, a
  refused key and a missing server program have no Windows capture yet. The
  differences:

  | Case | Linux (OpenSSH 10.0p2) | Windows (OpenSSH for Windows 9.5p2) |
  |---|---|---|
  | Nothing listening, `ConnectTimeout` set (the client always sets it) | `ssh: connect to host H port P: Connection refused` | `banner exchange: Connection to UNKNOWN port -1: Connection refused` (no host or port) |
  | Nothing listening, no `ConnectTimeout` | as above | `ssh: connect to host H port P: Connection refused` |
  | Name not found | `ssh: Could not resolve hostname H: Name or service not known` | `ssh: Could not resolve hostname H: No such host is known. ` (trailing space) |
  | No answer | `ssh: connect to host H port 22: Connection timed out` | the same |
  | Address with no route (IPv6) | `Network is unreachable` | `ssh: connect to host H port 22: Unknown error`, so the client reads an `Unknown error` on a failed connect as unreachable |
  | Closed after connecting | `kex_exchange_identification: read: Connection reset by peer`, then `Connection reset by H port P` | `kex_exchange_identification: read: Connection reset` (no "by peer"), then the same last line |
  | Config file ssh cannot parse | `PATH: line N: Bad configuration option: X` | the same, with every backslash of PATH doubled |

  ssh ends its own messages with CRLF on both systems, so the classifier reads
  lines with `str::lines`, which drops the CR. A message to the person never
  holds a CR or a path.

## Keyboard

- **Only a low-level keyboard hook can swallow Win chords and Alt+Tab.** Raw
  Input cannot. The hook sees the scan code, the extended flag, the injected
  flag and the time, before Windows updates its key state.
- **Not blockable: Ctrl+Alt+Del, and the secure desktop.** A UAC prompt or Ctrl+Alt+Del
  switches to the secure desktop, where the hook sees nothing, so a key released
  there is never seen as released. While grabbed, the client polls the input
  desktop every 250 ms; when it is not the default one, the client ungrabs and
  sends a release for every held key to the remote machine. An elevated window
  that has focus blocks input to the client (UIPI).
- **A window can take the foreground without telling the grabbing window.**
  The grab follows the `WM_SETFOCUS` and `WM_KILLFOCUS` messages. A full-screen
  game that starts while the client launches took the foreground and the client
  saw no `WM_KILLFOCUS`: the hook went on swallowing every key and sending it to
  the remote machine, and the game got none, until Ctrl+Alt+Del dropped the grab
  (about 74 s in the log). So, with `--grab-follows focus`, while the keyboard
  is grabbed the client asks `GetForegroundWindow` about once a second. A
  window of its own process counts as the client's (its menus, tooltips, the
  address bar and dialogs); no window at all, or one that cannot be read, counts
  as no evidence. Two looks in a row at another program's window are taken as a
  lost focus, and the grab ends by the normal path (held keys are released on
  both machines). One log line says so; it names no key. If the foreground comes
  back to the client without a focus message, the same look takes the focus
  back. `--grab-follows hover` is not checked: there the keyboard follows the
  pointer, not the foreground. The check was not run against a real game: that
  needs a live test.
- **A second launch can restore the window without the grab seeing focus.**
  The running client handles the hand-over (`WM_COPYDATA`) while it holds the
  window state. Restore (`ShowWindow`) and `SetForegroundWindow` send
  `WM_SETFOCUS` on that same call, and a focus message that finds the state
  borrowed used to be dropped. The window could then be in front with the
  hook still in `SuperLOnly` and `focused=false`, until a click away and
  back. The window procedure now keeps `WM_SETFOCUS` and `WM_KILLFOCUS` that
  arrive while the state is borrowed, and after the hand-over the window
  asks `GetForegroundWindow` and `GetFocus` and takes the grab when this
  window is in front and has the keyboard. The once-a-second foreground
  check does not cover this: it only runs while the keyboard is already
  grabbed. The second launch already calls `AllowSetForegroundWindow` for
  the running process, which is the documented hand-off. Windows can still
  refuse `SetForegroundWindow` when the window is visible behind another
  window; restoring a minimized window is a separate path and does bring it
  forward. That refusal is left as Windows foreground policy.
- **Caps Lock and Num Lock follow Windows when the server lists `lock-state`.**
  gliff-server 0.5.0 and later advertise that feature
  ([omacom/gliff#143](https://github.com/omacom/gliff/pull/143)). The client
  reads the Windows toggle state (`GetKeyState` on `VK_CAPITAL` and
  `VK_NUMLOCK`) and sends `ClientMsg::Locks` when the session starts, when
  the window gains the keyboard, when that tab is shown, and when either
  lock key is pressed while the window has the keyboard. The hook lets those
  two keys through to Windows, so the toggle and the keyboard light change
  locally, and it does not forward the key. The server sets its locks to the
  values in the message. A press that started before the session had agreed
  the feature still keeps Windows from seeing the key-up: the hook had
  swallowed the key-down, so the key-up is swallowed too. Keys are not sent
  before HelloAck, and once the feature is agreed a lock key is not sent, so
  that press toggles neither side. A server that does not list the
  feature is unchanged. The hook swallows the lock keys and forwards them,
  Windows does not toggle, and with Num Lock on locally the keypad can
  arrive as arrow and navigation keys
  ([KNOWN-ISSUES.md](../KNOWN-ISSUES.md)).
- **Windows drives key repeat when the server lists `client-repeat`.**
  `gliff-server` v0.5.2 and later advertise `client-repeat`
  ([omacom/gliff#210](https://github.com/omacom/gliff/pull/210)). The client
  advertises `client-repeat` in `Hello`. When the server's `HelloAck` also
  lists `client-repeat`,
  the server disables remote virtual-keyboard repeat so a delayed key-up
  cannot cause runaway repeats, and the client forwards Windows auto-repeat
  key-downs (`WM_KEYDOWN` and `WM_SYSKEYDOWN`) for already-held non-modifier,
  non-lock keys as repeated `ClientMsg::Key { pressed: true }` messages while
  keeping the held-key set unchanged, so repeat delay and rate follow Windows
  settings. Modifiers and lock keys still suppress repeated key-downs because
  Windows fires typematic repeats for held modifiers too, which would bounce
  the modifier on the remote keyboard. Keys held before `HelloAck` are
  suppressed until released so they cannot start repeating mid-hold on the
  remote. A single key-up (or focus-loss / release-all cleanup) ends the hold.
  When connected to an older server whose `HelloAck` omits `client-repeat`,
  repeated key-downs for already-held keys are dropped so the remote's own
  repeat is not doubled.
- **Pause and NumLock share scan code 0x45.** Windows sets the extended flag
  (`LLKHF_EXTENDED` in the hook and bit 24 of `lParam` in key messages) on
  `VK_NUMLOCK` and clears it on `VK_PAUSE`, while a catch-all on 0x45 would
  swallow `E0 45` (the `KEY_SHOP` key). `keymap::evdev` maps `VK_NUMLOCK` on
  scan `0x45` to `Evdev::NUM_LOCK` with or without `Prefix::E0`, and maps
  `VK_PAUSE` on unextended `0x45` to `Evdev::PAUSE`, while other virtual keys
  on `E0 45` remain `KEY_SHOP`.
- **Right Shift is an extended key.** A probe of the keyboard hook on a built-in keyboard (Num Lock off)
  measured the real keys:

  | Key | `vkCode` | `scanCode` | extended flag | injected |
  |---|---|---|---|---|
  | Left Shift | 0xA0 | 0x2A | no | no |
  | Right Shift | 0xA1 | 0x36 | **yes** | no |
  | Up | 0x26 | 0x48 | yes | no |
  | Delete | 0x2E | 0x53 | yes | no |

  A real right Shift therefore arrives as E0 36 and goes to the remote machine as
  `KEY_RIGHTSHIFT` (54). The old PS/2 fake right Shift is also E0 36, so scan
  code and extended flag alone can not tell a fake from a real one. What the
  client relies on is that Windows tags the fake shifts it makes: when
  Num Lock is on, Windows inserts a Shift-up before a dual-state keypad key and a
  Shift-down after it, and those events carry the "simulated" bit (0x200) in
  `scanCode`: 0x22A for the left Shift and 0x236 for the right one. The client drops
  every key whose scan code is above one byte (the one-byte conversion in
  `keymap::evdev`, which was there before right Shift was forwarded), so the
  tagged fake shifts never reach the remote machine. E0 2A is also dropped (a real left Shift is never
  extended). The fake-shift rule is documented behaviour that AutoHotkey relies on
  (`SC_FAKE_LSHIFT` 0x22A, `SC_FAKE_RSHIFT` 0x236), not something measured on
  this keyboard: the probe ran with Num Lock off, where Windows makes no fake
  shifts, and no Shift event appeared around Shift+Up. A probe with Num Lock on
  is still open (see [KNOWN-ISSUES.md](../KNOWN-ISSUES.md)). Until it runs, a fake right
  Shift that is E0 36 without the simulated bit would be forwarded as a Shift,
  never dropped, so a real right Shift can not be lost. The cost would be
  Shift going up and down around the extended key (no key stays stuck: the
  Up and the Down are both sent, and the grab end lets go of what was sent). The fallback for a silent hook (key
  messages, which carry only the low byte of the scan code) can not see the
  simulated bit.
- **AltGr.** AltGr arrives as a left Ctrl (scan
  0x1D, not extended) and a right Alt (E0 38) with the same `time`. The client
  holds a left Ctrl for up to 10 ms and drops it, with its key-up, if the right Alt
  follows in that time; otherwise it forwards the Ctrl late. A
  click or a wheel step releases a waiting Ctrl at once, so a real Ctrl+click
  keeps its order.
- **Other set-1 quirks the table absorbs:** PrtSc arrives as E0 37, Ctrl+Break as
  E0 46, and injected virtual-key-only events carry scan 0.
- **Injected keys.** Password-manager auto-type arrives as injected keys. They are
  forwarded by default (`--injected-keys local` leaves them to Windows).
- **The release chord is Ctrl+Alt+Home.** On a compact keyboard, Home is often
  Fn+Left, which sends an extended Home and works. A keypad 7 key, even one
  with Home printed on it, sends scan code 0x47 with no extended prefix and the
  client reads it as keypad 7, so it does not release (tested by hand). On a layout with
  AltGr, release with the left Alt, not AltGr. `--release-chord` takes another
  chord, for example `shift+esc`.
- **Win+Shift+S stays on Windows.** See [Local chords](#local-chords).

### Win+L and the lock setting

Windows handles Win+L before any hook, so the hook never sees it while locking
is enabled. The only route without admin rights is to switch locking off per
user: `HKCU\Software\Microsoft\Windows\CurrentVersion\Policies\System\DisableLockWorkstation`
set to 1. Then the hook sees the `L`, and every other way to lock (the Start
menu, the Ctrl+Alt+Del screen, `LockWorkStation()`) stops too.

The client sets the value only while the window has the keyboard (it is
focused, or with `--grab-follows hover` the pointer has grabbed it), and only
while *Send Win+L* is on (or with `--super-l registry`, below). A pointer
resting on a window that does not have the keyboard never sets it. The value goes back 300 ms after the window loses
the keyboard (so a quick focus flicker does not write the registry twice), and
at once when the switch is turned off, the window shows no tab, or the
computer goes to sleep. A Win tap that the swallowed
`L` would leave behind is masked with a tagged tap of the unassigned `VK_E8`, so
Start does not open.

With the value set, Windows still takes Win as down for its own Win+L
handling before the low-level hook runs, and only an Up that reaches Windows
takes it back. `GetAsyncKeyState` is updated after the hook, so it never shows
a key the hook swallowed: a Win whose Down and Up the grab sent to the remote
reads as up there, while Windows acts as if Win were held (`F` opens Feedback
Hub, `D` shows the desktop) until a Win key is pressed again. So the hook
records each Win key whose Down or Up it swallowed (`win_owed`), and when it
swallows a Win Up it sends Windows a tagged `VK_E8` tap and that Win key's Up
at once, ahead of the remote's copy of the key. The grab end, a hook
reinstall and the exit release an owed Win key the user no longer holds too,
whatever `GetAsyncKeyState` says. An Up for a key that is already up does
nothing, and the mask keeps Start shut. The `Windows: … keys down` part of
the reinstall log line is `GetAsyncKeyState`, and the next part,
`Win Up kept from Windows`, names the Win keys still owed. The helper process
cannot see what is owed, so after a kill a Win key can still need one press.
Every way the value could be left on has a way back:

- a marker `HKCU\Software\gliff-windows\LockPolicy`, written before the value,
  keeps the prior state (absent, or its exact value) and the owner process;
- the exit paths (drop guard, a panic on the window thread, `WM_DESTROY`,
  `WM_ENDSESSION`, a console control handler) restore it;
- a helper process (`gliff-windows.exe --lock-watchdog`) restores it if the client is
  killed, and also releases any Shift, Ctrl, Alt or Win key that Windows still
  counts as down;
- on start, a marker whose owner is gone is restored and removed, in every
  `--super-l` mode and whatever the switches say. So a crash, or a kill that
  takes the helper too (ending the whole process tree), leaves the setting on
  only until the next start or `--restore-lock-policy`;
- a marker whose owner is still running is left alone. While this window wants
  locking off (it has the keyboard and the switch is on), it looks again, at
  most once a second, and takes the setting once that window has gone. The
  menu message then goes away by itself. A registry error leaves the route off
  for this window until restart;
- a value that was already 1 with no marker of ours is not ours and is never
  cleared;
- `gliff-windows.exe --restore-lock-policy` does the same by hand.

The client and its helper take one mutex, `Local\gliff-windows-lock-policy`,
around each look at the setting and the writes that follow it, so the two
cannot interleave. The wait is 2 seconds. When that wait runs out, the look
goes ahead without the mutex, so a holder that never lets go cannot block a
restore. When the mutex cannot be created, or the wait fails, that look is
not done: the error is returned, nothing is read or written, and the caller
does not treat the look as a success. A turn-on that fails this way leaves
the registry route off for this window until restart (the menu says the
registry refused it, and the log has the error). A restore that fails this
way keeps the marker and tries again.

The helper is the same program, with no console window, and with
`CREATE_BREAKAWAY_FROM_JOB` so it sits outside the client's job when that job
allows a child to leave. When the job refuses that flag, CreateProcess returns
error 5 (`ERROR_ACCESS_DENIED`) and the helper is started again without the
flag, inside the job. If that second start fails, its error is the one
returned. Any other failure to start is returned as that first error and is
not started again. The log says the helper did not start, and the lock setting
stays off.

By default *Send Win+L* is off and `--super-l` is `chord`, so the client
does not change the setting (it only repairs a dead client's leftover,
above): Win+L locks
Windows as usual, even while the window has the keyboard, and Ctrl+Alt+L
(`--super-l-chord` changes the chord) sends Super+L to the remote machine. The
client first releases the modifiers the remote machine holds, including Ctrl
and Alt, then sends Super down, L down, L up and Super up, and presses the
modifiers again. On a tiling window manager such as Hyprland, Super+L is a
focus binding, not a lock, so on the remote machine the chord moves focus.
`--super-l off` forwards nothing.

**Send Win+L** is the opt-in, one switch for every machine. Right-click a
tab, open *Connection settings* and tick it. It is off by default, saved as
`super_l = "registry"` in `[settings]`, and applies at once, with no
reconnect. While the window has the keyboard, Windows locking is switched
off for your user. That covers Win+L, the Lock entry on the Ctrl+Alt+Del
screen and the Lock entry in the Start menu. Win+L then goes to the remote
machine, and with no live session (a failed tab) it does nothing at all.
Whether the inactivity lock and the password-protected screen saver still
work during that time has not been tested on Windows (see
[KNOWN-ISSUES.md](../KNOWN-ISSUES.md)). Until that is settled, do not rely
on either to lock a machine whose window has the keyboard.

An older file may still have `send_win_l` under `[overrides."user@host"]`.
Those leftovers still load and still decide for that machine. The first use
of the menu switch (or the rescue box's **Enable**) writes `super_l`,
clears every leftover, and applies the new value to every machine.

If Win+L locks Windows while the window held the keyboard and *Send Win+L*
is off, a one-time box appears in the centre of the picture after unlock.
**Enable** turns the switch on. **Keep Ctrl+Alt+L** dismisses the box for
good (`win_l_prompt_dismissed = true`).

`--super-l registry` on the command line turns the switch on for every
machine, and `--super-l chord` or `--super-l off` turns it off for every
machine; either flag greys the switch in the menu, with the reason under
it.

`gwin-verify` starts its other checks with `--super-l chord`, so only the lock
step (which starts the client with `--super-l registry`, the same route as the
switch) writes the setting, and it should only be run by the person at the
machine. An injected Win+L does not lock, so only a real key tests it.

### Layouts

The client reads the active layout with `GetKeyboardLayoutNameW` (a KLID such as
`00000407`) and sends an XKB keymap built from it: an exact table first, then
the language's default, then `us` with a warning in the log. The layout is
per thread, so the client re-reads it on `WM_INPUTLANGCHANGE` and `WM_SETFOCUS`
and sends a new keymap when the text changes. While grabbed, the layout hotkeys
(Win+Space, Alt+Shift, Ctrl+Shift) go to the remote machine like any key, so the
Windows layout cannot change then. A Windows IME is switched off for the window;
the remote machine composes from raw keys.

The keymap decides what a focused remote program types, not which Hyprland bind
fires: with `input:resolve_binds_by_sym` off (the default), a bind follows the
key's place under the remote machine's own layout. The first hardware run showed
it: a German keymap was sent and the bind for the US `Y` still fired where `Z`
was expected. `gwin-verify keys` therefore reads the typed keysym, not a bind.

### Local chords

A grab sends every key to the remote machine, so Win+Shift+S would never reach
Windows. The hook keeps a list of local chords (`--local-chords`, default
`win+shift+s`). When the last key of one goes down with exactly its modifiers
held, the client tells the remote machine to release everything and replays the
chord to Windows, which never saw the modifiers go down. The remote machine sees
Win and Shift go down and come up for a moment. The replay is covered by host
tests and the build, and it worked in the clipboard hand test (the snip was taken
on Windows and pasted on Linux). See
[clipboard.md](clipboard.md#pictures-and-snips) for the clipboard side.

## Pointer and DPI

- **The window asks to be per-monitor DPI aware (v2)** before any window
  exists, so sizes are in physical pixels and the protocol scale is
  `dpi / 96` when Windows accepts the request. The executable has no
  manifest that would already have set that. A failed
  `SetProcessDpiAwarenessContext` is one client-log line after the log
  opens: `dpi awareness: SetProcessDpiAwarenessContext failed:` and the
  error text. The client still starts, and that failure is not treated as
  success. A successful call writes nothing. Mouse positions are client
  pixels and become remote pixels through the layout.
- **A resize waits for the size to hold.** `ResizeGate` sends 200 ms after the size
  stops changing, at once when a drag ends, and after `WM_DPICHANGED` once the
  window takes the suggested rectangle. Sizes are rounded down to even and are never under 64.
- **Leaving the window sends no more moves.** The client asks for `TME_LEAVE` and
  holds the capture on a button down, so a drag outside the window keeps going.
- **A touchpad scrolls smoothly.** A notch is 120; a precision touchpad sends
  many smaller deltas through the same wheel messages. A delta of whole notches
  goes out as wheel steps, any other as a smooth scroll that ends 150 ms after
  the last message. Windows already adds the touchpad's inertia, so the remote
  sees it as more smooth deltas.

  The client marks the smooth scroll as a finger scroll (`discrete` empty).
  gliff-server v0.5.0 sends the axis source after the axis
  (`crates/hypr-input/src/thread.rs`, the `InputCmd::Axis` arm; upstream
  pull request #141). Hyprland's virtual pointer starts a new axis event,
  whose source is the wheel, on every axis request
  (`src/protocols/VirtualPointer.cpp`, `setAxis`), and writes a later source
  into the event of the last axis named. With the source after the axis, a
  smooth delta is a finger scroll: wheel binds do not fire for it, and an
  application can add its own kinetic scrolling.

  A gliff-server before v0.5.0 sends the source first, so each smooth delta
  reaches the remote as a wheel event with no step. Hyprland makes up a
  high-resolution wheel value for it (8 per pixel), and applications that read
  that value scroll smoothly. Hyprland's wheel binds (`mouse_up`, `mouse_down`
  and so on) can fire during a touchpad scroll, at most once per
  `binds:scroll_event_delay`, and applications see no finger scroll, so they
  add no kinetic scrolling of their own. The upstream Linux client sends its
  touchpad the same way, so it has the same split: a finger scroll on
  gliff-server v0.5.0, and the wheel behaviour on an earlier server.
- **Thumb buttons** are `XBUTTON1` (back) and `XBUTTON2` (forward). They are sent
  as `BTN_SIDE` and `BTN_EXTRA`, the codes the pinned server uses, with the
  default `--side-buttons upstream` and with `linux-mouse` alike.
- Tested at 200% and 150% only. A scale change while the client runs has not been
  tried.
- **With Own screen, the remote scale defaults to the Windows scale (`Auto`)
  and can be set per machine to `125%`, `160%`, or `200%`.** A Scale pick on
  a live Own screen tab applies at once with a Resize on the running session;
  a hidden tab takes it when next shown.
  See [docs/settings.md](settings.md#scale). Changing the scale of the private
  screen in the remote desktop's own display settings is still not supported;
  see [The remote compositor reloads](#the-remote-compositor-reloads).

## Clipboard

The details are in [clipboard.md](clipboard.md). The parts that are Windows
behaviour:

- **Delayed rendering.** `SetClipboardData(format, NULL)` promises a format.
  `WM_RENDERFORMAT` arrives when something pastes, and the owner must answer
  without opening the clipboard, because the requester holds it open.
  `WM_RENDERALLFORMATS` arrives when the owner exits. The client runs its
  clipboard window on its own thread, so a render that waits for the network
  blocks that thread and the program that asked, not the picture. A tab
  switch fills those promises first: the owner is fetched once, the bodies
  are written with the clipboard open, and only then is the copy offered.
- **Change notification** comes from `AddClipboardFormatListener` on a
  message-only window.
- **Synthesized formats.** Windows makes `CF_TEXT` from `CF_UNICODETEXT`, and
  the DIB variants and `CF_BITMAP` from each other. A snip is `CF_DIB` alone,
  so the client reads `CF_DIBV5` or `CF_DIB` (a registered `PNG` is preferred when
  there is one). In the other direction it sets `PNG` and `CF_DIBV5`, and Windows
  adds `CF_DIB` and `CF_BITMAP`.
- **History and cloud sync read every format at copy time.** That would force a
  whole remote copy, up to 4 GiB for files, so remote copies carry the three
  privacy marks (`CanIncludeInClipboardHistory` 0, `CanUploadToCloudClipboard` 0,
  `ExcludeClipboardContentFromMonitorProcessing`) unless `--clipboard-history`.
  A local copy that carries one of those marks (a password manager sets
  them) is sent as an empty offer.
- **File names Windows refuses.** The spool lives in
  `%LOCALAPPDATA%\gliff-windows\clipboard`. `<>:"\|?*` and control characters
  become `_`, a trailing dot or space is removed, device names (`CON`, `NUL`,
  `COM1` and so on) get a `_` in front, and names that collide in case get a
  number. Path parts over 255 UTF-16
  units are shortened and the `\\?\` prefix is used from 240 characters; a
  path below the top level over 259 characters is spooled but only opened by
  programs that support long paths.
- **Explorer trims a leading space** from a folder name when it pastes; the
  client does not rename such a name. A pasted dot-file does not get the
  hidden attribute; the client does not set it.
- **Explorer's cut is a copy.** The source is never removed.
- **Virtual files** (files inside an archive Explorer shows as a folder, a mail
  attachment, a browser download) are not on the clipboard as paths and need OLE; they are
  not built.

## Video

- **Decode is on the GPU by default.** The Windows H.264 decoder decodes on the
  GPU and falls back to OpenH264 on the CPU on its own; a D3D11 shader converts
  to RGB. H.264 levels up to 5.2 decode; a level above that makes
  every access unit fail, and `gwin-verify` reads the SPS to say so.
- **The swap chain is flip-model,** two buffers, with `Present(1, 0)`; a lost device
  makes a new presenter on the same window.
- **An adapter's outputs end on `DXGI_ERROR_NOT_FOUND`.** `EnumOutputs`
  returns that code (`0x887A0002`) when the index is past the last output.
  Any other failure is not the end of the list. The client returns it, so
  Direct3D setup fails, instead of treating the adapter as if it had no
  further outputs. With `--adapter monitor` the client then does not move
  on to another GPU. `drives_monitor` in the stats file is false only when
  the list ended with no output on the window's monitor.
- **GPU decode is a choice per machine, on by default.** It uses the Windows H.264 decoder
  (Media Foundation) with D3D11 video and falls back to OpenH264 on its own. Untick it for a machine to decode on the
  CPU; see [settings.md](settings.md#gpu-decode).

### Measured on the Windows machine

Three runs on the Windows 11 machine, with one high-DPI laptop screen at 200%,
against a real `gliff-server` on the remote machine over a LAN. The result files
are not part of this repository, and the exact build of the client that ran is
not recorded. The CPU and GPU of the machine are not recorded either.

**Decode of a 3840x2400 clip.** `gwin-verify decode --kill-rule`
with libx264 High level 5.2 clips of a synthetic desktop, 300 frames each, 0 errors. The
limit is p95 at most 33.3 ms (30 fps):

| Size | p50 ms | p95 ms | max ms | decode fps |
|---|---|---|---|---|
| 1920x1080 | 4.33 | 6.53 | 35.23 | 196.0 |
| 2560x1440 | 7.32 | 11.24 | 46.14 | 116.9 |
| 3840x2400 | 18.42 | 31.09 | 92.36 | 45.5 |

The margin at 3840x2400 is 2.2 ms of p95, which is thin. The first access unit
(the IDR) is slow and sits above p95, and a short clip makes p95 worse.

**A real 30-second stream at 3840x2400.**
`gwin-verify stream --host <target> --size 3840x2400 --seconds 30`, second run.
The first run failed on its placement probe and on the fps rule (29.03 fps against
30.0); run 2 compares with 0.95 of the cap, and this is run 2. The server capped at
30 fps; H.264 High level 5.2:

| Measure | Value |
|---|---|
| Frames in the 30 s window | 870 pictures, 0 missing, 0 decode errors |
| Rate | 29.0 fps against a cap of 30 (the check passes at 0.95 of the cap) |
| Decode | p50 5.69 ms, p95 7.17 ms, max 16.18 ms |
| Longest gap, stalls | 43.39 ms, 0 stalls |
| Over the whole run | 1022 frames read, 1022 acks |
| Pattern check | 32 of 32 cells matched, mean error 0.69 (limit 40) |

The stream decodes in a third of the time of the clip because it is a different
picture; these two numbers are not comparable, and this page does not say why.

**The window: present.**
`gwin-verify present --host <target> --client .\gliff-windows.exe --seconds 20`, second run, 3840x2400
at 200%, flip-model swap chain, 2 buffers, no tearing, `Present(1, 0)`, frame latency 1. The
source was the 60 fps moving pattern; the server cap was 60:

| Stage | Measured | Presented / decoded | Dropped in the slot | Presented fps | Latency p50 / p95 / max | Longest gap |
|---|---|---|---|---|---|---|
| Windowed, 2560x1600 | 20.95 s | 1175 / 1187 | 12 | 56.08 | 0.5 / 1.0 / 10.05 ms | 200 ms |
| Full screen, 3840x2400 | 21.33 s | 1127 / 1127 | 0 | 52.85 | 0.9 / 1.0 / 2.01 ms | 37 ms |

Latency here is from the decoded picture to `Present` returning; the gate is
p95 at most 16.7 ms. A resize to 2560x1600 at scale 2 was applied 69 ms after it was
sent and showed a picture after 115 ms; the resize at the switch to full screen
took 68 ms and 137 ms. The session had 2883 frames and 2883 acks, 0 decode
errors, decode p50 3.3 ms, p95 7.1 ms, max 31.6 ms, and 13 pictures replaced in the
slot before they were shown. Both stages decoded below the cap of 60, which the
check reports as a warning: gliff sends frames on damage, so these rates measure
the source as much as the client. The first run of this check failed with 1.84
presented fps on a desktop with nothing moving, which is why the check needs the
moving pattern.

**Not measured:** the delay from a server frame to the pixel on screen, CPU and
GPU load, memory use, anything over Wi-Fi or a WAN, a second Windows machine, and
the time to copy a clipboard item of any kind. The clipboard gate checks that
data arrives and is correct, not how long it takes.

## Server facts that matter here

- The server must be Gliff v0.4.1 or later. Some drivers refuse the Vulkan Video
  encode profile when it carries usage hints; the fix is upstream pull request #86,
  in v0.4.1. Without it the server falls back to CPU encoding, which stops at
  3840x2160.
- A headless output starts clamped to 1920x1080 until the first Resize, and a
  window shows there only after it is moved.
- A mirrored output is the other way round: it keeps its own size and scale, and
  the server only scales the stream down to fit the window, never up
  (`fit_mirror` in gliff-server). A window larger than the
  remote screen shows it zoomed, and the server follows a change of the mirrored
  output on its own (`on_capture`). The client's default mirrors the
  focused screen; `--headless` asks for the private one the rest of this page
  describes.
- `--output auto` can pick a leftover private screen. The server takes the
  focused enabled output, else the leftmost enabled one, with no filter for a
  headless output (`main_monitor`), and removes the private screen it
  created only when it exits on its own (the `Drop` of
  `SessionOutput`; `setup_output` names the screen `gliff-<pid>`).
  A killed server leaves it behind, and it can win `auto`. Name the display with
  `--output NAME`. This is separate from the mode loss after a compositor reload.

**Why 0.4.1: a measurement on the remote machine.** A mirror of a real
2560x1440 output at 59.95 Hz on localhost, `gliff-probe stream-bench --no-decode`,
motion from a fullscreen test pattern, no client and no ssh. The remote machine
had an older discrete GPU. This is a server-side measurement and no Windows is
involved:

| Server | Result |
|---|---|
| v0.4.0, default | 20.7 fps, 14.8 Mbit/s, 0 stalls; CPU encode because VA-API failed to initialise |
| v0.4.0, `--video cpu` | 20.4 fps, 6 stalls |
| v0.4.0, `--capture shm` | 20.7 fps, 0 stalls |
| v0.4.0 with a VA-API driver package for the GPU installed | 21.7 fps; VA-API opened but the Vulkan capabilities refused the usage hints, so CPU again |
| v0.4.0 with a build that drops the usage hints | **56.3 fps**, 41.8 Mbit/s, 0 stalls, Vulkan Video encode |

The last row is the basis of the fix that shipped in v0.4.1 (upstream pull request #86). The logs are not part
of this repository.

## The remote compositor reloads

This is a fault of a private (headless) screen: the mode a reload discards is
one the server set with a runtime keyword. A mirrored screen is a real output
whose mode comes from the compositor's own config, so the client's resync
(below) runs only for a private screen. That a mirrored session needs no resync
is reasoned from the server's code, not yet tried on hardware.

A Hyprland config reload on the remote machine (`hyprctl reload`, which many
desktop tools run when they apply a theme) leaves a headless session with a
window that shows nothing new and does not react. The link stays up: no
`Error`, no end of session, no `StreamConfig`. Closing and reopening the client
gives a good session.

**Cause, in server v0.4.1 (the names are upstream's).** The server sets a
headless output's mode with `keyword monitor` (`hypr_ipc`'s `set_monitor_mode`), a
runtime keyword that a reload discards. After the reload the output is back at
the compositor's default mode (1920x1080 at the default scale), while the
server's record of the output (`SessionOutput` width, height and scale) still holds the mode the client asked
for. Nothing watches the compositor's events, so the record is never
corrected. `matches_output` compares each captured
frame's extent with that record, and `pump_encoder`
drops every frame that does not match, so no picture is encoded and no message
tells the client why. The mismatch handling in `on_capture`
runs only for a mirrored real output, not a headless
one.

A Resize with the size and scale the client last asked for cannot repair it.
The client gates it (`ResizeGate`, and `Core`'s `last_resize`), and the server
returns early when the size and scale equal its own record (`resize`).
The upstream Linux client has the same gate (`request_resize`)
and no stall detection (`net.rs`), so it is affected the same way.

**What the client does about it.** It cannot see the compositor, so it
watches for the symptom: input that gets no answer. When a key press, a button
press or a wheel message has gone out, at least three have gone out unanswered, and
no `VideoFrame` or `StreamConfig` has arrived for 3 s, the session sends a
*resync*: a Resize to the same size less 32 px of width (more when the window
is under 352 px wide), then at once the real Resize again. A size that differs
from the server's record makes it set the mode again and send a new
`StreamConfig` (`resize`), so the output matches its record
again and frames flow. The window title puts the shown machine first and then
reads "gliff - re-syncing the display" (`user@host — gliff - re-syncing the display`)
until the first picture after it arrives, and the log says why and counts it. At most one
resync runs per 30 s. With several sessions each has its own watch and limit,
and the title shows the state of the shown session only; the window logs
`session <n>: resync: started` and `... pictures are flowing again` (the
driver's own `resync:` line with the counters comes just before the first).

**What it does after a stall.** The remote may have missed a key's Up while it
stalled or while the keyboard hook was installed again, and then it goes on
holding that key (a stuck Win, Ctrl, Alt or Shift). So right after a resync,
and after the hook is installed again while the keyboard is grabbed, the client
tells the remote that every Win, Ctrl, Alt and Shift key (left and right) is up,
except the ones the user is holding at that moment. The log says so with
a count only, for example `resync: told the remote Win, Ctrl, Alt and Shift are
up, except the 1 key(s) held`; it never names a key.

- A static remote screen sends no frames, so silence alone is not a stall. That
  is why the trigger needs input, and three inputs, not one: a click on a quiet
  desktop must not re-size anything.
- A resync that was not needed costs a 32 px change of the remote output width
  for under a second (a terminal may reflow by a column or two) and a decoder
  reset. It is rate limited so that cannot repeat.
- A stalled stream is re-synced, not reconnected: a new session would remove the
  headless output and move every window on it. For the same reason a Scale pick
  on a live Own screen tab is sent as a Resize on the running session (the server
  sets the existing output's mode and scale in place, `Session::resize` /
  `set_monitor_mode` in upstream gliff-server at the pinned revision) instead of
  reconnecting. A session that died is retried. If a resync does not help (the log shows
  `resync` lines and still no pictures), close and reopen the client.
- The fix for the cause is in the server (watch the output's real mode and
  apply it again, or correct its record and send a `StreamConfig`). The client's
  resync is a workaround until then.

Tested against `gwin-fake-server` with `GWIN_FAKE_SERVER=reload`, which models
the above: after a few seconds it stops sending frames and ignores a Resize
that equals its record, and recovers on one that differs
(`cargo test -p gwin-verify --test driver`).

### Scale picked on the remote

Own screen sizes the remote screen to the window and gives it the scale the client sends (`Auto` is the Windows display scale, `dpi / 96`). A scale chosen in the remote desktop's own display settings does not stick. The likely cause is that the desktop's scale menu rewrites its monitor config and the compositor reloads it, which discards the mode the server set (the reload failure above); the remote's own logs were not read. The picture goes black until the client resyncs, which takes at least 3 inputs, 3 s of silence and the 30 s gap between resyncs. The resync then sends the scale the client last asked for, so the remote screen is back at that scale. In the log, every stream config after each resync says that scale, and the client sends no Resize of its own beyond the resync.

To change the scale, pick *Scale* on the tab. On a live Own screen session that applies at once with a Resize on the running session. Changing the scale in the remote desktop's own display settings is still not supported. Not tried: whether the pointer and the layout are right with a remote scale that differs from the Windows scale.

## Native caption

Windows draws a standard Win32 title bar light until the app opts in, even
when Settings is set to dark. That is the whole of the light caption: nothing
in the client asked the Desktop Window Manager for a dark one.

`caption_win::prepare_process` reads the theme appearance once before
`CreateWindowExW` (so the process menu mode is set before any window or menu
exists), and `caption_win::apply_prepared`, called after `CreateWindowExW` and
before `ShowWindow`, applies `DwmSetWindowAttribute`
with `DWMWA_USE_IMMERSIVE_DARK_MODE`:

- A contrast theme is on or off, from `SystemParametersInfoW` with
  `SPI_GETHIGHCONTRAST` and `HCF_HIGHCONTRASTON`. This is not a registry read.
  `scripts/lint-registry` allows registry calls only in `lockreg.rs` and
  `autostart_reg.rs`.
- When no contrast theme is on, whether the app colour mode is dark, from
  `UISettings::GetColorValue` (`UIColorType::Foreground`). A light foreground
  means dark mode (`5 * G + 2 * R + B > 8 * 128`). The WinRT apartment is
  started once on the UI thread with `RoInitialize` (`RO_INIT_SINGLETHREADED`).

`TRUE` is sent only for a dark app colour with contrast off. `FALSE` is sent
for a light app colour, and also while a contrast theme is on. The second
case is the off switch for immersive dark mode: a `TRUE` left in place from
dark mode would keep a dark caption over the contrast theme. It is not a
request for the light immersive caption. The log line is
`caption: contrast theme`. When the contrast theme turns off, the next theme
message reads the app colour again.

`App::on_message` runs that again, on the UI thread, for `WM_THEMECHANGED`,
`WM_SYSCOLORCHANGE`, and `WM_SETTINGCHANGE` when the area string is
`ImmersiveColorSet` or `wParam` is `SPI_SETHIGHCONTRAST`. Other setting
changes are ignored. The message is not consumed. There is no
`SetWindowPos` with `SWP_FRAMECHANGED`: changing the attribute repaints the
caption, and a frame recalculation re-enters the window procedure without
changing the colour.

A failed contrast query, a failed colour query, or a failed
`DwmSetWindowAttribute` (including an unsupported attribute) is one log line
(`caption: theme preference unreadable:` or
`caption: DwmSetWindowAttribute failed:`). The window still opens. Nothing
was set, so the caption stays at the system default. A failed colour query
does not send `FALSE`, which would select a light caption.

The tab strip and the failure panel stay on their own dark palette.

Not tried on a Windows machine yet. #124 is closed: the caption change
landed in #154 and shipped in v0.7.0.

## Native popup and system menus

`DWMWA_USE_IMMERSIVE_DARK_MODE` only paints the native title bar. Classic Win32
popup menus created with `CreatePopupMenu` and `TrackPopupMenuEx` (the tab
menu and its Connection settings submenu, the recent-host menu, the chevron
menu, and the address-field edit menu) and the window system menu
(`GetSystemMenu`) still render in the light style unless the process opts into
dark mode through `uxtheme.dll`.

Microsoft documents no public Win32 API for dark classic popup menus. The two
options are undocumented `uxtheme.dll` ordinals or owner-drawing every menu.
`gliff-win` uses the `uxtheme.dll` ordinals (`menu_theme`, `menu_theme_win`)
because the process setting covers those menus, including the native window
system menu, whose non-client frame and icons owner-drawing does not reach,
keeps the FFI small and isolated, and falls back quietly to light menus when
unavailable.

`menu_theme_win` does not call any undocumented ordinal until Windows first
reports dark mode. A light-mode or contrast-theme launch leaves `uxtheme`
untouched, so those menus stay at the system default. After the first dark
result, later switches back to light or to a contrast theme do call the
ordinals so menus can revert.

`menu_theme_win` guards every undocumented ordinal behind both a version check
and a dynamic lookup:

- **Version check:** `RtlGetNtVersionNumbers` from the already-loaded
  `ntdll.dll` (masking the build number with `0x0FFF_FFFF` to strip the top
  four checked/free bits). Ordinals are only resolved on Windows 10 1903
  (build 18362) or later; Windows 10 1809 (build 17763) exported a different
  function (`AllowDarkModeForApp(bool)`) at ordinal 135 and is skipped.
- **Safe DLL load and lookup:** `uxtheme.dll` is loaded with `LoadLibraryExW`
  and `LOAD_LIBRARY_SEARCH_SYSTEM32` (never bare `LoadLibraryW`). Ordinals 135
  (`SetPreferredAppMode`) and 136 (`FlushMenuThemes`) are required. Ordinal
  133 (`AllowDarkModeForWindow`) is kept because the native window system menu
  belongs to the top-level window, and is called when present. Ordinals 104
  (`RefreshImmersiveColorPolicyState`) and 106
  (`GetIsImmersiveColorUsingHighContrast`) are not called: this client already
  reads the app colour from `UISettings` and contrast from
  `SPI_GETHIGHCONTRAST`. If the OS build is too old or a required ordinal is
  missing, `menu_theme_win` logs one line (`menus: dark mode unavailable:`)
  and leaves menus light without crashing.
- **Lifecycle and live theme switches:** Before `CreateWindowExW`,
  `caption_win::prepare_process` applies `PreferredAppMode` only when the
  first appearance is dark (`AllowDark`). Light, contrast, and a failed theme
  read leave `uxtheme` untouched at launch. After the first dark result, the
  top-level window and the strip and address-field child windows receive
  `AllowDarkModeForWindow`, then `FlushMenuThemes`. On `WM_THEMECHANGED`,
  `WM_SYSCOLORCHANGE`, and `WM_SETTINGCHANGE` (`ImmersiveColorSet` or
  `SPI_SETHIGHCONTRAST`), `App::on_message` re-applies `SetPreferredAppMode`
  and `AllowDarkModeForWindow` across the top-level, strip, and edit windows
  and calls `FlushMenuThemes`, so menus opened after a live switch follow the
  new appearance without restarting. Caption and menu application are
  independent: a `DwmSetWindowAttribute` failure does not block menu theming,
  and unavailable `uxtheme.dll` ordinals do not block the caption.

On one Windows 11 machine, with Windows app mode set to dark, the tab menu,
the Connection settings submenu, the recent-host menu, the chevron menu, the
address-field menu, and the title-bar system menu rendered dark. After a live
light/dark switch, menus opened again followed the new appearance. Contrast
themes, Windows 10, and a light-mode launch were not part of that check.
Part of #172.

## Known limitations

- **A click between the fake Ctrl and the right Alt of an AltGr press** carries the
  fake Ctrl. The two events come from one keystroke, microseconds apart. Not
  changed: holding the Ctrl back for a click would put a real Ctrl+click out in
  the wrong order. Once the right Alt is in, a click gets no Ctrl (tested).
- **Ctrl+Alt+Del and UAC** stay with Windows, as above.
- The other limits of the clipboard are the
  [known gaps](clipboard.md#known-gaps).
