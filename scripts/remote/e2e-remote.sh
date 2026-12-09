#!/bin/bash
# Remote half of scripts/e2e.ps1. The Windows script pipes this file to
# `ssh -T -o BatchMode=yes -- HOST bash -s -- <command> ...`.
# It uses the newest Hyprland socket for this user, talks to that session
# with wl-copy, wl-paste and hyprctl, and removes its scratch directory
# on cleanup. It does not start a nested compositor.
set -euo pipefail

die() {
  printf 'ERR %s\n' "$*" >&2
  exit 1
}

enter_session() {
  local uid dir sock lock
  uid=$(id -u)
  XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$uid}
  export XDG_RUNTIME_DIR
  if [ -z "${HYPRLAND_INSTANCE_SIGNATURE:-}" ]; then
    dir=$XDG_RUNTIME_DIR/hypr
    # shellcheck disable=SC2012
    sock=$(ls -td "$dir"/*/.socket.sock 2>/dev/null | head -n 1 || true)
    [ -n "$sock" ] || die "no Hyprland socket under $dir"
    HYPRLAND_INSTANCE_SIGNATURE=$(basename "$(dirname "$sock")")
    export HYPRLAND_INSTANCE_SIGNATURE
  fi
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
  tr '\0' ' ' <"/proc/$1/cmdline" 2>/dev/null || true
}

is_headless_server() {
  local cmd
  cmd=$(cmdline_of "$1")
  case $cmd in
    *gliff-server*--stdio*--headless*) return 0 ;;
    *) return 1 ;;
  esac
}

with_timeout() {
  if command -v timeout >/dev/null 2>&1; then
    timeout 2 "$@"
  else
    "$@"
  fi
}

save_text() {
  local tmp size
  tmp=$scratch/saved-text
  rm -f "$tmp" "$scratch/restore-text"
  if with_timeout wl-paste -n --type text/plain >"$tmp" 2>/dev/null; then
    size=$(wc -c <"$tmp")
    if [ "$size" -gt 0 ] && [ "$size" -le 2097152 ]; then
      : >"$scratch/restore-text"
    else
      rm -f "$tmp"
    fi
  else
    rm -f "$tmp"
  fi
}

restore_text() {
  if [ -f "$scratch/restore-text" ] && [ -f "$scratch/saved-text" ]; then
    wl-copy <"$scratch/saved-text" || true
  else
    wl-copy --clear >/dev/null 2>&1 || true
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
  printf '%s' "$1" | wl-copy
  printf 'OK\n'
}

cmd_clip_get_text() {
  local b64
  b64=$(with_timeout wl-paste -n --type text/plain 2>/dev/null | python3 -c 'import base64, sys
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
  wl-copy --type application/octet-stream <"$file"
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
  } | wl-copy --type text/uri-list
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
  local run=$1 term typed pid info addr x y w h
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
  : >"$typed"
  if command -v setsid >/dev/null 2>&1; then
    launch=(setsid)
  else
    launch=(nohup)
  fi
  if [ "$term" = foot ]; then
    # shellcheck disable=SC2016
    "${launch[@]}" foot -T gliff-e2e-type sh -c 'cat > "$1"' _ "$typed" >/dev/null 2>&1 </dev/null &
  else
    # shellcheck disable=SC2016
    "${launch[@]}" kitty --title gliff-e2e-type sh -c 'cat > "$1"' _ "$typed" >/dev/null 2>&1 </dev/null &
  fi
  pid=$!
  printf '%s\n' "$pid" >"$scratch/type.pid"
  info=
  for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    info=$(hyprctl clients -j | python3 -c 'import json, sys
clients = json.load(sys.stdin)
for client in clients:
    if client.get("title") == "gliff-e2e-type":
        at = client.get("at") or [0, 0]
        size = client.get("size") or [0, 0]
        print("%s %d %d %d %d" % (client.get("address") or "", int(at[0]), int(at[1]), int(size[0]), int(size[1])))
        break
')
    if [ -n "$info" ]; then
      break
    fi
    sleep 0.25
  done
  if [ -z "$info" ]; then
    cmd_type_end "$run"
    die "the typing terminal did not appear"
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

cmd_cleanup() {
  local run=$1
  shift
  need_run "$run"
  if [ -d "$scratch" ]; then
    cmd_type_end "$run" >/dev/null || true
    if [ "$#" -gt 0 ]; then
      cmd_kill "$@" || true
    fi
    restore_text || true
    rm -rf "$scratch"
  elif [ "$#" -gt 0 ]; then
    cmd_kill "$@" || true
  fi
  printf 'OK\n'
}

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
  clip-get-text) cmd_clip_get_text ;;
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
