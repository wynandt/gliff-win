#!/bin/bash
# Remote half of scripts/e2e.ps1. The Windows script pipes this file to
# `ssh -T -o BatchMode=yes -- HOST bash -s -- <command> ...`.
# It picks a Hyprland instance that answers hyprctl, talks to that session
# with wl-copy, wl-paste and hyprctl, and removes its scratch directory
# on cleanup. It does not start a nested compositor.
#
# GLIFF_E2E_HYPR_SIG, when set, is the only instance used. Otherwise an
# already-set HYPRLAND_INSTANCE_SIGNATURE is used when it answers, and
# otherwise each socket under $XDG_RUNTIME_DIR/hypr is probed. A lock file
# whose first line is a running Hyprland pid is probed before the rest.
set -euo pipefail

die() {
  printf 'ERR %s\n' "$*" >&2
  exit 1
}

with_timeout() {
  if command -v timeout >/dev/null 2>&1; then
    timeout 2 "$@"
  else
    "$@"
  fi
}

list_signatures() {
  local dir entry base nullglob_was=0
  dir=$XDG_RUNTIME_DIR/hypr
  [ -d "$dir" ] || return 0
  if shopt -q nullglob; then
    nullglob_was=1
  fi
  shopt -s nullglob
  for entry in "$dir"/*/.socket.sock; do
    [ -S "$entry" ] || continue
    base=$(basename "$(dirname "$entry")")
    printf '%s\n' "$base"
  done
  if [ "$nullglob_was" -eq 0 ]; then
    shopt -u nullglob
  fi
}

hypr_pid_live() {
  local sig=$1 lock pid cmd
  lock=$XDG_RUNTIME_DIR/hypr/$sig/hyprland.lock
  [ -f "$lock" ] || return 1
  pid=$(sed -n '1p' "$lock" | tr -cd '0-9')
  [ -n "$pid" ] || return 1
  [ -r "/proc/$pid/cmdline" ] || return 1
  cmd=$(cmdline_of "$pid")
  case $cmd in
    *[Hh]yprland*) return 0 ;;
    *) return 1 ;;
  esac
}

instance_responds() {
  local sig=$1 out
  out=$(HYPRLAND_INSTANCE_SIGNATURE=$sig with_timeout hyprctl monitors -j 2>/dev/null) || return 1
  printf '%s' "$out" | python3 -c 'import json, sys
json.load(sys.stdin)
' >/dev/null 2>&1
}

probe_signatures() {
  local candidate
  for candidate in "$@"; do
    if instance_responds "$candidate"; then
      HYPRLAND_INSTANCE_SIGNATURE=$candidate
      export HYPRLAND_INSTANCE_SIGNATURE
      return 0
    fi
  done
  return 1
}

choose_signature() {
  local candidate live=() rest=()
  case ${GLIFF_E2E_HYPR_SIG:-} in
    "") ;;
    *[!A-Za-z0-9._-]*) die "bad Hyprland signature" ;;
    *)
      instance_responds "$GLIFF_E2E_HYPR_SIG" \
        || die "Hyprland instance $GLIFF_E2E_HYPR_SIG does not respond"
      HYPRLAND_INSTANCE_SIGNATURE=$GLIFF_E2E_HYPR_SIG
      export HYPRLAND_INSTANCE_SIGNATURE
      return 0
      ;;
  esac
  if [ -n "${HYPRLAND_INSTANCE_SIGNATURE:-}" ] && instance_responds "$HYPRLAND_INSTANCE_SIGNATURE"; then
    export HYPRLAND_INSTANCE_SIGNATURE
    return 0
  fi
  while IFS= read -r candidate; do
    [ -n "$candidate" ] || continue
    if hypr_pid_live "$candidate"; then
      live+=("$candidate")
    else
      rest+=("$candidate")
    fi
  done < <(list_signatures | sort)
  if [ "${#live[@]}" -gt 0 ] && probe_signatures "${live[@]}"; then
    return 0
  fi
  if [ "${#rest[@]}" -gt 0 ] && probe_signatures "${rest[@]}"; then
    return 0
  fi
  die "no Hyprland instance under $XDG_RUNTIME_DIR/hypr answered hyprctl"
}

enter_session() {
  local uid lock
  uid=$(id -u)
  XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$uid}
  export XDG_RUNTIME_DIR
  choose_signature
  lock=$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/hyprland.lock
  [ -f "$lock" ] || die "no hyprland.lock for $HYPRLAND_INSTANCE_SIGNATURE"
  WAYLAND_DISPLAY=$(sed -n '2p' "$lock")
  [ -n "$WAYLAND_DISPLAY" ] || die "empty WAYLAND_DISPLAY in $lock"
  export WAYLAND_DISPLAY
}

need_run() {
  case ${1:-} in
    "" | *[!A-Za-z0-9._-]*) die "bad run id" ;;
  esac
  scratch=$HOME/.cache/gliff-win-e2e/$1
}

require_tools() {
  local tool
  for tool in python3 hyprctl wl-copy wl-paste; do
    command -v "$tool" >/dev/null 2>&1 || die "$tool is not installed"
  done
}

server_ok() {
  local path=$1
  case $path in
    *[!A-Za-z0-9/._+-]*) die "server path has characters the client rejects" ;;
  esac
  case $path in
    /*)
      [ -x "$path" ] || die "server path is not executable: $path"
      ;;
    "")
      die "empty server path"
      ;;
    *)
      command -v "$path" >/dev/null 2>&1 \
        || die "gliff-server is not on PATH for non-interactive ssh; pass -ServerPath"
      ;;
  esac
}

cmdline_of() {
  # Redirect stderr before the open. A pid that exits between the check and
  # the read otherwise prints "No such file or directory" on the shell's
  # original stderr, which ssh logs.
  tr '\0' ' ' 2>/dev/null <"/proc/$1/cmdline" || true
}

is_headless_server() {
  local cmd
  cmd=$(cmdline_of "$1")
  case $cmd in
    *gliff-server*--stdio*--headless*) return 0 ;;
    *) return 1 ;;
  esac
}

# wl-copy forks a clipboard owner that inherits the caller's stdout. Over
# SSH that owner keeps the channel open until the clipboard changes. Close
# the standard streams, and wait for wl-copy itself (it exits once the owner
# has the bytes) without waiting for the owner. setsid -f -w does that fork
# and wait. Without those options this shell is not a process-group leader,
# so setsid runs wl-copy in place and the shell waits only for that process.
run_detached() {
  # The probe must not read the payload stdin that the caller redirected.
  if setsid -f -w true </dev/null >/dev/null 2>&1; then
    setsid -f -w "$@"
  else
    setsid "$@"
  fi
}

copy_detached() {
  local mime=$1 file=$2
  if [ -n "$mime" ]; then
    run_detached wl-copy --type "$mime" <"$file" >/dev/null 2>&1
  else
    run_detached wl-copy <"$file" >/dev/null 2>&1
  fi
}

clear_detached() {
  run_detached wl-copy --clear </dev/null >/dev/null 2>&1
}

save_text() {
  local tmp=$scratch/saved-text status=0 size
  rm -f "$tmp" "$scratch/restore-text" "$scratch/saved-empty"
  with_timeout wl-paste -n --type text/plain >"$tmp" 2>"$scratch/paste.err" || status=$?
  if [ "$status" -eq 0 ]; then
    size=$(wc -c <"$tmp" | tr -d ' ')
    if [ "$size" -gt 2097152 ]; then
      rm -f "$tmp"
      die "Wayland text clipboard is larger than 2 MiB; refusing to overwrite it"
    fi
    if [ "$size" -eq 0 ]; then
      : >"$scratch/saved-empty"
      rm -f "$tmp"
    else
      : >"$scratch/restore-text"
    fi
    return 0
  fi
  if [ "$status" -eq 1 ]; then
    : >"$scratch/saved-empty"
    rm -f "$tmp"
    return 0
  fi
  rm -f "$tmp"
  die "could not read the Wayland text clipboard (wl-paste status $status); refusing to overwrite it"
}

restore_text() {
  if [ -f "$scratch/restore-text" ] && [ -f "$scratch/saved-text" ]; then
    copy_detached "" "$scratch/saved-text"
  elif [ -f "$scratch/saved-empty" ]; then
    clear_detached
  fi
}

cmd_begin() {
  local run=$1 path=$2
  need_run "$run"
  require_tools
  server_ok "$path"
  mkdir -p "$scratch"
  save_text
  printf 'OK sig=%s display=%s\n' "$HYPRLAND_INSTANCE_SIGNATURE" "$WAYLAND_DISPLAY"
}

cmd_pids() {
  local d pid
  for d in /proc/[0-9]*; do
    [ -r "$d/cmdline" ] || continue
    pid=${d#/proc/}
    if is_headless_server "$pid"; then
      printf 'PID %s\n' "$pid"
    fi
  done
}

cmd_kill() {
  local pid
  for pid in "$@"; do
    case $pid in
      '' | *[!0-9]*) die "refusing non-numeric pid" ;;
    esac
    if is_headless_server "$pid"; then
      kill -9 "$pid" 2>/dev/null || true
      printf 'KILLED %s\n' "$pid"
    else
      printf 'SKIPPED %s\n' "$pid"
    fi
  done
}

cmd_monitors() {
  hyprctl monitors -j | python3 -c 'import json, sys
data = json.load(sys.stdin)
for mon in data:
    print("MON %s %s %s" % (mon.get("name", ""), mon.get("width", 0), mon.get("height", 0)))'
}

cmd_devices() {
  hyprctl devices -j | python3 -c 'import json, sys
data = json.load(sys.stdin)
for board in data.get("keyboards") or []:
    print("DEV %s" % (board.get("name") or ""))'
}

cmd_clip_set_text() {
  local file
  file=$(mktemp)
  printf '%s' "$1" >"$file"
  copy_detached "" "$file"
  rm -f "$file"
  printf 'OK\n'
}

cmd_clip_set_text_b64() {
  local file
  file=$(mktemp)
  python3 -c 'import base64, sys
open(sys.argv[1], "wb").write(base64.b64decode(sys.argv[2]))' "$file" "$1"
  copy_detached text/plain "$file"
  rm -f "$file"
  printf 'OK\n'
}

cmd_clip_get_text() {
  local b64
  b64=$(with_timeout wl-paste -n --type text/plain 2>/dev/null | python3 -c 'import base64, sys
sys.stdout.write(base64.b64encode(sys.stdin.buffer.read()).decode())' || true)
  printf 'B64 %s\n' "$b64"
}

cmd_clip_set_png() {
  local run=$1 file
  need_run "$run"
  mkdir -p "$scratch"
  file=$scratch/host.png
  python3 -c 'import struct, sys, zlib
w, h = 2, 2
pixels = bytes([
    255, 16, 32, 128,   16, 240, 64, 255,
    32, 64, 240, 200,   200, 180, 40, 0,
])
raw = b"".join(b"\x00" + pixels[y * w * 4:(y + 1) * w * 4] for y in range(h))
def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xffffffff)
ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")
open(sys.argv[1], "wb").write(png)
print("PNG %d %d 6 %s" % (w, h, ",".join(str(b) for b in pixels)))' "$file"
  copy_detached image/png "$file"
}

cmd_clip_check_png() {
  local run=$1 file
  need_run "$run"
  mkdir -p "$scratch"
  file=$scratch/pasted.png
  if ! with_timeout wl-paste --type image/png >"$file" 2>/dev/null; then
    printf 'EMPTY\n'
    return 0
  fi
  if [ ! -s "$file" ]; then
    printf 'EMPTY\n'
    return 0
  fi
  python3 -c 'import struct, sys, zlib
data = open(sys.argv[1], "rb").read()
if not data.startswith(b"\x89PNG\r\n\x1a\n"):
    print("BAD not-png")
    sys.exit(0)
pos = 8
w = h = depth = ct = 0
idat = bytearray()
while pos + 8 <= len(data):
    length, kind = struct.unpack(">I4s", data[pos:pos + 8])
    pos += 8
    body = data[pos:pos + length]
    pos += length + 4
    if kind == b"IHDR":
        w, h, depth, ct, _, _, _ = struct.unpack(">IIBBBBB", body)
    elif kind == b"IDAT":
        idat.extend(body)
    elif kind == b"IEND":
        break
bpp = {2: 3, 6: 4}.get(ct)
if depth != 8 or bpp is None or w <= 0 or h <= 0:
    print("BAD unsupported %d %d %d %d" % (w, h, depth, ct))
    sys.exit(0)
raw = zlib.decompress(bytes(idat))
stride = w * bpp
out = bytearray()
prev = bytearray(stride)
def paeth(a, b, c):
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c
idx = 0
for _ in range(h):
    filt = raw[idx]
    idx += 1
    row = bytearray(raw[idx:idx + stride])
    idx += stride
    for i in range(stride):
        left = row[i - bpp] if i >= bpp else 0
        up = prev[i]
        ul = prev[i - bpp] if i >= bpp else 0
        if filt == 1:
            row[i] = (row[i] + left) & 0xff
        elif filt == 2:
            row[i] = (row[i] + up) & 0xff
        elif filt == 3:
            row[i] = (row[i] + ((left + up) >> 1)) & 0xff
        elif filt == 4:
            row[i] = (row[i] + paeth(left, up, ul)) & 0xff
    out.extend(row)
    prev = row
print("PNG %d %d %d %s" % (w, h, ct, ",".join(str(b) for b in out)))' "$file"
}

cmd_clip_set_html_b64() {
  local file
  file=$(mktemp)
  python3 -c 'import base64, sys
open(sys.argv[1], "wb").write(base64.b64decode(sys.argv[2]))' "$file" "$1"
  copy_detached text/html "$file"
  rm -f "$file"
  printf 'OK\n'
}

cmd_clip_get_html() {
  local b64
  b64=$(with_timeout wl-paste -n --type text/html 2>/dev/null | python3 -c 'import base64, sys
sys.stdout.write(base64.b64encode(sys.stdin.buffer.read()).decode())' || true)
  printf 'B64 %s\n' "$b64"
}

hash_file() {
  python3 -c 'import hashlib, sys
print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest())' "$1"
}

cmd_clip_set_octet() {
  local run=$1 file hash
  need_run "$run"
  mkdir -p "$scratch"
  file=$scratch/host-octet
  python3 -c 'import os, sys
open(sys.argv[1], "wb").write(os.urandom(1048576))' "$file"
  hash=$(hash_file "$file")
  copy_detached application/octet-stream "$file"
  printf 'HASH %s octet\n' "$hash"
}

cmd_clip_get_octet() {
  local run=$1 file hash
  need_run "$run"
  mkdir -p "$scratch"
  file=$scratch/pasted-octet
  if ! with_timeout wl-paste --type application/octet-stream >"$file" 2>/dev/null; then
    printf 'EMPTY\n'
    return 0
  fi
  hash=$(hash_file "$file")
  printf 'HASH %s octet\n' "$hash"
}

cmd_offer_tree() {
  local run=$1 root
  need_run "$run"
  mkdir -p "$scratch"
  root=$scratch/from-host
  rm -rf "$root"
  mkdir -p "$root/photos/sub"
  python3 -c 'import os, sys
open(sys.argv[1], "wb").write(os.urandom(65536))' "$root/photos/a.bin"
  printf 'from-host' >"$root/photos/sub/b.txt"
  printf 'solo-host' >"$root/solo.txt"
  python3 -c 'import hashlib, os, sys
root = sys.argv[1]
for dirpath, dirs, names in os.walk(root):
    dirs.sort()
    for name in sorted(names):
        full = os.path.join(dirpath, name)
        if not os.path.isfile(full) or os.path.islink(full):
            continue
        rel = os.path.relpath(full, root).replace(os.sep, "/")
        digest = hashlib.sha256(open(full, "rb").read()).hexdigest()
        print("HASH %s %s" % (digest, rel))
' "$root"
  {
    printf 'file://%s\r\n' "$root/photos"
    printf 'file://%s\r\n' "$root/solo.txt"
  } >"$scratch/uri-list"
  copy_detached text/uri-list "$scratch/uri-list"
}

cmd_hash_uris() {
  local raw
  raw=$(with_timeout wl-paste --type text/uri-list 2>/dev/null || true)
  printf '%s\n' "$raw" | python3 -c 'import hashlib, os, sys
from urllib.parse import unquote, urlparse
paths = []
for line in sys.stdin.read().splitlines():
    line = line.strip()
    if not line.startswith("file:"):
        continue
    path = unquote(urlparse(line).path)
    if path:
        paths.append(path)
def emit(rel, full):
    if os.path.islink(full) or not os.path.isfile(full):
        return
    digest = hashlib.sha256(open(full, "rb").read()).hexdigest()
    print("HASH %s %s" % (digest, rel))
for path in paths:
    base = os.path.basename(path.rstrip("/"))
    if os.path.isfile(path):
        emit(base, path)
    elif os.path.isdir(path):
        for dirpath, dirs, names in os.walk(path):
            dirs.sort()
            for name in sorted(names):
                full = os.path.join(dirpath, name)
                rel = os.path.relpath(full, path).replace(os.sep, "/")
                emit(base + "/" + rel, full)
' 
}

focus_address() {
  hyprctl dispatch "hl.dsp.focus({ window = \"address:$1\" })" >/dev/null 2>&1 \
    || hyprctl dispatch focuswindow "address:$1" >/dev/null 2>&1
}

move_cursor() {
  hyprctl dispatch "hl.dsp.cursor.move({ x = $1, y = $2 })" >/dev/null 2>&1 \
    || hyprctl dispatch movecursor "$1" "$2" >/dev/null 2>&1 \
    || true
}

cmd_type_begin() {
  local run=$1 term typed ready pid info addr x y w h
  need_run "$run"
  mkdir -p "$scratch"
  if command -v foot >/dev/null 2>&1; then
    term=foot
  elif command -v kitty >/dev/null 2>&1; then
    term=kitty
  else
    die "typing needs foot or kitty on the Linux host"
  fi
  hyprctl activewindow -j 2>/dev/null | python3 -c 'import json, sys
try:
    window = json.load(sys.stdin)
except Exception:
    window = {}
print(window.get("address") or "")
' >"$scratch/focus-before" || true
  hyprctl cursorpos 2>/dev/null | python3 -c 'import sys
text = sys.stdin.read().replace(",", " ")
parts = text.split()
if len(parts) >= 2:
    print("%d %d" % (int(float(parts[0])), int(float(parts[1]))))
' >"$scratch/cursor-before" || true
  typed=$scratch/typed.txt
  ready=$scratch/type.ready
  : >"$typed"
  rm -f "$ready"
  if command -v setsid >/dev/null 2>&1; then
    launch=(setsid)
  else
    launch=(nohup)
  fi
  # Put the pty in non-canonical mode so characters reach typed.txt without
  # waiting for Enter or EOF, and signal type.ready once stty has taken effect.
  if [ "$term" = foot ]; then
    # shellcheck disable=SC2016
    "${launch[@]}" foot -T gliff-e2e-type sh -c 'stty -icanon -echo min 1 time 0; : > "$2"; exec cat > "$1"' _ "$typed" "$ready" >/dev/null 2>&1 </dev/null &
  else
    # shellcheck disable=SC2016
    "${launch[@]}" kitty --title gliff-e2e-type sh -c 'stty -icanon -echo min 1 time 0; : > "$2"; exec cat > "$1"' _ "$typed" "$ready" >/dev/null 2>&1 </dev/null &
  fi
  pid=$!
  printf '%s\n' "$pid" >"$scratch/type.pid"
  info=
  for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    if [ -z "$info" ]; then
      info=$(hyprctl clients -j | python3 -c 'import json, sys
clients = json.load(sys.stdin)
for client in clients:
    if client.get("title") == "gliff-e2e-type":
        at = client.get("at") or [0, 0]
        size = client.get("size") or [0, 0]
        print("%s %d %d %d %d" % (client.get("address") or "", int(at[0]), int(at[1]), int(size[0]), int(size[1])))
        break
')
    fi
    if [ -n "$info" ] && [ -f "$ready" ]; then
      break
    fi
    sleep 0.25
  done
  if [ -z "$info" ]; then
    cmd_type_end "$run"
    die "the typing terminal did not appear"
  fi
  if [ ! -f "$ready" ]; then
    cmd_type_end "$run"
    die "the typing terminal pty did not become ready"
  fi
  read -r addr x y w h <<EOF
$info
EOF
  focus_address "$addr" || die "could not focus the typing terminal"
  move_cursor $((x + w / 2)) $((y + h / 2))
  printf 'OK pid=%s\n' "$pid"
}

cmd_type_get() {
  local run=$1
  need_run "$run"
  [ -f "$scratch/typed.txt" ] || die "no typed file"
  python3 -c 'import base64, sys
sys.stdout.write("B64 " + base64.b64encode(open(sys.argv[1], "rb").read()).decode() + "\n")' \
    "$scratch/typed.txt"
}

cmd_type_end() {
  local run=$1 pid cmd addr
  need_run "$run"
  if [ -f "$scratch/type.pid" ]; then
    pid=$(tr -cd '0-9' <"$scratch/type.pid")
    if [ -n "$pid" ]; then
      cmd=$(cmdline_of "$pid")
      case $cmd in
        *gliff-e2e-type*) kill "$pid" 2>/dev/null || true ;;
      esac
    fi
    rm -f "$scratch/type.pid"
  fi
  if [ -f "$scratch/focus-before" ]; then
    addr=$(tr -d '[:space:]' <"$scratch/focus-before")
    if [ -n "$addr" ]; then
      focus_address "$addr" || true
    fi
  fi
  if [ -f "$scratch/cursor-before" ]; then
    cx=
    cy=
    read -r cx cy <"$scratch/cursor-before" || true
    if [ -n "${cx:-}" ] && [ -n "${cy:-}" ]; then
      move_cursor "$cx" "$cy"
    fi
  fi
  printf 'OK\n'
}

# Headless outputs this run added. Names that were already on the session
# are left alone, and so is anything that is not a gliff-* output.
remove_new_outputs() {
  hyprctl monitors -j 2>/dev/null | python3 -c 'import json, sys
before = set(sys.argv[1:])
safe = set("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._-")
try:
    data = json.load(sys.stdin)
except Exception:
    data = []
for mon in data or []:
    name = str((mon or {}).get("name") or "")
    if not name.startswith("gliff-"):
        continue
    rest = name[6:]
    if not rest or any(c not in safe for c in rest):
        continue
    if name in before:
        continue
    print(name)
' _ "$@" | while IFS= read -r name; do
    [ -n "$name" ] || continue
    hyprctl output remove "$name" >/dev/null 2>&1 || true
  done
}

cmd_cleanup() {
  local run=$1
  shift
  need_run "$run"
  local pids=() before=() seen=0 arg
  for arg in "$@"; do
    if [ "$arg" = "--" ]; then
      seen=1
      continue
    fi
    if [ "$seen" -eq 1 ]; then
      before+=("$arg")
    else
      pids+=("$arg")
    fi
  done
  if [ -d "$scratch" ]; then
    cmd_type_end "$run" >/dev/null || true
    if [ "${#pids[@]}" -gt 0 ]; then
      cmd_kill "${pids[@]}" || true
    fi
    if [ "$seen" -eq 1 ]; then
      remove_new_outputs "${before[@]}" || true
    fi
    restore_text || printf 'ERR restore failed\n' >&2
    rm -rf "$scratch"
  else
    if [ "${#pids[@]}" -gt 0 ]; then
      cmd_kill "${pids[@]}" || true
    fi
    if [ "$seen" -eq 1 ]; then
      remove_new_outputs "${before[@]}" || true
    fi
  fi
  rmdir "$HOME/.cache/gliff-win-e2e" 2>/dev/null || true
  printf 'OK\n'
}

if [ "${GLIFF_E2E_SOURCE_ONLY:-}" = 1 ]; then
  # shellcheck disable=SC2317
  return 0 2>/dev/null || exit 0
fi

enter_session
cmd=${1:-}
shift || true
case $cmd in
  begin) [ "$#" -eq 2 ] || die "begin RUNID SERVER"; cmd_begin "$@" ;;
  pids) cmd_pids ;;
  kill) [ "$#" -ge 1 ] || die "kill PID"; cmd_kill "$@" ;;
  monitors) cmd_monitors ;;
  devices) cmd_devices ;;
  clip-set-text) [ "$#" -eq 1 ] || die "clip-set-text TEXT"; cmd_clip_set_text "$1" ;;
  clip-set-text-b64) [ "$#" -eq 1 ] || die "clip-set-text-b64 B64"; cmd_clip_set_text_b64 "$1" ;;
  clip-get-text) cmd_clip_get_text ;;
  clip-set-png) [ "$#" -eq 1 ] || die "clip-set-png RUNID"; cmd_clip_set_png "$1" ;;
  clip-check-png) [ "$#" -eq 1 ] || die "clip-check-png RUNID"; cmd_clip_check_png "$1" ;;
  clip-set-html-b64) [ "$#" -eq 1 ] || die "clip-set-html-b64 B64"; cmd_clip_set_html_b64 "$1" ;;
  clip-get-html) cmd_clip_get_html ;;
  clip-set-octet) [ "$#" -eq 1 ] || die "clip-set-octet RUNID"; cmd_clip_set_octet "$1" ;;
  clip-get-octet) [ "$#" -eq 1 ] || die "clip-get-octet RUNID"; cmd_clip_get_octet "$1" ;;
  offer-tree) [ "$#" -eq 1 ] || die "offer-tree RUNID"; cmd_offer_tree "$1" ;;
  hash-uris) cmd_hash_uris ;;
  type-begin) [ "$#" -eq 1 ] || die "type-begin RUNID"; cmd_type_begin "$1" ;;
  type-get) [ "$#" -eq 1 ] || die "type-get RUNID"; cmd_type_get "$1" ;;
  type-end) [ "$#" -eq 1 ] || die "type-end RUNID"; cmd_type_end "$1" ;;
  cleanup) [ "$#" -ge 1 ] || die "cleanup RUNID"; cmd_cleanup "$@" ;;
  *) die "unknown command" ;;
esac
