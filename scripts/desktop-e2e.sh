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
    sed -n '2,26p' "$0" | sed 's/^# \{0,1\}//'
    exit 0
    ;;
  "") ;;
  *) echo "$prog: unknown argument: $1" >&2; exit 2 ;;
esac

cd "$(dirname "$0")/.."
root=$PWD
agent="$root/target/debug/aerie-agent"
hub_bin="$root/target/debug/aerie-hub"
client="$root/scripts/desktop-ws-client.py"
image=${AERIE_DESKTOP_IMAGE:-docker.io/dorowu/ubuntu-desktop-lxde-vnc:latest}

if [ ! -x "$agent" ]; then
  echo "$prog: build the agent first: cargo build -p aerie-agent" >&2
  exit 2
fi
if [ ! -x "$hub_bin" ]; then
  echo "$prog: build the hub first: cargo build -p aerie-hub" >&2
  exit 2
fi
if ! command -v podman >/dev/null 2>&1 && ! command -v docker >/dev/null 2>&1; then
  echo "$prog: no container runtime; skipped"
  exit 0
fi

# The scratch directory stays under the repository, so nothing is written to a
# shared temporary directory. `--keep` leaves it for a failed run.
dir=$(mktemp -d "$root/.desktop-e2e.XXXXXX")
hubdir="$dir/hub"
local_config="$dir/agent.json"
hub_config="$hubdir/agent.json"
serve_pid=""
agent_pid=""
cleanup() {
  for pid in "$agent_pid" "$serve_pid"; do
    [ -n "$pid" ] || continue
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  done
  "$agent" --config "$local_config" desktop --stop >/dev/null 2>&1 || true
  "$agent" --config "$hub_config" desktop --stop >/dev/null 2>&1 || true
  if [ "$keep" -eq 1 ]; then echo "$prog: kept $dir"; else rm -rf "$dir"; fi
}
trap cleanup EXIT INT TERM

step() { echo "$prog: $*"; }

free_port() {
  python3 - <<'PY'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PY
}

wait_for_port() {
  python3 - "$1" <<'PY'
import socket, sys, time
port = int(sys.argv[1])
deadline = time.time() + 60
while time.time() < deadline:
    s = socket.socket()
    s.settimeout(0.2)
    try:
        s.connect(("127.0.0.1", port))
        raise SystemExit(0)
    except OSError:
        time.sleep(0.1)
    finally:
        s.close()
raise SystemExit(1)
PY
}

cat >"$local_config" <<JSON
{
  "data_dir": "$dir",
  "hub_url": "ws://127.0.0.1:1/agent",
  "containers": {
    "runtime": "auto",
    "desktop_image": "$image",
    "images": ["$image"]
  }
}
JSON

# Containers that already use the image, so the end of the run can prove that
# this script left none of its own behind.
if command -v podman >/dev/null 2>&1; then
  containers_before=$(podman ps -a -q --filter "ancestor=$image" 2>/dev/null | sort || true)
else
  containers_before=$(docker ps -a -q --filter "ancestor=$image" 2>/dev/null | sort || true)
fi

step "start the desktop image $image"
if ! "$agent" --config "$local_config" desktop --start 2>"$dir/start.err"; then
  # A machine that cannot pull the image is not a defect in this code.
  case "$(cat "$dir/start.err")" in
    *"unable to pull"*|*"manifest unknown"*|*"no such image"*|*"did not resolve"*)
      echo "$prog: the image is not available here; skipped"
      exit 0
      ;;
  esac
  cat "$dir/start.err" >&2
  exit 1
fi

lock=$(find "$dir/desktops" -name '*.display' | head -1)
display=$(basename "$lock" .display)
port=$((5900 + display))
step "the session claimed display :$display and port $port"

started=0
for _ in $(seq 1 120); do
  if python3 - "$port" <<'PY' 2>/dev/null
import socket, sys
s = socket.create_connection(("127.0.0.1", int(sys.argv[1])), 2)
s.close()
PY
  then started=1; break; fi
  sleep 1
done
[ "$started" -eq 1 ] || { echo "$prog: nothing listened on 127.0.0.1:$port" >&2; exit 1; }

step "read the RFB greeting and the server init"
# A desktop image takes as long to start its VNC server as it takes to boot an X
# session, and podman's port proxy accepts a connection before the server behind
# it does. So the whole handshake is retried rather than slept for.
python3 - "$port" <<'PY'
import socket, struct, sys, time

port = int(sys.argv[1])
deadline = time.time() + 180
last = "no attempt"
while time.time() < deadline:
    try:
        s = socket.create_connection(("127.0.0.1", port), 5)
        s.settimeout(10)
        version = s.recv(12)
        if not version.startswith(b"RFB 003."):
            last = "not an RFB server: %r" % (version,)
            s.close()
            time.sleep(2)
            continue
        s.sendall(b"RFB 003.008\n")
        count = s.recv(1)
        if not count:
            last = "the server closed before the security types"
            s.close()
            time.sleep(2)
            continue
        types = list(s.recv(count[0]))
        if 1 not in types:
            raise SystemExit("the server does not offer security type None: %r" % (types,))
        s.sendall(bytes([1]))
        if s.recv(4) != b"\x00\x00\x00\x00":
            raise SystemExit("security result was refused")
        s.sendall(b"\x01")
        header = b""
        while len(header) < 24:
            chunk = s.recv(24 - len(header))
            if not chunk:
                break
            header += chunk
        if len(header) < 24:
            last = "short server init: %d bytes" % len(header)
            s.close()
            time.sleep(2)
            continue
        width, height = struct.unpack(">HH", header[0:4])
        if width == 0 or height == 0:
            raise SystemExit("a zero-sized framebuffer: %dx%d" % (width, height))
        name_len = struct.unpack(">I", header[20:24])[0]
        name = b""
        while len(name) < name_len:
            chunk = s.recv(name_len - len(name))
            if not chunk:
                break
            name += chunk
        print("framebuffer %dx%d name %r" % (width, height, name.decode("utf-8", "replace")))
        s.close()
        raise SystemExit(0)
    except OSError as error:
        last = str(error)
        time.sleep(2)
raise SystemExit(
    "no RFB handshake within the limit: " + last +
    "\nthe image must serve RFB on port 5900 of the display it is given;"
    "\nsome desktop images listen on 5901 for display :1 instead (see ADR 0015)"
)
PY

step "stop the local session and check that nothing is left"
"$agent" --config "$local_config" desktop --stop >/dev/null
if [ -e "$lock" ]; then
  echo "$prog: the display lock is still there after a stop" >&2
  exit 1
fi
if [ -e "$dir/desktops/$display.cid" ]; then
  echo "$prog: the container identifier is still there after a stop" >&2
  exit 1
fi

# The hub route. The session row must exist before the agent starts a container:
# `desktop open` writes the row, the browser's WebSocket connects, the hub sends
# `desktop.open` to the live agent, and only then does the agent start the image
# and dial its loopback port. So the order is store, agent, session row, ticket,
# WebSocket.
origin="http://127.0.0.1:5173"
serve_port=$(free_port)
api_port=$(free_port)
while [ "$api_port" = "$serve_port" ]; do api_port=$(free_port); done

step "initialize a hub store in $hubdir"
mkdir -p "$hubdir"
printf 'a long desktop e2e password 1\n' | \
  "$hub_bin" --data-dir "$hubdir" store init --password-stdin >"$dir/store-init.log" 2>&1

step "serve agents on 127.0.0.1:$serve_port and the API on 127.0.0.1:$api_port"
"$hub_bin" --data-dir "$hubdir" serve --bind "127.0.0.1:$serve_port" \
  --api-bind "127.0.0.1:$api_port" --allow-origin "$origin" \
  >"$dir/serve.log" 2>&1 &
serve_pid=$!
if ! wait_for_port "$serve_port" || ! wait_for_port "$api_port"; then
  echo "$prog: the hub did not listen on $serve_port and $api_port" >&2
  sed -n '1,40p' "$dir/serve.log" >&2 || true
  exit 1
fi

enrolment=$("$hub_bin" --data-dir "$hubdir" machine token 2>"$dir/token.err" | tr -d '\r')
if [ -z "$enrolment" ]; then
  echo "$prog: the hub printed no enrolment token" >&2
  sed -n '1,20p' "$dir/token.err" >&2 || true
  exit 1
fi

mkdir -p "$hubdir/agent"
chmod 700 "$hubdir/agent"
cat >"$hub_config" <<JSON
{
  "data_dir": "$hubdir/agent",
  "hub_url": "ws://127.0.0.1:$serve_port",
  "allowed_roots": ["$dir"],
  "egress": "off",
  "containers": {
    "runtime": "auto",
    "desktop_image": "$image",
    "images": ["$image"]
  }
}
JSON

step "enrol the agent against the hub"
if ! "$agent" --config "$hub_config" enrol --hub "ws://127.0.0.1:$serve_port" \
  --token "$enrolment" >"$dir/enrol.log" 2>&1; then
  echo "$prog: the agent did not enrol" >&2
  sed -n '1,40p' "$dir/enrol.log" >&2 || true
  exit 1
fi

step "connect the agent to the hub"
"$agent" --config "$hub_config" connect >"$dir/agent.log" 2>&1 &
agent_pid=$!

machine=""
for _ in $(seq 1 200); do
  machine=$("$hub_bin" --data-dir "$hubdir" machine list --json 2>/dev/null \
    | python3 -c 'import json,sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    row = json.loads(line)
    if row.get("status") == "active":
        print(row["id"])
        break' || true)
  if [ -n "$machine" ]; then break; fi
  sleep 0.1
done
if [ -z "$machine" ]; then
  echo "$prog: the enrolled machine did not become active" >&2
  sed -n '1,40p' "$dir/agent.log" >&2 || true
  exit 1
fi

# The stream route authenticates with the ticket, not an API key, but the ticket
# can only come from an admin key, so the key is issued here. It is never printed.
api_key=$("$hub_bin" --data-dir "$hubdir" apikey new --label desktop-e2e --admin \
  2>"$dir/apikey.err" | tail -1 | tr -d '\r')
if [ -z "$api_key" ]; then
  echo "$prog: no admin API key was issued" >&2
  sed -n '1,20p' "$dir/apikey.err" >&2 || true
  exit 1
fi

step "open the desktop session on $machine, then issue a ticket"
session=$("$hub_bin" --data-dir "$hubdir" desktop open "$machine" ":99" \
  2>"$dir/open.err" | tail -1 | tr -d '\r')
if [ -z "$session" ]; then
  echo "$prog: the hub did not open a desktop session" >&2
  sed -n '1,40p' "$dir/open.err" >&2 || true
  exit 1
fi
ticket=$("$hub_bin" --data-dir "$hubdir" desktop ticket "$session" \
  2>"$dir/ticket.err" | tail -1 | tr -d '\r')
if [ -z "$ticket" ]; then
  echo "$prog: the hub issued no ticket" >&2
  sed -n '1,20p' "$dir/ticket.err" >&2 || true
  exit 1
fi

step "stream the desktop through the hub and assert the first binary frame"
if ! printf '%s\n' "$ticket" | python3 "$client" 127.0.0.1 "$api_port" \
  "$session" "$origin" 240; then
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

# The browser closed the socket, so the hub sent `desktop.closed`; the agent stops
# the container it started and releases the display. Wait for that, then prove it.
step "stop the hub desktop and check that nothing is left"
for _ in $(seq 1 240); do
  if ! find "$hubdir/agent/desktops" -name '*.display' -o -name '*.cid' 2>/dev/null | grep -q .; then
    break
  fi
  sleep 0.25
done
if find "$hubdir/agent/desktops" -name '*.display' -o -name '*.cid' 2>/dev/null | grep -q .; then
  echo "$prog: the hub-driven desktop left a display lock or container file" >&2
  find "$hubdir/agent/desktops" -type f >&2 || true
  exit 1
fi

"$hub_bin" --data-dir "$hubdir" desktop close "$session" \
  --reason "the end-to-end check finished" >/dev/null

for pid in "$agent_pid" "$serve_pid"; do
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
done
agent_pid=""
serve_pid=""

for probe in "$serve_port" "$api_port"; do
  if python3 - "$probe" <<'PY'
import socket, sys
s = socket.socket()
s.settimeout(0.3)
try:
    s.connect(("127.0.0.1", int(sys.argv[1])))
except OSError:
    raise SystemExit(1)
raise SystemExit(0)
PY
  then
    echo "$prog: something still listens on 127.0.0.1:$probe" >&2
    exit 1
  fi
done

if command -v podman >/dev/null 2>&1; then
  containers_after=$(podman ps -a -q --filter "ancestor=$image" 2>/dev/null | sort || true)
else
  containers_after=$(docker ps -a -q --filter "ancestor=$image" 2>/dev/null | sort || true)
fi
if [ "$containers_before" != "$containers_after" ]; then
  echo "$prog: a desktop container is still there after the run" >&2
  exit 1
fi

echo "$prog: a real desktop started, answered RFB, was removed,"
echo "$prog: and the hub route delivered a real RFB frame"

