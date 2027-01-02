#!/bin/bash
# Instance selection and detached wl-copy, with stand-ins. No Hyprland session.
set -euo pipefail

fail() {
  printf 'FAIL %s\n' "$*" >&2
  exit 1
}

wait_trace() {
  local want=$1
  local _
  for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    if grep -qx -- "$want" "$TRACE"; then
      return 0
    fi
    sleep 0.05
  done
  return 1
}

root=$(cd "$(dirname "$0")/../.." && pwd)
helper=$root/scripts/remote/e2e-remote.sh
[ -f "$helper" ] || fail "missing $helper"
command -v timeout >/dev/null 2>&1 || fail "timeout is not installed"
command -v python3 >/dev/null 2>&1 || fail "python3 is not installed"

tmp=$(mktemp -d)
live_pid=
cleanup() {
  if [ -n "${live_pid:-}" ]; then
    kill "$live_pid" 2>/dev/null || true
    wait "$live_pid" 2>/dev/null || true
  fi
  rm -rf "$tmp"
}
trap cleanup EXIT

sleep_bin=$(command -v sleep)
python3 -c 'import os, sys; os.execv(sys.argv[1], ["Hyprland", "120"])' "$sleep_bin" &
live_pid=$!
cmd=$(tr '\0' ' ' </proc/"$live_pid"/cmdline || true)
case $cmd in
  *Hyprland*) ;;
  *) fail "could not start a process whose cmdline contains Hyprland ($cmd)" ;;
esac

xdg=$tmp/run
export XDG_RUNTIME_DIR=$xdg
export HOME=$tmp/home
export PATH="$tmp/bin:$PATH"
export TRACE=$tmp/trace
export OK_FILE=$tmp/ok
export PASTE_TEXT='user clipboard'
export PASTE_STATUS=0
mkdir -p "$xdg/hypr" "$HOME" "$tmp/bin"
: >"$TRACE"
: >"$OK_FILE"

make_instance() {
  local sig=$1 pidline=$2
  local dir=$xdg/hypr/$sig
  mkdir -p "$dir"
  python3 -c 'import socket, sys
s = socket.socket(socket.AF_UNIX)
s.bind(sys.argv[1])
' "$dir/.socket.sock"
  printf '%s\nwayland-test\n' "$pidline" >"$dir/hyprland.lock"
}

make_instance aaa-stale 999999
make_instance zzz-live "$live_pid"
# Newer than the live socket on purpose. Selection must not follow mtime.
touch "$xdg/hypr/aaa-stale/.socket.sock"

cat >"$tmp/bin/hyprctl" <<'EOF'
#!/bin/bash
sig=${HYPRLAND_INSTANCE_SIGNATURE:-}
if [ "${1:-}" = output ] && [ "${2:-}" = remove ]; then
  printf 'REMOVE %s\n' "${3:-}" >>"${TRACE:?}"
  exit 0
fi
if [ -n "${OK_FILE:-}" ] && grep -qxF -- "$sig" "$OK_FILE"; then
  if [ "${1:-}" = monitors ] && [ -n "${MONITORS_JSON:-}" ] && [ -f "$MONITORS_JSON" ]; then
    cat "$MONITORS_JSON"
    exit 0
  fi
  printf '[]\n'
  exit 0
fi
printf 'not live\n' >&2
exit 1
EOF

cat >"$tmp/bin/wl-copy" <<'EOF'
#!/bin/bash
trace=${TRACE:?}
if [ "${1:-}" = "--clear" ]; then
  printf 'CLEAR\n' >>"$trace"
  exit 0
fi
# A command substitution replaces fd 1, so duplicate the real stdout first.
exec 3>&1
dest=$(readlink -f /proc/self/fd/3 || true)
exec 3>&-
if [ "$dest" != /dev/null ]; then
  sleep 8
fi
data=$(cat)
printf 'COPY %s\n' "$data" >>"$trace"
EOF

cat >"$tmp/bin/wl-paste" <<'EOF'
#!/bin/bash
trace=${TRACE:?}
printf 'PASTE\n' >>"$trace"
if [ "${PASTE_STATUS:-0}" -ne 0 ]; then
  exit "$PASTE_STATUS"
fi
if [ -n "${PASTE_FILE:-}" ] && [ -f "$PASTE_FILE" ]; then
  cat "$PASTE_FILE"
  exit 0
fi
printf '%s' "${PASTE_TEXT:-}"
exit 0
EOF
chmod +x "$tmp/bin/hyprctl" "$tmp/bin/wl-copy" "$tmp/bin/wl-paste"

export GLIFF_E2E_SOURCE_ONLY=1
# shellcheck disable=SC1090
source "$helper"

printf '%s\n' zzz-live >"$OK_FILE"
unset HYPRLAND_INSTANCE_SIGNATURE
unset GLIFF_E2E_HYPR_SIG
enter_session
[ "$HYPRLAND_INSTANCE_SIGNATURE" = zzz-live ] \
  || fail "newest stale socket was chosen ($HYPRLAND_INSTANCE_SIGNATURE)"
[ "$WAYLAND_DISPLAY" = wayland-test ] \
  || fail "WAYLAND_DISPLAY was not read from the lock file"

printf '%s\n' aaa-stale zzz-live >"$OK_FILE"
unset HYPRLAND_INSTANCE_SIGNATURE
unset GLIFF_E2E_HYPR_SIG
enter_session
[ "$HYPRLAND_INSTANCE_SIGNATURE" = zzz-live ] \
  || fail "answered in sort order ($HYPRLAND_INSTANCE_SIGNATURE); the running Hyprland pid should be preferred"

printf '%s\n' aaa-stale zzz-live >"$OK_FILE"
HYPRLAND_INSTANCE_SIGNATURE=aaa-stale
unset GLIFF_E2E_HYPR_SIG
enter_session
[ "$HYPRLAND_INSTANCE_SIGNATURE" = aaa-stale ] \
  || fail "an answering HYPRLAND_INSTANCE_SIGNATURE was ignored"

printf '%s\n' zzz-live >"$OK_FILE"
HYPRLAND_INSTANCE_SIGNATURE=aaa-stale
unset GLIFF_E2E_HYPR_SIG
enter_session
[ "$HYPRLAND_INSTANCE_SIGNATURE" = zzz-live ] \
  || fail "a silent HYPRLAND_INSTANCE_SIGNATURE was kept ($HYPRLAND_INSTANCE_SIGNATURE)"

printf '%s\n' zzz-live >"$OK_FILE"
export GLIFF_E2E_HYPR_SIG=zzz-live
HYPRLAND_INSTANCE_SIGNATURE=aaa-stale
enter_session
[ "$HYPRLAND_INSTANCE_SIGNATURE" = zzz-live ] \
  || fail "GLIFF_E2E_HYPR_SIG was not used"
unset GLIFF_E2E_HYPR_SIG
unset HYPRLAND_INSTANCE_SIGNATURE

if bash -c '
  set -euo pipefail
  export GLIFF_E2E_SOURCE_ONLY=1
  # shellcheck disable=SC1090
  source "$1"
  export GLIFF_E2E_HYPR_SIG=aaa-stale
  unset HYPRLAND_INSTANCE_SIGNATURE
  enter_session
' bash "$helper" >/dev/null 2>&1; then
  fail "an explicit signature that does not answer must fail"
fi

payload=$tmp/payload
printf 'hello' >"$payload"
if timeout 2 "$tmp/bin/wl-copy" <"$payload" >"$tmp/held-out" 2>/dev/null; then
  fail "the stand-in wl-copy should hold a live stdout"
fi
: >"$TRACE"
start=$(date +%s)
copy_detached "" "$payload"
for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
  if grep -qx 'COPY hello' "$TRACE"; then
    break
  fi
  sleep 0.05
done
end=$(date +%s)
grep -qx 'COPY hello' "$TRACE" || fail "detached wl-copy did not record stdin"
[ $((end - start)) -le 2 ] || fail "copy_detached did not return before the stand-in sleep"

printf '%s\n' zzz-live >"$OK_FILE"
unset HYPRLAND_INSTANCE_SIGNATURE
unset GLIFF_E2E_HYPR_SIG
export PASTE_TEXT='user clipboard'
export PASTE_STATUS=0
: >"$TRACE"
enter_session >/dev/null
cmd_begin testrun /bin/true >/dev/null
cmd_clip_set_text 'e2e-from-host' >/dev/null
cmd_cleanup testrun >/dev/null
wait_trace 'COPY user clipboard' || fail "the saved clipboard was not restored"
expected=$'PASTE\nCOPY e2e-from-host\nCOPY user clipboard'
actual=$(cat "$TRACE")
[ "$actual" = "$expected" ] \
  || fail "clipboard was not saved before the write and restored after: [$actual]"
[ ! -e "$HOME/.cache/gliff-win-e2e" ] || fail "empty cache parent was left behind"

export PASTE_STATUS=1
: >"$TRACE"
cmd_begin emptyrun /bin/true >/dev/null
cmd_clip_set_text 'e2e-from-host' >/dev/null
cmd_cleanup emptyrun >/dev/null
wait_trace 'CLEAR' || fail "an empty clipboard was not cleared on restore"
expected=$'PASTE\nCOPY e2e-from-host\nCLEAR'
actual=$(cat "$TRACE")
[ "$actual" = "$expected" ] \
  || fail "an empty clipboard should be cleared on restore: [$actual]"
[ ! -e "$HOME/.cache/gliff-win-e2e" ] || fail "empty cache parent was left behind after the empty restore"

export PASTE_STATUS=2
: >"$TRACE"
err=$(
  bash -c '
    set -euo pipefail
    export GLIFF_E2E_SOURCE_ONLY=1
    # shellcheck disable=SC1090
    source "$1"
    enter_session
    cmd_begin failrun /bin/true
  ' bash "$helper" 2>&1 || true
)
case $err in
  *refusing\ to\ overwrite*) ;;
  *) fail "a failed clipboard read should refuse to overwrite, got: $err" ;;
esac
if grep -q '^COPY ' "$TRACE"; then
  fail "a failed clipboard read wrote the clipboard"
fi

noise=$(cmdline_of 999999999 2>&1 || true)
[ -z "$noise" ] || fail "cmdline_of was noisy for a missing pid: $noise"

export PASTE_STATUS=0
export PASTE_TEXT='user clipboard'
printf '%s\n' zzz-live >"$OK_FILE"
unset HYPRLAND_INSTANCE_SIGNATURE
unset GLIFF_E2E_HYPR_SIG
monitors=$tmp/monitors.json
cat >"$monitors" <<'EOF'
[
  {"name": "DP-1", "width": 1920, "height": 1080},
  {"name": "gliff-0", "width": 800, "height": 600},
  {"name": "gliff-1", "width": 2960, "height": 1864},
  {"name": "gliff-2", "width": 2960, "height": 1864},
  {"name": "HDMI-A-1", "width": 1280, "height": 720},
  {"name": "gliff-bad name", "width": 1, "height": 1}
]
EOF
export MONITORS_JSON=$monitors
: >"$TRACE"
enter_session >/dev/null
cmd_begin outputs /bin/true >/dev/null
cmd_cleanup outputs -- DP-1 gliff-0 >/dev/null
removes=$(grep '^REMOVE ' "$TRACE" || true)
expected=$'REMOVE gliff-1\nREMOVE gliff-2'
[ "$removes" = "$expected" ] \
  || fail "cleanup removed the wrong outputs: [$removes]"
: >"$TRACE"
cmd_begin outputs2 /bin/true >/dev/null
cmd_cleanup outputs2 >/dev/null
if grep -q '^REMOVE ' "$TRACE"; then
  fail "cleanup without a before-list removed an output"
fi
unset MONITORS_JSON

# Exercise PNG, base64 text, and HTML helpers against the stand-in wl-copy/wl-paste.
: >"$TRACE"
enter_session >/dev/null
cmd_begin media /bin/true >/dev/null
png_set=$(cmd_clip_set_png media)
export PASTE_FILE=$HOME/.cache/gliff-win-e2e/media/host.png
png_got=$(cmd_clip_check_png media)
unset PASTE_FILE
[ "$png_set" = "PNG 2 2 6 255,16,32,128,16,240,64,255,32,64,240,200,200,180,40,0" ] \
  || fail "unexpected clip-set-png output: [$png_set]"
[ "$png_got" = "$png_set" ] \
  || fail "clip-check-png did not decode host.png back identically: [$png_got]"

b64_html=$(python3 -c 'import base64; print(base64.b64encode("<p>café 日本 😀</p>".encode()).decode())')
cmd_clip_set_html_b64 "$b64_html" >/dev/null
export PASTE_TEXT='<p>café 日本 😀</p>'
html_got=$(cmd_clip_get_html)
[ "$html_got" = "B64 $b64_html" ] \
  || fail "clip-get-html mismatch: [$html_got]"

b64_text=$(python3 -c 'import base64; print(base64.b64encode("line one\nline two 😀\n".encode()).decode())')
cmd_clip_set_text_b64 "$b64_text" >/dev/null
cmd_cleanup media >/dev/null
[ ! -e "$HOME/.cache/gliff-win-e2e/media" ] || fail "media scratch was left behind"

# Verify non-canonical pty capture delivers characters without Enter or EOF.
python3 -c 'import os, pty, subprocess, sys, time
typed, ready = sys.argv[1], sys.argv[2]
master, slave = pty.openpty()
proc = subprocess.Popen(
    ["sh", "-c", "stty -icanon -echo min 1 time 0; : > \"$2\"; exec cat > \"$1\"", "_", typed, ready],
    stdin=slave, stdout=slave, stderr=slave, close_fds=True,
)
os.close(slave)
try:
    deadline = time.monotonic() + 5.0
    while not os.path.exists(ready) and time.monotonic() < deadline:
        time.sleep(0.02)
    assert os.path.exists(ready), "type.ready was not created"
    os.write(master, b"gliffe2e")
    deadline = time.monotonic() + 5.0
    while time.monotonic() < deadline:
        if open(typed, "rb").read() == b"gliffe2e":
            break
        time.sleep(0.02)
    got = open(typed, "rb").read()
    assert got == b"gliffe2e", "got %r" % (got,)
    os.write(master, b"burst99")
    deadline = time.monotonic() + 5.0
    while time.monotonic() < deadline:
        if open(typed, "rb").read() == b"gliffe2eburst99":
            break
        time.sleep(0.02)
    got = open(typed, "rb").read()
    assert got == b"gliffe2eburst99", "got %r" % (got,)
finally:
    os.close(master)
    proc.terminate()
    proc.wait(timeout=5)
' "$tmp/pty-typed.txt" "$tmp/pty-ready"

printf 'PASS e2e-remote\n'
