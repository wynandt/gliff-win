# Threat model and security principles

This document is the practical threat model for `gliff-win` contributors and reviewers. It maps the codebase's real trust boundaries, the controls enforcing them, and what is explicitly out of scope so changes stay focused instead of adding unnecessary defensive boilerplate.

For vulnerability reporting, supported versions, and disclosure policy, see [SECURITY.md](../SECURITY.md).

## Trust boundaries

### 1. SSH transport and host-key verification
*Boundary:* Local Windows user <-> network <-> remote `sshd`.

- **No listening sockets, no custom crypto:** `gliff-win` never listens on a network port and never implements its own authentication or transport encryption.
- **Fixed system binary by default (`system_paths::default_ssh`):** Runs `%SystemRoot%\System32\OpenSSH\ssh.exe` by full path (falling back to bare `ssh.exe` only if that file does not exist). `--ssh` / `ssh` in `config.toml` overrides explicitly (for example, to use a 10.x client with ML-KEM; see [post-quantum-ssh.md](post-quantum-ssh.md)).
- **Hardened invocation (`ssh`, `connect::runner`, `scripts/lint-ssh`):** Every SSH call uses `BatchMode=yes`, `ConnectTimeout=10`, `ServerAliveInterval=10`, and `--` before the destination. `HostTarget` (`history`) rejects leading `-`, URL schemes (`ssh://`), ports (`host:22`), whitespace, control characters, and shell metacharacters. `ssh::validate` restricts `server_path` to `[A-Za-z0-9/._+-]` (absolute path or bare command name) and `output` to `[A-Za-z0-9._-]`. `ssh::exec` accepts only `&'static str` commands.
- **No weakening of SSH:** `scripts/lint-ssh` and unit tests forbid `StrictHostKeyChecking`, `UserKnownHostsFile`, `PasswordAuthentication`, `ForwardAgent`, `-A`, `ssh-keygen`, `ssh-keyscan`, and `ssh-add` in client sources. Host-key trust and private-key ACLs remain solely the user's and OpenSSH's responsibility ([ssh-keys.md](ssh-keys.md)).
- **Process-tree cleanup (`process_tree`):** Spawned `ssh.exe` processes join a Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) so `ProxyCommand`, `ProxyJump`, and `LocalCommand` helpers exit with the session.

### 2. Remote `gliff-server` vs local Windows desktop
*Boundary:* Potentially compromised or buggy remote `gliff-server` over SSH stdio <-> local `gliff-windows.exe`.

- **Bounded decode and frame handling (`session::Core`, `decode`, `gpu_decode`):** Stream extents are capped (`session::machine::MAX_DECODE`, 4096x4096). Video payloads decode via Media Foundation D3D11 or OpenH264 with error fallback to CPU.
- **Validated clipboard offers and file spooling (`clip_files`):** Remote file lists are checked before bytes transfer (`clip_files::validate_offer`) against upstream entry count, path-byte, and total-size limits, parsing paths strictly as `/`-separated plain relative text (no `std::path`, no empty parts, `.`, `..`, leading `/`, or NUL). `clip_files::sanitize_component` strips/replaces Windows-illegal characters (`<>:"/\|?*` and control characters), trailing dots/spaces, Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM0`–`COM9`, `LPT0`–`LPT9`), case collisions, and overlong components before spooling under `%LOCALAPPDATA%\gliff-windows\clipboard\<pid>-<n>`.
- **Remote physical-session caveat:** Connecting with *Own screen* (`--headless`) adds an output to the remote user's existing Hyprland session, not an isolated session. Unlocking through `gliff-win` unlocks physical monitors attached to the remote Linux machine as well ([settings.md](settings.md#which-remote-screen-the-window-shows)).

### 3. Keyboard hook, input forwarding, and lock policy
*Boundary:* Local Windows input <-> remote Hyprland session, and client <-> Windows lock-screen policy.

- **No keystroke logging (`key_ledger`, `logging`):** Client logs and `--stats-out` never record which non-modifier keys were pressed or in what order; only counts, modifier-group names during recovery events, timestamps, and layout names are written.
- **Unremovable escape hatch:** `--release-chord` (default `Ctrl+Alt+Home`) cannot be set to `none` (rejected on CLI, ignored and logged in `config.toml`).
- **Windows desktop boundaries stay intact:** `Ctrl+Alt+Del`, UAC secure desktops, and elevated windows (UIPI) cannot be intercepted by the low-level hook. While grabbed, the client polls the input desktop (250 ms) and foreground window (1 s in focus mode) and drops the grab on transition.
- **Opt-in `Win+L` registry scope (`lockreg`, `lock_policy`, `scripts/lint-registry`):** Off by default. Only `lockreg.rs` may touch the Windows registry, synchronized by `Local\gliff-windows-lock-policy`, recording prior state under `HKCU\Software\gliff-windows\LockPolicy`, leaving pre-existing `DisableLockWorkstation = 1` values untouched, restoring on ungrab/sleep/exit/panic, and backed by `--lock-watchdog` and `--restore-lock-policy`. Until hardware-tested, do not rely on Windows inactivity lock or password screen savers while *Send Win+L* is active and grabbed ([KNOWN-ISSUES.md](../KNOWN-ISSUES.md)).

### 4. Clipboard transfer and privacy
*Boundary:* Local Windows clipboard <-> remote Hyprland clipboard <-> local logs and Windows history/cloud sync.

- **On-demand transfer and caps:** Only format metadata crosses on copy; payload bytes move only when pasted, subject to the 32 MiB item cap and upstream file caps.
- **Privacy isolation (`clip_core`, `clip_formats`):** Local copies carrying Windows privacy formats (`CanIncludeInClipboardHistory = 0`, `CanUploadToCloudClipboard = 0`, `ExcludeClipboardContentFromMonitorProcessing`) are withheld as empty offers. Remote copies carry those same privacy marks by default so they stay out of `Win+V` history and cloud sync unless `--clipboard-history` is set; remote copies carrying password-manager hints stay private either way.
- **Content-free clipboard logs (`clip_log`, `scripts/lint-clip-log`):** `clip_log` types cannot hold clipboard text, file names, or paths; `scripts/lint-clip-log` forbids side-channel logging in every `clip_*` module.
- **Untrusted remote opt-out:** The server trusts the client and withholds nothing; disable clipboard sharing per machine or globally with `--no-clipboard` on hosts you do not trust.

### 5. Local files, DLL loading, single-instance IPC, and log scrubbing
*Boundary:* Local filesystem (`%APPDATA%`, `%LOCALAPPDATA%`, current working directory) and same-session processes <-> `gliff-windows.exe`.

- **DLL search hardening (`build.rs`, `system_paths`):** MSVC binaries link with `/DEPENDENTLOADFLAG:0x800` (`LOAD_LIBRARY_SEARCH_SYSTEM32`), preventing DLL planting from the download directory or CWD. System executables (`ssh.exe`, `explorer.exe`) launch by full `%SystemRoot%` path.
- **Safe log and config I/O (`config`, `atomic_write`, `end_log`, `logging`):**
  - Config reads are capped at 1 MiB (`config::MAX_FILE_BYTES`) and saved atomically with `.replaced`/`.broken` backups (`FileGuard`).
  - `end_log::read_stderr_tail` opens `ssh-stderr-<n>.log` with no-follow and requires a plain file with link count 1 (rejecting symlinks, junctions, directories, and hard links in a shared `--log-dir`), reads at most 16 KiB, strips control and invisible format characters, and redacts private key blocks, host-key fingerprints, long hex/base64 runs, secret-like setting values, and file paths *before* line truncation.
  - Daily client logs stop growing at 4 MiB and retain at most 14 files.
- **Single-instance IPC (`single_instance`):** Named mutexes and `WM_COPYDATA` dispatch are scoped per config-dir hash, check `COPY_DATA_TAG` and `MAX_MESSAGE` (16 KiB, max 32 targets), and re-validate every forwarded target through `HostTarget` so another process cannot inject SSH options.

### 6. Build, dependency, and release supply chain
*Boundary:* Dependencies, CI runners, and GitHub workflows <-> signed release artifacts.

- **Pinned workflows and inputs:** Every GitHub Action is pinned to a full commit SHA and verified by `scripts/lint-workflows` (`zizmor` + `actionlint`). Builds run `--locked` with a pinned Rust toolchain (`rust-toolchain.toml`) and SHA-256-checked NASM (`scripts/install-nasm-windows.ps1`).
- **Hardened release pipeline (`.github/workflows/release.yml`):** Release tags must point to commits already on `main` and match `Cargo.toml` and `CHANGELOG.md`. Release builds use no build cache, sign both `.exe` files with Azure Artifact Signing (OIDC) verified by `signtool verify /pa`, and publish from a separate code-less job with `SHA256SUMS` and GitHub build-provenance attestations.
- **Continuous dependency checks (`.github/workflows/security.yml`, `deny.toml`):** Weekly, on push to `main`, and on dependency PRs, CI runs `cargo deny --all-features check` (allowing only crates.io and `https://github.com/omacom/gliff`), `cargo audit --deny warnings`, and `scripts/check-upstream-advisories`.

## In scope vs out of scope

### In scope (actively defend)
- A malicious or compromised `gliff-server` attempting code execution, directory traversal or device-name writes via clipboard file offers, unbounded memory/disk consumption, or log/terminal control-character injection.
- Network MITM or host-key spoofing (by preserving stock OpenSSH verification and never passing weakening flags).
- Command or SSH-option injection through targets, `--server-path`, `--output`, or `WM_COPYDATA` target hand-over.
- Accidental leakage of keystrokes, clipboard payloads, private keys, tokens, or local paths into client logs, stats JSON, Windows clipboard history, or repository commits.
- Local DLL planting from CWD/download folders and symlink/junction/hard-link redirection of `ssh-stderr-*.log` in a shared `--log-dir`.
- Supply-chain tampering in dependencies, GitHub Actions workflows, or release packaging.

### Explicitly out of scope (do not add guards or boilerplate)
- **Compromised local Windows user account / same-user malware:** Another process running as the same user already has access to `%APPDATA%`, `%USERPROFILE%\.ssh`, Win32 input, and the clipboard. Do not add custom encryption for `config.toml` or `recent-hosts.toml`, bespoke auth protocols on `WM_COPYDATA`, or anti-tamper checks against same-user processes.
- **Physical access:** Attacks requiring physical access to the Windows machine or to an unlocked remote Linux machine's monitors/keyboard.
- **User-chosen SSH or client options:** Honor explicit user configuration (`--ssh`, `~/.ssh/config` `ProxyCommand`/`LocalCommand`, `--clipboard-history`, `--injected-keys forward`, *Send Win+L*). Do not add a second transport crypto layer or override OpenSSH's own config.
- **Remote Linux host and upstream server security:** Hardening `sshd`, Hyprland, or `gliff-server` belongs on the Linux host and upstream in [omacom/gliff](https://github.com/omacom/gliff).
- **Interactive paste gates for trusted hosts:** Once clipboard sharing is enabled for a machine, remote offers/requests within protocol caps are expected, including formats advertised after a tab switch from a copy made on another connected machine; the control for untrusted hosts is `--no-clipboard` (or unticking *Share clipboard*).
- **Speculative memory zeroization / anti-forensics:** Do not add custom zeroizing wrappers or allocators around video frames, UI strings, or config structs unless tied to a concrete threat above.

## Handling security issues

- Report suspected vulnerabilities privately through this repository's GitHub **Security** tab (**Report a vulnerability**), not in a public issue.
- Full reporting expectations, supported versions (latest release only), and upstream reporting guidance are in [SECURITY.md](../SECURITY.md).
