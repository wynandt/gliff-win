# Keyboard and chords

While the window has the keyboard, keys go to the remote machine, except
the local chords and the chord that gives the keyboard back to Windows.

## Sub-features

- KEYS-1: the keyboard follows the focused window (default) or the pointer;
  click the picture to take it; `Ctrl+Alt+Home` (default) gives it back; an
  optional timeout lets it go.
- KEYS-2: switch chords change tabs; `Ctrl+Alt+L` (default) sends Super+L;
  Win+L still locks Windows unless *Send Win+L to this machine* is on;
  `Win+Shift+S` stays on Windows by default.
- KEYS-3: Super chords reach Hyprland; when things settle, neither Windows
  nor the remote machine holds a key the user has let go of.
- KEYS-4: the client logs no keystrokes (counts, modifier names and the
  layout name only).
- KEYS-5: on a server that lists `lock-state` (gliff-server 0.5.0 and
  later), Caps Lock and Num Lock follow Windows. The client sends that
  state when the session starts, when the window gains the keyboard, when
  the tab is shown, and when either changes, including a toggle made while
  the window was in the background. The lock keys stay on Windows. On a
  server that does not list the feature, the client still forwards those
  keys and sends no state.

Pointer clicks and the wheel are [Input](input.md) and `gwin-verify pointer`.
Per-machine *Send Win+L to this machine* is also [Settings](settings.md).

## How to get to it (user POV)

Click the picture so the window has the keyboard, type, then press
`Ctrl+Alt+Home` to give it back. Chords are in the README ("Keyboard") and
can be changed in `config.toml` (`docs/settings.md`).

## Driving it with the native client

Preconditions: authorized disposable Windows session, a client built with
`--features test-hooks` for `gwin-verify keys`, and `gwin-keys` armed on the
remote machine for a bounded time. Do not touch the keyboard or mouse
during the harness. Read the safety rules in `docs/development.md` first.
If a lock-policy run is cut short, `gliff-windows.exe --restore-lock-policy`
puts the value back.

- Regression: `gwin-verify.exe keys` (chords, system keys, layouts, AltGr,
  capture, release, a slow hook), then `keys --only lock` (a person presses
  Win+L and unlocks once), then `keys --manual` (chords only a person can
  press). See `docs/gwin-verify.md`.
- Hand check: grab on focus and on hover, the release chord, a local chord
  (`Win+Shift+S` by default), and that the log names no key other than a
  modifier.

Loopback (no remote machine; parent skill's loopback launch and doctor):

- Type: `gwin-native.ps1 type -Run $run -Text gliff`. It clicks the
  picture, types with `SendInput` scan codes, then presses `Ctrl+Alt+Home`.
  Pass: `got` equals `want` (each key down then up, in order, evdev
  34 38 23 33 33), `remote_held` is empty, and `evidence\type.json`,
  `type-before.png` and `type-after.png` exist. After `cleanup`, the
  `bye` line in `input.jsonl` has empty `held_keys`.
- This covers KEYS-1 (click to grab, release chord) and the remote half of
  KEYS-3 for plain keys. Chords Hyprland must act on still need the remote
  machine and `gwin-verify keys`.
- Windows run: passed under Windows PowerShell 5.1 on one high-DPI laptop
  screen at 200% scale, built from this branch, in a run folder with a fresh
  config. `got` matched `want`, `remote_held`
  was empty, and the `bye` line held nothing. The release chord's own
  `Ctrl` and `Alt` (29, 56) reach the remote side down and up before the
  grab is released; that is expected.

Host companions (not native proof):

- `cargo test -p gwin-verify --test loopback --locked`: keys through the
  real session driver reach the fake server in order, a released input
  sends its Ups before any Bye, and nothing is held at Bye.
- `formal/held-keys/run`: TLA+ model of holding and releasing keys. Run it
  when changing the hook, the grab, the key ledger, the local chords, or the
  release paths. See `formal/held-keys/README.md`.
- Unit tests of `grab_state`, `key_ledger`, `local_chords`, `chord_watch`,
  `altgr` and the other pure input modules in `crates/gliff-windows`.
- KEYS-5, host only: `cargo test -p gwin-verify --test loopback --locked
  lock_state` and `cargo test -p gliff-windows --lib lock_state --locked`.
  The fake server advertises `lock-state`. The session is told a Caps/Num
  state and must send `ClientMsg::Locks` and no lock-key events; the same
  keys are still forwarded when the HelloAck lists no feature. This does
  not press a real keyboard or read the Windows toggle lights.

## Native check not run

KEYS-5 has not been driven on a Windows machine. A manual check against
gliff-server 0.5.0 is: Num Lock on locally, connect, type keypad digits in
a remote text field and expect digits; press Caps Lock and expect the
remote case to follow the Windows light, including a toggle made while the
window is in the background and then focused again. Against a 0.4 server
the keypad can still arrive as navigation keys after a forwarded lock key.

## Gotchas

A released client rejects the hidden test flags, so `keys` needs a
`test-hooks` build. `keys --only lock` is the one step that changes a
Windows setting. The README records a hardware gate on an earlier build
(40 of 40 key checks, 9 of 9 Super+L lock steps, 8 of 8 manual chords; see
`docs/windows-quirks.md`). This map expansion did not re-run it. The model
check is not a live hook, IME, or pointer proof; its limits are in
`formal/held-keys/README.md`.
