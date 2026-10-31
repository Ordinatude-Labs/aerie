#!/bin/sh
# Start a real desktop container, read a real RFB greeting from it, then drive
# the hub's desktop WebSocket route end to end.
#
# The unit tests prove the decoder byte by byte and the tunnel frame by frame
# against a fake socket. Neither proves that a container starts, publishes a
# display on loopback, and answers RFB. This script does: it writes an agent
# config that allows one desktop image, starts the session, reads the version and
# the `ServerInit` over a socket, then stops the session and checks that nothing is
# left behind.
#
# It then drives the hub route against a real hub: `serve` with `--api-bind` on
# loopback, an agent enrolled over the wire, an API key with `--admin`, a session
# row opened with `desktop open`, and a ticket from `desktop ticket`. The route
# and the agent sessions share one process, because the session map is
# process-local. A browser-shaped
# WebSocket client offers the ticket as `aerie.desktop.<ticket>`, sends `Origin`,
# asserts the reply selects `aerie.desktop`, and asserts that the first binary
# frame begins with `RFB 003.`. That frame can only have arrived through the hub
# and the agent.
#
# The wiring lives in scripts/lib-desktop-e2e.sh, which
# scripts/desktop-browser-e2e.sh also uses.
#
# Usage: scripts/desktop-e2e.sh [--keep]
#
# Exit code 0 means a container started, answered RFB, was removed, and the hub
# route delivered a real RFB frame. Without a container runtime the check reports
# that it was skipped and exits 0.
set -eu

prog=desktop-e2e.sh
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

if dsk_start_local_desktop; then
  :
else
  status=$?
  [ "$status" -eq 3 ] && exit 0
  exit "$status"
fi
dsk_wait_for_greeting
dsk_stop_local_desktop

# The hub route. The session row must exist before the agent starts a container:
# `desktop open` writes the row, the browser's WebSocket connects, the hub sends
# `desktop.open` to the live agent, and only then does the agent start the image
# and dial its loopback port. So the order is store, agent, session row, ticket,
# WebSocket.
origin="http://127.0.0.1:5173"
client="$root/scripts/desktop-ws-client.py"

# The API listener is a second process here, so the route reaches the agent
# session through the admin channel: this is the split deployment, and the same
# assertions cover the relay.
dsk_start_hub_split "$origin"
dsk_enrol_agent
dsk_api_key desktop-e2e
dsk_open_session "$machine"
dsk_issue_ticket "$session"

# The client finishes the RFB handshake and reads a framebuffer update, so the
# claim at the end of this script is about a picture and not about a version
# string. It also sends one key event, on a session that was opened without
# `input`, to prove that a refused message does not cost the session.
dsk_step "stream the desktop through the hub and assert a framebuffer update"
if ! printf '%s\n' "$ticket" | python3 "$client" 127.0.0.1 "$api_port" \
  "$session" "$origin" 240 key; then
  echo "$prog: the hub route did not deliver an RFB frame" >&2
  if grep -q "has no open session" "$dir/serve.log" 2>/dev/null; then
    echo "$prog: the route found no agent session, though the agent is connected." >&2
    echo "$prog: the route and the session must share a process, which is why" >&2
    echo "$prog: the API listener runs under serve --api-bind." >&2
  fi
  sed -n '1,40p' "$dir/serve.log" >&2 || true
  sed -n '1,60p' "$dir/agent.log" >&2 || true
  exit 1
fi

# The session was opened without `input`, so the agent is the one enforcing view
# only. It relayed the three control messages the handshake needs and refused the
# key event that sat between them.
if ! grep -qF "input message(s) were refused" "$dir/agent.log" 2>/dev/null; then
  echo "$prog: the key event sent to the view-only session was not refused" >&2
  sed -n '1,60p' "$dir/agent.log" >&2 || true
  exit 1
fi
echo "$prog: the view-only session relayed the handshake and refused the key event"

# The browser closed the socket, so the hub sent `desktop.closed`; the agent stops
# the container it started and releases the display. Wait for that, then prove it.
dsk_step "stop the hub desktop and check that nothing is left"
dsk_wait_for_release
"$hub_bin" --data-dir "$hubdir" desktop close "$session" \
  --reason "the end-to-end check finished" >/dev/null

dsk_stop_servers
dsk_check_containers

echo "$prog: a real desktop started, answered RFB, sent a framebuffer update through"
echo "$prog: the hub route on a view-only session that refused the key event,"
echo "$prog: and was then removed"
