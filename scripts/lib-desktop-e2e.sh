# Shared wiring for the desktop end-to-end checks.
#
# Both checks need the same sequence: a real desktop container that answers RFB,
# a hub on loopback with an API listener, an enrolled agent, a session row, and a
# one-use ticket. This file holds that sequence, so the two checks cannot drift
# apart. It is not a program: source it from a script that sets `prog` first.
#
# Every step stops with a message on standard error when it fails. A step that
# returns 3 means "this machine cannot run the check", and the caller exits 0.
# No step prints the ticket.
#
# The caller owns `set -eu`. The caller sets `keep` to 1 to keep the scratch
# directory, or sets `dsk_keep_dir` to 1 in `dsk_cleanup`.

# Resolve the repository, the binaries, and the image. Stop when a binary is
# missing, and return 3 when there is no container runtime.
dsk_init() {
  cd "$(dirname "$0")/.."
  root=$PWD
  agent="$root/target/debug/aerie-agent"
  hub_bin="$root/target/debug/aerie-hub"
  image=${AERIE_DESKTOP_IMAGE:-docker.io/dorowu/ubuntu-desktop-lxde-vnc:latest}
  keep=${keep:-0}
  dsk_keep_dir=${dsk_keep_dir:-0}
  serve_pid=""
  agent_pid=""
  extra_pids=""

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
    return 3
  fi
  return 0
}

# Make the scratch directory under the repository and install the exit trap.
dsk_scratch() {
  # The scratch directory stays under the repository, so nothing is written to a
  # shared temporary directory. `--keep` leaves it for a failed run.
  dir=$(mktemp -d "$root/.desktop-e2e.XXXXXX")
  hubdir="$dir/hub"
  local_config="$dir/agent.json"
  hub_config="$hubdir/agent.json"
  trap dsk_cleanup EXIT INT TERM
}

dsk_cleanup() {
  for pid in "$agent_pid" "$serve_pid" $extra_pids; do
    [ -n "$pid" ] || continue
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  done
  if [ -n "${local_config:-}" ]; then
    "$agent" --config "$local_config" desktop --stop >/dev/null 2>&1 || true
  fi
  if [ -n "${hub_config:-}" ]; then
    "$agent" --config "$hub_config" desktop --stop >/dev/null 2>&1 || true
  fi
  if [ -n "${dir:-}" ] && [ -d "$dir" ]; then
    if [ "$keep" -eq 1 ] || [ "$dsk_keep_dir" -eq 1 ]; then
      echo "$prog: kept $dir"
    else
      rm -rf "$dir"
    fi
  fi
}

dsk_step() { echo "$prog: $*"; }

dsk_free_port() {
  python3 - <<'PY'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PY
}

dsk_wait_for_port() {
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

# List the containers that use the desktop image, as identifiers.
dsk_containers() {
  if command -v podman >/dev/null 2>&1; then
    podman ps -a -q --filter "ancestor=$image" 2>/dev/null | sort || true
  else
    docker ps -a -q --filter "ancestor=$image" 2>/dev/null | sort || true
  fi
}

# Write the agent config for a local session and start the desktop image.
# Return 3 when the image is not available on this machine.
dsk_start_local_desktop() {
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

  containers_before=$(dsk_containers)

  dsk_step "start the desktop image $image"
  if ! "$agent" --config "$local_config" desktop --start 2>"$dir/start.err"; then
    # A machine that cannot pull the image is not a defect in this code.
    case "$(cat "$dir/start.err")" in
      *"unable to pull"*|*"manifest unknown"*|*"no such image"*|*"did not resolve"*)
        echo "$prog: the image is not available here; skipped"
        return 3
        ;;
    esac
    cat "$dir/start.err" >&2
    return 1
  fi

  lock=$(find "$dir/desktops" -name '*.display' | head -1)
  display=$(basename "$lock" .display)
  port=$((5900 + display))
  dsk_step "the session claimed display :$display and port $port"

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
  if [ "$started" -ne 1 ]; then
    echo "$prog: nothing listened on 127.0.0.1:$port" >&2
    return 1
  fi
  return 0
}

# Read the RFB greeting and the server init from the local session, which proves
# that a real RFB server answers on the port the agent published.
dsk_wait_for_greeting() {
  dsk_step "read the RFB greeting and the server init"
  # A desktop image takes as long to start its VNC server as it takes to boot an
  # X session, and podman's port proxy accepts a connection before the server
  # behind it does. So the whole handshake is retried rather than slept for.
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
}

# Stop the local session and prove that it left no lock file.
dsk_stop_local_desktop() {
  dsk_step "stop the local session and check that nothing is left"
  "$agent" --config "$local_config" desktop --stop >/dev/null
  if [ -e "$lock" ]; then
    echo "$prog: the display lock is still there after a stop" >&2
    return 1
  fi
  if [ -e "$dir/desktops/$display.cid" ]; then
    echo "$prog: the container identifier is still there after a stop" >&2
    return 1
  fi
  return 0
}

# Initialize a hub store, serve the agent listener and the API listener on
# loopback, and wait until both listen.
#
# The API listener runs under `serve --api-bind`, so the route and the agent
# sessions share one process. `dsk_start_hub_split` starts it as its own process
# instead, which is the deployment where the route has to reach the sessions over
# the admin channel.
dsk_start_hub() {
  dsk_hub one "$@"
}

# The same, with the API listener in a second process.
dsk_start_hub_split() {
  dsk_hub two "$@"
}

dsk_hub() {
  mode=$1
  shift
  origin=$1
  serve_port=$(dsk_free_port)
  api_port=$(dsk_free_port)
  while [ "$api_port" = "$serve_port" ]; do api_port=$(dsk_free_port); done

  dsk_step "initialize a hub store in $hubdir"
  mkdir -p "$hubdir"
  printf 'a long desktop e2e password 1\n' | \
    "$hub_bin" --data-dir "$hubdir" store init --password-stdin >"$dir/store-init.log" 2>&1

  if [ "$mode" = two ]; then
    dsk_step "serve agents on $serve_port, and the API on $api_port in its own process"
    "$hub_bin" --data-dir "$hubdir" serve --bind "127.0.0.1:$serve_port" \
      >"$dir/serve.log" 2>&1 &
    serve_pid=$!
    "$hub_bin" --data-dir "$hubdir" api --bind "127.0.0.1:$api_port" \
      --allow-origin "$origin" >"$dir/api.log" 2>&1 &
    extra_pids="$extra_pids $!"
    if ! dsk_wait_for_port "$serve_port" || ! dsk_wait_for_port "$api_port"; then
      echo "$prog: the hub did not listen on $serve_port and $api_port" >&2
      sed -n '1,40p' "$dir/serve.log" >&2 || true
      sed -n '1,40p' "$dir/api.log" >&2 || true
      return 1
    fi
    return 0
  fi

  dsk_step "serve agents on 127.0.0.1:$serve_port and the API on 127.0.0.1:$api_port"
  "$hub_bin" --data-dir "$hubdir" serve --bind "127.0.0.1:$serve_port" \
    --api-bind "127.0.0.1:$api_port" --allow-origin "$origin" \
    >"$dir/serve.log" 2>&1 &
  serve_pid=$!
  if ! dsk_wait_for_port "$serve_port" || ! dsk_wait_for_port "$api_port"; then
    echo "$prog: the hub did not listen on $serve_port and $api_port" >&2
    sed -n '1,40p' "$dir/serve.log" >&2 || true
    return 1
  fi
  return 0
}

# Enrol an agent over the wire, connect it, and wait until the hub reports it
# active. Set `machine` to its identifier.
dsk_enrol_agent() {
  enrolment=$("$hub_bin" --data-dir "$hubdir" machine token 2>"$dir/token.err" | tr -d '\r')
  if [ -z "$enrolment" ]; then
    echo "$prog: the hub printed no enrolment token" >&2
    sed -n '1,20p' "$dir/token.err" >&2 || true
    return 1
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

  dsk_step "enrol the agent against the hub"
  if ! "$agent" --config "$hub_config" enrol --hub "ws://127.0.0.1:$serve_port" \
    --token "$enrolment" >"$dir/enrol.log" 2>&1; then
    echo "$prog: the agent did not enrol" >&2
    sed -n '1,40p' "$dir/enrol.log" >&2 || true
    return 1
  fi

  dsk_step "connect the agent to the hub"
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
    return 1
  fi
  return 0
}

# Issue an admin API key. The stream route authenticates with the ticket, not an
# API key, but the ticket can only come from an admin key. It is never printed.
dsk_api_key() {
  api_key=$("$hub_bin" --data-dir "$hubdir" apikey new --label "$1" --admin \
    2>"$dir/apikey.err" | tail -1 | tr -d '\r')
  if [ -z "$api_key" ]; then
    echo "$prog: no admin API key was issued" >&2
    sed -n '1,20p' "$dir/apikey.err" >&2 || true
    return 1
  fi
  return 0
}

# Open a session row for a machine and display. Extra arguments, for example
# `--input`, are passed to the command.
dsk_open_session() {
  machine_arg=$1
  shift
  session=$("$hub_bin" --data-dir "$hubdir" desktop open "$machine_arg" ":99" "$@" \
    2>"$dir/open.err" | tail -1 | tr -d '\r')
  if [ -z "$session" ]; then
    echo "$prog: the hub did not open a desktop session" >&2
    sed -n '1,40p' "$dir/open.err" >&2 || true
    return 1
  fi
  return 0
}

dsk_issue_ticket() {
  ticket=$("$hub_bin" --data-dir "$hubdir" desktop ticket "$1" \
    2>"$dir/ticket.err" | tail -1 | tr -d '\r')
  if [ -z "$ticket" ]; then
    echo "$prog: the hub issued no ticket" >&2
    sed -n '1,20p' "$dir/ticket.err" >&2 || true
    return 1
  fi
  return 0
}

# Wait until the agent has released the display lock and the container file, then
# prove that none is left.
dsk_wait_for_release() {
  for _ in $(seq 1 240); do
    if ! find "$hubdir/agent/desktops" -name '*.display' -o -name '*.cid' 2>/dev/null | grep -q .; then
      break
    fi
    sleep 0.25
  done
  if find "$hubdir/agent/desktops" -name '*.display' -o -name '*.cid' 2>/dev/null | grep -q .; then
    echo "$prog: the hub-driven desktop left a display lock or container file" >&2
    find "$hubdir/agent/desktops" -type f >&2 || true
    return 1
  fi
  return 0
}

dsk_stop_servers() {
  for pid in "$agent_pid" "$serve_pid" ${extra_pids:-}; do
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  done
  agent_pid=""
  serve_pid=""
  extra_pids=""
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
      return 1
    fi
  done
  return 0
}

# Prove that the run left no desktop container behind.
dsk_check_containers() {
  containers_after=$(dsk_containers)
  if [ "$containers_before" != "$containers_after" ]; then
    echo "$prog: a desktop container is still there after the run" >&2
    return 1
  fi
  return 0
}
