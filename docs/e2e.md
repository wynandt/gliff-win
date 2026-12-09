# Live round trip

`scripts/e2e.ps1` runs the Windows client against a live `gliff-server --headless`
on a Linux host and prints one `PASS`, `FAIL` or `SKIP` line per check. It
exits non-zero on the first failure. The list follows upstream `scripts/e2e.sh`
where the check is something a client can do. Checks that belong to the Linux
server, `gliff-probe`, or the Linux `gliff` client are printed as `SKIP` with
the reason, and do not fail the run.

## What it checks

| Line | What a pass means |
| --- | --- |
| `probe`, `pipeline`, `low-bandwidth`, `server-video-cpu`, `sensitive-clipboard`, `rotated-output`, `odd-output`, `mirror-fallback`, `keymap-input-method`, `shortcut-inhibit` | Skipped. The client cannot run `gliff-probe`, cannot pass `--low-bandwidth` or `--video` to the server, and does not drive fcitx5 or the Linux client's shortcut inhibit. Sharp colour off is the client's Single420 session (`frames-cpu`). |
| `remote-ready` | Non-interactive SSH reaches a Hyprland session. `python3`, `hyprctl`, `wl-copy`, `wl-paste` and `gliff-server` are usable. The Wayland text clipboard is saved. |
| `frames-cpu` | At least `-Frames` pictures (default 8) decoded on the CPU, sampling `420`, with a SHA-256 of the Y, U and V planes. One new headless monitor appeared. The stats video label ends in a CPU decode (`GPU→CPU` or `CPU→CPU`). |
| `resize` | The client window this script opened grows by 80 by 64 pixels, without activating it. The applied resize and that headless monitor both grow by the same amount. |
| `clipboard-text` | The host's `e2e-from-host` arrives in the run directory, and the client's `e2e-from-client` arrives on the Wayland clipboard. |
| `clipboard-binary` | A 1 MiB `application/octet-stream` item both ways. This is the chunked transfer. |
| `clipboard-files` | A tree both ways: `photos/a.bin` (64 KiB), `photos/sub/b.txt`, `solo.txt`. Upstream uses a 300000-byte file; the octet-stream check is the large transfer. |
| `keymap` | `input.keymap_sent` is non-empty, and `hyprctl devices` lists a keyboard whose name contains `gliff` (the server's virtual keyboard). |
| `typing` | Skipped unless `-IncludeTyping`. Then `gliffe2e` is injected as US scan codes into the session and must show up in a terminal the script started. |
| `reconnect` | The new `gliff-server --stdio --headless` process is killed. The client leaves streaming and comes back, with a higher retry count and new frames, and one new headless server. |
| `frames-sharp` | A second session with sharp colour on decodes sampling `444` (Dual420). |
| `frames-gpu` | A third session with GPU decode on. Pass when the video label ends in a GPU decode. Skip when frames arrived but this machine stayed on the CPU. Fail when no frames arrived. |

The long session is one process: frames, resize, clipboard, keymap, the optional
typing check and reconnect. Sharp colour and GPU decode are short sessions that
exit after `-Frames` pictures.

## Prerequisites

- The Windows test machine, with the built `gliff-windows.exe`.
- OpenSSH key authentication to the Linux host already working for the target
  you pass. The script sets `BatchMode=yes` and does not prompt.
- On the Linux host, a logged-in Hyprland session, `python3`, `hyprctl`,
  `wl-copy`, `wl-paste`, and `gliff-server` on the non-interactive SSH `PATH`
  (or pass `-ServerPath` with an absolute path). `foot` or `kitty` is required
  only for `-IncludeTyping`.
- The script picks the newest Hyprland socket under `XDG_RUNTIME_DIR` (default
  `/run/user/<uid>`), the same idea as `scripts/remote/hypr-instance.sh`, and
  reads `WAYLAND_DISPLAY` from that instance's `hyprland.lock`.

## How to run

From a PowerShell whose current directory can see the exe you want, or with
`-Client` pointing at it:

```
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\e2e.ps1 -Host user@linux-host -Client .\target\release\gliff-windows.exe
```

`-Host` is an alias of `-SshHost` (`$Host` is reserved). Optional arguments:

- `-ServerPath /absolute/path/to/gliff-server` when the name is not on the remote `PATH`.
- `-Ssh C:\Windows\System32\OpenSSH\ssh.exe` when `ssh` is not on `PATH`.
- `-Frames 8` (the default).
- `-IncludeTyping` for the typing check. The positions are the US set-1 scan
  codes, and the client sends the layout this machine is using, so that layout
  must be US. The characters will differ on another layout.

Evidence stays in `%LOCALAPPDATA%\gliff-windows\e2e\<run id>\` (`cpu-stats.json`,
`cpu-frames.json`, `bridge\`, logs, `remote-err.log`). The script does not
delete that directory.

## What it touches

On the Windows test machine:

- Reads and writes only under `%LOCALAPPDATA%\gliff-windows\e2e\<run id>\`.
  The client is started with that directory as `--config-dir`, `--log-dir` and
  `--e2e-dir`, so it does not take the single-instance lock, settings or
  clipboard of a client you already have open.
- Shows the client window with `--no-activate`. The script resizes and closes
  only that window, and only after `GetWindowThreadProcessId` matches the
  process it started. It does not enumerate windows, call `SetForegroundWindow`
  or `SendInput`, or change the theme, the registry, or the environment.
- Clipboard bytes move through files in the run directory (`--e2e-dir`), not
  through the Windows clipboard.
- Typing, when opted in, is a file the client reads and sends as session keys.
  The script does not inject keys into Windows.

On the Linux host:

- The client starts `gliff-server --stdio --headless`, which adds one headless
  output to the existing Hyprland session. The script does not start a nested
  compositor and does not resize your monitors.
- It replaces the Wayland text clipboard for the duration of the run, then
  restores the previous text when that text was non-empty and at most 2 MiB.
  If there was no text, it clears the clipboard. Images, other binary items
  and file lists are not restored.
- It kills only `gliff-server --stdio --headless` processes that appeared
  after the run started, and only after checking `/proc/<pid>/cmdline`.
- With `-IncludeTyping` it starts `foot` (or `kitty`) titled `gliff-e2e-type`,
  focuses that window, moves the pointer onto it, types, then kills that
  terminal and puts the previous focus and pointer position back.
- Scratch files live in `$HOME/.cache/gliff-win-e2e/<run id>` and are removed
  at the end.

## What it does not do

It does not install software, change system or user settings, set persistent
environment variables, or add anything to startup. It does not pass
`--low-bandwidth`, `--video`, or any other extra argument to `gliff-server`.
It does not drive your own windows or your keyboard.

A pass here is not a pass of the native Windows UI journeys (tab strip, menus,
the real Windows clipboard, the keyboard hook). Those stay on the list in
`.cursor/skills/verify-gliff-win/features`.
