#!/usr/bin/env bash
# A live proof that a container job's network is its policy, on this machine.
#
# Issue #56: the container pinned `--network none` and nothing could say otherwise, so a bot could
# never install a dependency. The unit tests prove the argv; this proves the **machine** — a real
# container, a real runtime, and the interfaces actually present inside it.
#
# The runtime is `AERIE_TEST_RUNTIME` (docker by default): the agent asks for it in its config, so the
# choice is a fact rather than a guess. The interfaces differ between the two — a rootless podman gets
# `tap0` from slirp4netns where docker gets `eth0` — so what is asserted is "nothing but loopback" and
# "something that is not loopback", which is the claim that matters either way.
set -eu

prog=container-network
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

hub=$root/target/debug/aerie-hub
agent=$root/target/debug/aerie-agent
runtime=${AERIE_TEST_RUNTIME:-docker}
image=${AERIE_TEST_IMAGE:-postgres:16}

[ -x "$hub" ] || { echo "$prog: run cargo build --workspace --bins first" >&2; exit 1; }
[ -x "$agent" ] || { echo "$prog: run cargo build --workspace --bins first" >&2; exit 1; }
if ! command -v "$runtime" >/dev/null 2>&1; then
  echo "$prog: no $runtime on this host, so the container network proof did not run"
  exit 0
fi
if ! "$runtime" image inspect "$image" >/dev/null 2>&1; then
  echo "$prog: the image $image is not in $runtime on this machine, so the proof did not run"
  exit 0
fi

dir=$(mktemp -d -t aerie-container-net-XXXXXX)
port=$(( 20000 + RANDOM % 20000 ))
work=$dir/work
mkdir -p "$work" "$dir/agent"
chmod 700 "$dir/agent"

cleanup() {
  set +e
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

step "serve on 127.0.0.1:$port"
"$hub" --data-dir "$dir" serve --bind "127.0.0.1:$port" >"$dir/hub.log" 2>&1 &
hub_pid=$!
# The listener creates the admin socket before it accepts an agent, so the wait is for the port.
for _ in $(seq 1 300); do
  if python3 - "$port" <<'WAIT'
import socket, sys
s = socket.socket(); s.settimeout(0.2)
try:
    s.connect(("127.0.0.1", int(sys.argv[1])))
except OSError:
    raise SystemExit(1)
WAIT
  then break; fi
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
machine=""
for _ in $(seq 1 300); do
  # One JSON object per line, so the parse is line by line rather than a whole document.
  machine=$("$hub" --data-dir "$dir" machine list --json 2>/dev/null \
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
  [ -n "$machine" ] && break
  sleep 0.1
done
[ -n "$machine" ] || {
  echo "$prog: no machine became active" >&2
  tail -20 "$dir/agent.log" >&2
  exit 1
}
step "the machine is $machine"

# `/proc/net/dev` is the interface list and needs no tool inside the image: one line per interface,
# and `lo` is always there. This is the observation, not the intent.
interfaces() {
  "$hub" --data-dir "$dir" run --timeout 60 --machine "$machine" --cwd "$work" \
    --container "$image" --network "$1" -- cat /proc/net/dev 2>"$dir/run-$1.err" || {
      echo "$prog: the $1 job failed" >&2
      sed -n '1,20p' "$dir/run-$1.err" >&2
      return 1
    }
}

step "a container with network none"
out=$(interfaces none) || exit 1
echo "$out" | grep -qE "^ +lo:" || {
  echo "$prog: the container had no loopback, which is not a container" >&2
  exit 1
}
if echo "$out" | grep -qE "^ +(eth|tap|en|ens|wlan)[a-z0-9]*:"; then
  echo "$prog: a job with --network none had an interface" >&2
  echo "$out" >&2
  exit 1
fi
step "it has only loopback"

step "a container with network egress"
out=$(interfaces egress) || exit 1
# Any interface that is not loopback is the claim: podman's slirp4netns names it `tap0` and docker's
# bridge names it `eth0`, and the product does not care which.
echo "$out" | grep -qE "^ +(eth|tap|en|ens|wlan)[a-z0-9]*:" || {
  echo "$prog: a job with --network egress had no interface but loopback" >&2
  echo "$out" >&2
  exit 1
}
step "it has an interface, so a container can now install a dependency"

step "a container asked for a host allowlist is refused"
if "$hub" --data-dir "$dir" run --timeout 60 --machine "$machine" --cwd "$work" \
  --container "$image" --network allowlist -- cat /proc/net/dev >"$dir/allow.out" \
  2>"$dir/allow.err"; then
  echo "$prog: an allowlist was accepted, which would be the whole network in disguise" >&2
  exit 1
fi
grep -q "off or on" "$dir/allow.err" "$dir/allow.out" 2>/dev/null || {
  echo "$prog: the refusal did not say what to choose instead" >&2
  sed -n '1,20p' "$dir/allow.err" >&2
  exit 1
}
step "the refusal names the two policies that work"

step "the container network policy is proved on this machine"
