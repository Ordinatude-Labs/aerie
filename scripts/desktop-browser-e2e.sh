#!/bin/sh
# Prove that the browser client draws a picture.
#
# `scripts/desktop-e2e.sh` proves that a real desktop answers RFB and that the
# hub route delivers the first RFB frame. It stops one step short of the screen:
# nobody has shown that a browser decodes the stream and paints pixels. This
# script closes that gap.
#
# It uses the same wiring as `desktop-e2e.sh` from
# `scripts/lib-desktop-e2e.sh`: a local desktop that answers RFB, a hub on
# loopback with an API listener, an enrolled agent, a session row, and a
# one-use ticket. It then serves the real interface with the Vite dev server,
# proxies the desktop route to the hub, and drives Chromium through
# Playwright. The page is the real application route, so the real panel, the
# real socket client, and the real decoder are what run.
#
# The check fails when the canvas is blank or holds one colour. It reads the
# canvas pixels back and counts distinct colours. It writes a PNG screenshot
# and prints its path and size, so a person can look at the picture.
#
# The ticket is passed to Playwright in the environment. It is never printed.
#
# Usage: scripts/desktop-browser-e2e.sh [--keep]
#
# Exit code 0 means a browser drew a picture, or that the check was skipped
# because a container runtime, the image, or the Playwright browser is not
# available here.
set -eu

prog=desktop-browser-e2e.sh
keep=${KEEP:-0}
case "${1:-}" in
  --keep) keep=1 ;;
  -h|--help)
    # Print the leading comment block and stop at the first line of code.
    awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"
    exit 0
    ;;
  "") ;;
  *) echo "$prog: unknown argument: $1" >&2; exit 2 ;;
esac

# shellcheck source=lib-desktop-e2e.sh
. "$(dirname "$0")/lib-desktop-e2e.sh"
dsk_init || exit 0
dsk_scratch

ui="$root/ui"

# The browser is a download, not a build step, so a machine without it skips the
# check instead of failing it.
if [ ! -x "$ui/node_modules/.bin/playwright" ]; then
  echo "$prog: Playwright is not installed in ui/; skipped"
  echo "$prog: install it with: (cd ui && npm install && npx playwright install chromium)"
  exit 0
fi
if ! ( cd "$ui" && node -e 'const { chromium } = require("@playwright/test");
process.exit(require("node:fs").existsSync(chromium.executablePath()) ? 0 : 1)' ); then
  echo "$prog: the Playwright chromium browser is not installed; skipped"
  echo "$prog: install it with: (cd ui && npx playwright install chromium)"
  exit 0
fi

# A local session proves the image and the RFB server before the longer browser
# run. It also gives the same skip behaviour as `desktop-e2e.sh`.
if dsk_start_local_desktop; then
  :
else
  status=$?
  [ "$status" -eq 3 ] && exit 0
  exit "$status"
fi
dsk_wait_for_greeting
dsk_stop_local_desktop

# The page must name its own origin, and that origin must be the one the hub
# allows. The dev server runs on a free loopback port for that reason.
ui_port=$(dsk_free_port)
origin="http://127.0.0.1:$ui_port"

containers_before=$(dsk_containers)

dsk_start_hub "$origin"
dsk_enrol_agent
dsk_api_key desktop-browser-e2e
# The session is opened with `--input`, because the agent refuses every browser
# frame for a view-only session, and the RFB handshake needs client frames: a
# `SetPixelFormat` and a `FramebufferUpdateRequest` go from the page to the
# agent. The page itself stays in its default view-only mode, so it sends no
# keystroke and no pointer event; only the protocol control messages travel.
dsk_open_session "$machine" --input
dsk_issue_ticket "$session"

# The dev server is the binary behind `npm run dev`. The route goes to the hub
# through the proxy in ui/vite.config.ts, so the page keeps one origin and the
# browser sends that origin on the WebSocket upgrade.
dsk_step "serve the interface on $origin"
( cd "$ui" && exec env AERIE_DESKTOP_PROXY="http://127.0.0.1:$api_port" \
    "$ui/node_modules/.bin/vite" --host 127.0.0.1 --port "$ui_port" --strictPort ) \
  >"$dir/vite.log" 2>&1 &
extra_pids=$!
if ! dsk_wait_for_port "$ui_port"; then
  echo "$prog: the dev server did not listen on 127.0.0.1:$ui_port" >&2
  sed -n '1,40p' "$dir/vite.log" >&2 || true
  exit 1
fi

shot="$dir/desktop-browser-e2e.png"
dsk_step "drive chromium against $origin/desktop/$session"
if ( cd "$ui" && env \
    AERIE_DESKTOP_URL="$origin" \
    AERIE_DESKTOP_SESSION="$session" \
    AERIE_DESKTOP_TICKET="$ticket" \
    AERIE_DESKTOP_SHOT="$shot" \
    "$ui/node_modules/.bin/playwright" test --config playwright.config.ts ) \
  >"$dir/playwright.log" 2>&1
then
  status=0
else
  status=$?
fi

# The log holds the pixel line, the failure, and no ticket.
cat "$dir/playwright.log"

if [ "$status" -ne 0 ]; then
  case "$(cat "$dir/playwright.log")" in
    *"Executable doesn't exist"*|*"playwright install"*)
      echo "$prog: the Playwright browser is not available here; skipped"
      exit 0
      ;;
  esac
  echo "$prog: the browser did not draw a picture" >&2
  if [ -s "$dir/vite.log" ]; then
    echo "$prog: dev server log:" >&2
    sed -n '1,40p' "$dir/vite.log" >&2 || true
  fi
  echo "$prog: hub log:" >&2
  sed -n '1,40p' "$dir/serve.log" >&2 || true
  echo "$prog: agent log:" >&2
  sed -n '1,60p' "$dir/agent.log" >&2 || true
  exit 1
fi

if [ ! -f "$shot" ]; then
  echo "$prog: the check passed but wrote no screenshot" >&2
  exit 1
fi
# Keep the scratch directory, because the picture is the artifact a person
# looks at.
dsk_keep_dir=1
bytes=$(wc -c <"$shot" | tr -d ' ')
width_height=$(python3 - "$shot" <<'PY'
import struct, sys
with open(sys.argv[1], "rb") as handle:
    head = handle.read(24)
if head[:8] != b"\x89PNG\r\n\x1a\n":
    print("not a png")
else:
    print("%dx%d" % struct.unpack(">II", head[16:24]))
PY
)
echo "$prog: screenshot $shot"
echo "$prog: screenshot is $bytes bytes, $width_height"

# The browser closed the socket, so the hub sent `desktop.closed`, the agent
# stopped the container, and the display lock is gone. Wait for that, then
# prove it.
dsk_step "stop the hub desktop and check that nothing is left"
dsk_wait_for_release
"$hub_bin" --data-dir "$hubdir" desktop close "$session" \
  --reason "the browser end-to-end check finished" >/dev/null

dsk_stop_servers
dsk_check_containers

echo "$prog: a real browser decoded the desktop stream and drew a picture"
