# Clipboard

Clipboard sharing works in both directions for plain text, PNG/DIB pictures, and
files over the pinned upstream Gliff protocol. Win32 clipboard constraints live
in [docs/windows-quirks.md#clipboard](windows-quirks.md#clipboard).

## What the user sees

- **Lazy paste**: copies are offered on metadata first; bytes transfer only when
  the other side pastes.
- **Privacy**: copies tagged private by password managers are skipped, and
  remote copies stay out of Windows clipboard history and cloud sync (`Win+V`)
  unless `--clipboard-history` is set.
- **No echo loops**: empty connect offers never revoke an existing remote copy.
  A copy written from one session is not offered back to that session.
- **Across tabs**: switching tabs offers the current clipboard to the newly
  shown machine, including a copy made on the machine you just left. Files
  and password-manager secrets are not offered on that switch. The newly
  shown host can request the advertised formats without a paste, as with a
  local copy.

## Pictures and snips

`Win+Shift+S` stays local by default (`--local-chords`) so the Windows snipping
overlay puts the screenshot on the Windows clipboard, which the client then
offers to the remote machine.

## The log

No clipboard text, file name, path, or folder name is ever written to the client
log (`clip_log.rs` and `scripts/lint-clip-log`).

## Hardware gate

Automated two-machine clipboard tests (`gwin-verify clipboard`) require
`wl-clipboard` on the remote machine and an unlocked, disposable Windows
session; they overwrite both clipboards. Text, picture, and file paths have
passed on Windows 11 against a remote Hyprland session.

## Known gaps

- Rich text (HTML/RTF) is not verified end-to-end on native Windows.
- Cutting files in Explorer behaves as copy across machines.
- OLE virtual files (drag-drop from Outlook/archives) are not supported.
- Files are spooled under `%LOCALAPPDATA%\gliff-windows\clipboard` (cleaned on
  session exit); copies above the upstream protocol caps are skipped.
