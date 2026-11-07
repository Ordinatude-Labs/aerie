#!/bin/sh
# Starts an Aerie desktop artefact and checks that its window exists.
#
# Usage: installer/desktop/smoke.sh <binary, AppDir/AppRun, or AppImage>
#
# The check is the window and not the exit code, because the application is a
# window: a process that starts and draws nothing has not started. The script
# waits up to 30 seconds for a new X window whose name is "Aerie" and whose
# _NET_WM_PID is the process it started, prints that line, then stops the
# process. It needs DISPLAY. It starts no hub and leaves nothing behind.
#
# The window must be new, and it must be this process's. A window that was
# already on the display belongs to an earlier run, and accepting it would pass
# a binary that never drew anything.
#
# The log of the run is at target/desktop-smoke/.
set -eu

prog=smoke.sh
deadline=30
root=$(cd "$(dirname "$0")/../.." && pwd)

case "${1:-}" in
  -h|--help)
    sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'
    exit 0
    ;;
esac
if [ $# -ne 1 ]; then
  echo "$prog: usage: $prog <binary or AppImage>" >&2
  exit 2
fi
if [ ! -x "$1" ]; then
  echo "$prog: not executable: $1" >&2
  exit 2
fi
if [ -z "${DISPLAY:-}" ]; then
  echo "$prog: DISPLAY is not set; a window needs a display" >&2
  exit 2
fi
for tool in xwininfo xprop; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "$prog: $tool is not installed; this check reads the window tree" >&2
    exit 2
  fi
done

logs=$root/target/desktop-smoke
mkdir -p "$logs"
out=$logs/stdout.log
err=$logs/stderr.log

aerie_windows() {
  xwininfo -root -tree 2>/dev/null | grep '"Aerie"' || true
}

before=$(aerie_windows | awk '{print $1}' | tr '\n' ' ')

pid=""
cleanup() {
  if [ -n "$pid" ]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  fi
}
# One trap only: an EXIT trap is the one `dash` has, and a second one replaces
# the first.
trap cleanup EXIT

"$1" >"$out" 2>"$err" &
pid=$!

waited=0
while [ "$waited" -lt "$deadline" ]; do
  for id in $(aerie_windows | awk '{print $1}'); do
    case " $before " in
      *" $id "*) continue ;;
    esac
    owner=$(xprop -id "$id" _NET_WM_PID 2>/dev/null | sed -n 's/.*= \([0-9][0-9]*\).*/\1/p')
    if [ "$owner" = "$pid" ]; then
      line=$(aerie_windows | grep "^[[:space:]]*$id " | sed 's/^ *//')
      echo "$prog: window found after ${waited}s: $line"
      exit 0
    fi
  done
  if ! kill -0 "$pid" 2>/dev/null; then
    echo "$prog: the process exited before it drew a window" >&2
    sed -n '1,20p' "$err" >&2
    exit 1
  fi
  sleep 1
  waited=$((waited + 1))
done

echo "$prog: no new window titled \"Aerie\" owned by pid $pid after ${deadline}s" >&2
aerie_windows | sed -n '1,20p' >&2
sed -n '1,20p' "$err" >&2
exit 1
