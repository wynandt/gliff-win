# Live round trip

`scripts/e2e.ps1` runs the Windows client against a live `gliff-server --headless`
on a Linux host and prints one `PASS`, `FAIL` or `SKIP` line per check. A
`FAIL` line is written to the console even when the failing helper's output
is assigned, and that line carries the check name. The script exits 1 on the
first failure. The list follows upstream `scripts/e2e.sh` where the check is
something a client can do. Checks that belong to the Linux server,
`gliff-probe`, or the Linux `gliff` client are printed as `SKIP` with the
reason, and do not fail the run.

## What it checks

| Line | What a pass means |
| --- | --- |
| `probe`, `pipeline`, `low-bandwidth`, `server-video-cpu`, `sensitive-clipboard`, `rotated-output`, `odd-output`, `mirror-fallback`, `keymap-input-method`, `shortcut-inhibit` | Skipped. The client cannot run `gliff-probe`, cannot pass `--low-bandwidth` or `--video` to the server, and does not drive fcitx5 or the Linux client's shortcut inhibit. Sharp colour off is the client's Single420 session (`frames-cpu`). |
| `remote-ready` | Non-interactive SSH reaches a Hyprland instance that answers `hyprctl`. `python3`, `hyprctl`, `wl-copy`, `wl-paste` and `gliff-server` are usable. The Wayland text clipboard is saved before anything is written. |
| `frames-cpu` | At least `-Frames` pictures (default 8) decoded on the CPU, sampling `420`, with a SHA-256 of the Y, U and V planes. One new headless monitor appeared. The stats video label ends in a CPU decode (`GPU→CPU` or `CPU→CPU`). The check waits for that label. It is written on the session as soon as a decoder is known, including on the copy written at exit, so a session that ends before the one-second sample still has it. |
| `resize` | The client window grows by 80 by 64 physical pixels, without activating it. The script's thread is per-monitor DPI aware for that call, so a 200% display does not turn the growth into 160 by 128. The newest applied view (a size that was sent and not applied does not count) and that headless monitor both become the previous applied view plus that growth. At 100% the same 80 by 64 is the whole change. |
| `clipboard-text` | The host's `e2e-from-host-<run id>` is copied first and must arrive in the run directory before `offer-text` is written. The client's `e2e-from-client-<run id>` is then the latest offer and must arrive on the Wayland clipboard. The run id keeps this run's text distinct from whatever the clipboard already held. |
| `clipboard-binary` | A 1 MiB `application/octet-stream` item. The host item must arrive before `offer-octet` is written, then the host clipboard must match the client item. This is the chunked transfer. |
| `clipboard-files` | A tree: `photos/a.bin` (64 KiB), `photos/sub/b.txt`, `solo.txt`. The host tree must arrive before `offer-files` is published, then the host's file list must match the client tree. Upstream uses a 300000-byte file; the octet-stream check is the large transfer. |
| `keymap` | `input.keymap_sent` is non-empty, and `hyprctl devices` lists a keyboard whose name contains `gliff` (the server's virtual keyboard). Both are polled; the stats file is not read once. |
| `typing` | Skipped unless `-IncludeTyping`. Then `gliffe2e` is injected as US scan codes into the session and must show up in a terminal the script started. |
| `reconnect` | The new `gliff-server --stdio --headless` process is killed. The retry count is taken from a stats snapshot that already has a session, then the client must leave streaming and come back, with a higher retry count and new frames, and one new headless server. |
| `frames-sharp` | A second session with sharp colour on decodes sampling `444` (Dual420). Sampling is read from the frame report. The stats video label is read after the process exits, from the copy written at exit, and must be a CPU decode. |
| `frames-gpu` | A third session with GPU decode on. The process is allowed to exit, and the video label is read from the stats copy written then (a short session has no one-second sample). Pass when that label ends in a GPU decode. Skip when frames arrived but this machine stayed on the CPU. Fail when no frames arrived, or when the label never appears. |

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
- Hyprland instance. `-HyprlandSignature <signature>` uses that instance and
  fails if it does not answer `hyprctl`. Otherwise, when
  `HYPRLAND_INSTANCE_SIGNATURE` is already set and that instance answers, it
  is used. Otherwise each socket under `$XDG_RUNTIME_DIR/hypr` (default
  `/run/user/<uid>/hypr`) is probed with `hyprctl monitors -j`. An instance
  whose `hyprland.lock` names a running Hyprland pid is probed first. The
  first one that returns JSON is used, and `WAYLAND_DISPLAY` is read from
  that lock file. A newer socket from a dead session is not enough. When
  several live sessions answer, pass `-HyprlandSignature`.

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
- `-HyprlandSignature <signature>` when the host has more than one live
  Hyprland session, or the one that should be used is not the one the probe
  finds first. The signature is the directory name under `$XDG_RUNTIME_DIR/hypr`.
- `-SelfTest` checks that FAIL lines reach the console, that the remote
  helper is sent as UTF-8 without a BOM or CR, that a 200% display still
  expects an 80 by 64 physical resize, that a clipboard client offer is
  refused until the host item has arrived, that a stats read skips a
  startup snapshot that has no video label, and that a session `video`
  field with no stream sample counts as the decoder. It does not SSH.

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
  process it started. For the resize it sets this thread to per-monitor DPI
  awareness so `GetWindowRect` and `SetWindowPos` use physical pixels, then
  puts the thread back. It does not enumerate windows, call
  `SetForegroundWindow` or `SendInput`, or change the theme, the registry, or
  the environment. Clipboard, keymap, reconnect, sharp colour and GPU decode
  do not read window pixels; they compare clipboard bytes, the keymap, the
  server process, the sampling and the video label, which are the same at
  100% and at 200%.
- Clipboard bytes move through files in the run directory (`--e2e-dir`), not
  through the Windows clipboard. Each direction is host-to-client first. The
  client offer file is created only after that host item is stored, because
  the later offer replaces the earlier one.
- Typing, when opted in, is a file the client reads and sends as session keys.
  The script does not inject keys into Windows.

On the Linux host:

- The client starts `gliff-server --stdio --headless`, which adds one headless
  output to the existing Hyprland session. The script does not start a nested
  compositor and does not resize your monitors.
- It reads the Wayland text clipboard before any write. A failed read stops
  the run and does not overwrite or clear the clipboard. Text up to 2 MiB is
  saved and put back at the end, including when a later check fails or times
  out. Empty text, or nothing offered, is cleared at the end. A clipboard
  larger than 2 MiB stops the run and is left as it was. Images, other binary
  items and file lists are not restored. Each `wl-copy` is started in its own
  session with stdin, stdout and stderr detached, so the clipboard owner does
  not keep the SSH channel open. The text it writes includes the run id.
  For text, the 1 MiB item and the file tree, that host copy is confirmed on
  the client before the client offers its own item. The helper is written to
  SSH as raw UTF-8. On Windows PowerShell 5.1 the
  process input encoding is set to UTF-8 without a BOM first, because that
  host's stdin writer would otherwise emit one.
- It kills only `gliff-server --stdio --headless` processes that appeared
  after the run started, and only after checking `/proc/<pid>/cmdline`.
  A killed server does not remove its headless output. Cleanup then
  removes `gliff-*` outputs that were not on the session before the run,
  and leaves every other output, including a `gliff-*` output that was
  already there.
- With `-IncludeTyping` it starts `foot` (or `kitty`) titled `gliff-e2e-type`,
  focuses that window, moves the pointer onto it, types, then kills that
  terminal and puts the previous focus and pointer position back.
- Scratch files live in `$HOME/.cache/gliff-win-e2e/<run id>` and are removed
  at the end. The parent directory is removed when that leaves it empty.

## What it does not do

It does not install software, change system or user settings, set persistent
environment variables, or add anything to startup. It does not pass
`--low-bandwidth`, `--video`, or any other extra argument to `gliff-server`.
It does not drive your own windows or your keyboard.

A pass here is not a pass of the native Windows UI journeys (tab strip, menus,
the real Windows clipboard, the keyboard hook). Those stay on the list in
`.cursor/skills/verify-gliff-win/features`.
