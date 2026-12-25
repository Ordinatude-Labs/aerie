#!/usr/bin/env bash
# A live proof that a bot's computer is a container that exists, on this machine.
#
# Issue #58: Start wrote `starting` and nothing ever asked a machine to run anything, so the window
# said "starting" forever. The unit tests prove the states; this proves the **machine** — a real
# container started through the lifecycle, inspected as running, and gone after a stop.
#
# The runtime is `AERIE_TEST_RUNTIME` (podman by default, because the rootless runtime needs no
# daemon). The image is `AERIE_TEST_IMAGE` (alpine:3.20 unless the caller names one), and the script
# skips rather than fails when either is absent: the other proofs still run on a machine without a
# container runtime, and a skip that says so is honest.
set -eu

prog=container-lifecycle
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

hub=$root/target/debug/aerie-hub
agent=$root/target/debug/aerie-agent
runtime=${AERIE_TEST_RUNTIME:-podman}
image=${AERIE_TEST_IMAGE:-alpine:3.20}

[ -x "$hub" ] || { echo "$prog: run cargo build --workspace --bins first" >&2; exit 1; }
[ -x "$agent" ] || { echo "$prog: run cargo build --workspace --bins first" >&2; exit 1; }
if ! command -v "$runtime" >/dev/null 2>&1; then
  echo "$prog: no $runtime on this host, so the lifecycle proof did not run"
  exit 0
fi
if ! "$runtime" image inspect "$image" >/dev/null 2>&1; then
  echo "$prog: the image $image is not in $runtime on this machine, so the proof did not run"
  exit 0
fi

dir=$(mktemp -d -t aerie-lifecycle-XXXXXX)
port=$(( 20000 + RANDOM % 10000 ))
api_port=$(( port + 10000 ))
work=$dir/work
mkdir -p "$work" "$dir/agent"
chmod 700 "$dir/agent"

cleanup() {
  set +e
  # A failed step must not leave the container it started running.
  if [ -n "${container_id:-}" ] && [ "$container_id" != "" ]; then
    "$runtime" rm --force "$container_id" >/dev/null 2>&1
  fi
  [ -n "${agent_pid:-}" ] && kill "$agent_pid" 2>/dev/null
  [ -n "${hub_pid:-}" ] && kill "$hub_pid" 2>/dev/null
  wait 2>/dev/null
  rm -rf "$dir"
}
trap cleanup EXIT

step() { echo "$prog: $*"; }

step "initialize a hub in $dir"
printf 'a long password 1\n' | "$hub" --data-dir "$dir" store init --password-stdin \
  >"$dir/init.log" 2>&1 || {
    echo "$prog: the store could not be initialized" >&2
    sed -n '1,20p' "$dir/init.log" >&2
    exit 1
  }

step "serve on 127.0.0.1:$port, with the window's API on 127.0.0.1:$api_port"
"$hub" --data-dir "$dir" serve --bind "127.0.0.1:$port" \
  --api-bind "127.0.0.1:$api_port" >"$dir/hub.log" 2>&1 &
hub_pid=$!
for _ in $(seq 1 300); do
  if [ "$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$api_port/healthz" || true)" = 200 ]; then
    break
  fi
  sleep 0.1
done

cat >"$dir/agent.json" <<JSON
{
  "mode": "standard",
  "hub_url": "ws://127.0.0.1:$port",
  "data_dir": "$dir/agent",
  "allowed_roots": ["$dir"],
  "egress": "off",
  "containers": {
    "runtime": "$runtime",
    "image": "$image",
    "images": ["$image"],
    "memory_mb": 256,
    "cpus": 1.0,
    "pids": 64
  }
}
JSON

step "enrol and connect an agent"
token=$("$hub" --data-dir "$dir" machine token 2>"$dir/token.err")
"$agent" --config "$dir/agent.json" enrol --hub "ws://127.0.0.1:$port" --token "$token" \
  >"$dir/enrol.log" 2>&1 || {
    echo "$prog: enrolment failed" >&2
    sed -n '1,20p' "$dir/enrol.log" >&2
    exit 1
  }
"$agent" --config "$dir/agent.json" connect >"$dir/agent.log" 2>&1 &
agent_pid=$!
active=""
for _ in $(seq 1 300); do
  active=$("$hub" --data-dir "$dir" machine list --json 2>/dev/null \
    | python3 -c 'import json,sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        row = json.loads(line)
    except ValueError:
        continue
    if row.get("status") == "active":
        print(row["id"])
        break' 2>/dev/null || true)
  [ -n "$active" ] && break
  sleep 0.1
done
[ -n "$active" ] || {
  echo "$prog: no machine became active" >&2
  tail -20 "$dir/agent.log" >&2
  exit 1
}

# The standalone listener has no window secret: loopback owner routes are refused (ADR 0069).
step "the standalone listener refuses the keyless window routes"
for path in /bots /bots/computer; do
  code=$(curl -s --max-time 30 -o "$dir/refused.json" -w '%{http_code}' \
    -H 'Content-Type: application/json' \
    --data '{"name":"Aerie","action":"stop"}' \
    "http://127.0.0.1:$api_port$path" || true)
  [ "$code" = 403 ] || {
    echo "$prog: $path answered $code, not 403, without the window secret" >&2
    cat "$dir/refused.json" >&2
    exit 1
  }
done

# The container lifecycle lives on the hub's admin channel on this machine. The window's
# `/bots/computer` route wraps these requests and owns the row; this proof drives the machine
# half directly with the same admin request the route sends, without reopening loopback trust.
workspace="$dir/workspaces/aerie"
mkdir -p "$workspace"

admin_call() {
  python3 - "$dir/admin.sock" "$@" <<'PY'
import json, socket, sys
sock_path, kind, machine, extra = sys.argv[1:5]
if kind == "start":
    request = {
        "request": "container_start",
        "machine": machine,
        "bot": "Aerie",
        "network": "none",
        "workspace": extra,
    }
else:
    request = {"request": "container_stop", "machine": machine, "container": extra}
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(120)
s.connect(sock_path)
s.sendall((json.dumps(request) + "\n").encode())
data = b""
while not data.endswith(b"\n"):
    chunk = s.recv(65536)
    if not chunk:
        break
    data += chunk
s.close()
sys.stdout.write(data.decode())
PY
}

step "start the bot's computer through the admin channel"
start_json=$(admin_call start "$active" "$workspace")
printf '%s\n' "$start_json" >"$dir/start.json"
if ! python3 - "$dir/start.json" <<'PY'
import json, sys
answer = json.load(open(sys.argv[1]))
if (
    answer.get("response") != "container"
    or answer.get("running") is not True
    or not answer.get("container_id")
):
    print(f"the admin start did not answer a running container: {answer}", file=sys.stderr)
    raise SystemExit(1)
PY
then
  exit 1
fi
container_id=$(python3 -c 'import json,sys
print(json.load(open(sys.argv[1]))["container_id"])' "$dir/start.json")
step "the admin channel answered a running container $container_id"

# The observation, not the intent: the runtime itself says the container is running.
running=$("$runtime" inspect --format '{{.State.Running}}' "$container_id" 2>"$dir/inspect.err" || true)
[ "$running" = true ] || {
  echo "$prog: the machine does not have the container the admin start named" >&2
  sed -n '1,20p' "$dir/inspect.err" >&2
  exit 1
}
step "the container exists and is running"

step "stop the bot's computer through the admin channel"
stop_json=$(admin_call stop "$active" "$container_id")
printf '%s\n' "$stop_json" >"$dir/stop.json"
if ! python3 - "$dir/stop.json" <<'PY'
import json, sys
answer = json.load(open(sys.argv[1]))
if answer.get("response") != "container" or answer.get("running") is not False:
    print(f"the admin stop did not confirm the container stopped: {answer}", file=sys.stderr)
    raise SystemExit(1)
PY
then
  exit 1
fi
if "$runtime" inspect "$container_id" >/dev/null 2>&1; then
  echo "$prog: the container is still there after a stop" >&2
  exit 1
fi
container_id=""
step "the container is gone"

step "the computer lifecycle is proved on this machine"
