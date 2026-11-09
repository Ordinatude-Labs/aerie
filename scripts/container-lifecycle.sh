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

# The bot the window shows is created by the list route; the computer route needs one to exist.
step "read the bot list, which creates the installation's assistant"
curl -s --max-time 30 -o "$dir/bots.json" -w '%{http_code}' \
  "http://127.0.0.1:$api_port/bots" >"$dir/bots.code" || true
[ "$(cat "$dir/bots.code")" = 200 ] || {
  echo "$prog: the bot list answered $(cat "$dir/bots.code")" >&2
  exit 1
}

step "start the bot's computer through the lifecycle"
curl -s --max-time 120 -o "$dir/start.json" -w '%{http_code}' \
  -H 'Content-Type: application/json' \
  --data '{"name":"Aerie","action":"start"}' \
  "http://127.0.0.1:$api_port/bots/computer" >"$dir/start.code" || true
[ "$(cat "$dir/start.code")" = 200 ] || {
  echo "$prog: the start answered $(cat "$dir/start.code")" >&2
  sed -n '1,20p' "$dir/start.json" >&2
  exit 1
}
container_id=$(python3 -c 'import json,sys
answer = json.load(open(sys.argv[1]))
print(answer.get("computer", {}).get("container_id", ""))' "$dir/start.json")
state=$(python3 -c 'import json,sys
answer = json.load(open(sys.argv[1]))
print(answer.get("computer", {}).get("state", ""))' "$dir/start.json")
[ "$state" = awake ] || {
  echo "$prog: the start left the computer $state, not awake" >&2
  cat "$dir/start.json" >&2
  exit 1
}
[ -n "$container_id" ] || {
  echo "$prog: the start wrote no container identifier" >&2
  cat "$dir/start.json" >&2
  exit 1
}
step "the row says awake and names $container_id"

# The observation, not the intent: the runtime itself says the container is running.
running=$("$runtime" inspect --format '{{.State.Running}}' "$container_id" 2>"$dir/inspect.err" || true)
[ "$running" = true ] || {
  echo "$prog: the machine does not have the container the row names" >&2
  sed -n '1,20p' "$dir/inspect.err" >&2
  exit 1
}
step "the container exists and is running"

step "stop the bot's computer through the lifecycle"
curl -s --max-time 120 -o "$dir/stop.json" -w '%{http_code}' \
  -H 'Content-Type: application/json' \
  --data '{"name":"Aerie","action":"stop"}' \
  "http://127.0.0.1:$api_port/bots/computer" >"$dir/stop.code" || true
[ "$(cat "$dir/stop.code")" = 200 ] || {
  echo "$prog: the stop answered $(cat "$dir/stop.code")" >&2
  sed -n '1,20p' "$dir/stop.json" >&2
  exit 1
}
left=$(python3 -c 'import json,sys
answer = json.load(open(sys.argv[1]))
print(answer.get("computer", {}).get("container_id", ""))' "$dir/stop.json")
[ "$left" = "" ] || {
  echo "$prog: the stopped row still names $left" >&2
  exit 1
}
if "$runtime" inspect "$container_id" >/dev/null 2>&1; then
  echo "$prog: the container is still there after a stop" >&2
  exit 1
fi
container_id=""
step "the container is gone and the row keeps no identifier"

step "the computer lifecycle is proved on this machine"
