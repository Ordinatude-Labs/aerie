#!/bin/sh
# Start a real desktop container and read a real RFB greeting from it.
#
# The unit tests prove the decoder byte by byte and the tunnel frame by frame
# against a fake socket. Neither proves that a container starts, publishes a
# display on loopback, and answers RFB. This script does: it writes an agent
# config that allows one desktop image, starts the session, reads the version and
# the `ServerInit` over a socket, then stops the session and checks that nothing is
# left behind.
#
# What it does NOT cover: the hub's WebSocket route. That needs a browser or a
# WebSocket client, and the two ends of it are tested separately.
#
# Usage: scripts/desktop-e2e.sh [--keep]
#
# Exit code 0 means a container started, answered RFB, and was removed. Without a
# container runtime the check reports that it was skipped and exits 0.
set -eu

prog=desktop-e2e.sh
keep=${KEEP:-0}
case "${1:-}" in
  --keep) keep=1 ;;
  -h|--help)
    sed -n '2,18p' "$0" | sed 's/^# \{0,1\}//'
    exit 0
    ;;
  "") ;;
  *) echo "$prog: unknown argument: $1" >&2; exit 2 ;;
esac

cd "$(dirname "$0")/.."
root=$PWD
agent="$root/target/debug/aerie-agent"
image=${AERIE_DESKTOP_IMAGE:-docker.io/dorowu/ubuntu-desktop-lxde-vnc:latest}

if [ ! -x "$agent" ]; then
  echo "$prog: build the agent first: cargo build -p aerie-agent" >&2
  exit 2
fi
if ! command -v podman >/dev/null 2>&1 && ! command -v docker >/dev/null 2>&1; then
  echo "$prog: no container runtime; skipped"
  exit 0
fi

dir=$(mktemp -d)
cleanup() {
  "$agent" --config "$dir/agent.json" desktop --stop >/dev/null 2>&1 || true
  if [ "$keep" -eq 1 ]; then echo "$prog: kept $dir"; else rm -rf "$dir"; fi
}
trap cleanup EXIT INT TERM

step() { echo "$prog: $*"; }

cat >"$dir/agent.json" <<JSON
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

step "start the desktop image $image"
if ! "$agent" --config "$dir/agent.json" desktop --start 2>"$dir/start.err"; then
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

step "stop the session and check that nothing is left"
"$agent" --config "$dir/agent.json" desktop --stop >/dev/null
if [ -e "$lock" ]; then
  echo "$prog: the display lock is still there after a stop" >&2
  exit 1
fi
if [ -e "$dir/desktops/$display.cid" ]; then
  echo "$prog: the container identifier is still there after a stop" >&2
  exit 1
fi

echo "$prog: a real desktop started, answered RFB, and was removed"
