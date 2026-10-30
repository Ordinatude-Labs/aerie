#!/bin/sh
# Run two hubs against one store and prove that one serves.
#
# The lease is what makes a second hub safe: the hub that holds it serves, and the
# hub that does not refuses to open a port. This script starts a hub, tries a
# second one beside it, stops the first, and watches the standby take the term.
#
# Usage: scripts/failover-check.sh [--keep]
#
#   --keep  Leave the temporary directory and print its path.
#
# Exit code 0 means the second hub was refused, the standby took over within
# twenty seconds of the first stopping, and a replacement started at once after a
# clean stop.
set -eu

prog=failover-check.sh
keep=${KEEP:-0}
case "${1:-}" in
  --keep) keep=1 ;;
  -h|--help)
    sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'
    exit 0
    ;;
  "") ;;
  *)
    echo "$prog: unknown argument: $1" >&2
    exit 2
    ;;
esac

cd "$(dirname "$0")/.."
root="$PWD"
hub="$root/target/debug/aerie-hub"
if [ ! -x "$hub" ]; then
  echo "$prog: build the hub first: cargo build -p aerie-hub" >&2
  exit 2
fi

dir=$(mktemp -d)
pids=""
cleanup() {
  for pid in $pids; do
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  done
  if [ "$keep" -eq 1 ]; then
    echo "$prog: kept $dir"
  else
    rm -rf "$dir"
  fi
}
trap cleanup EXIT INT TERM

step() {
  echo "$prog: $*"
}

fail() {
  echo "$prog: $*" >&2
  for log in $(find "$dir" -name '*.log' | sort); do
    [ -f "$log" ] || continue
    echo "--- $log" >&2
    tail -n 20 "$log" >&2
  done
  exit 1
}

free_port() {
  python3 - <<'PY'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PY
}

# One attempt, so a port that opens later is not mistaken for one that is open now.
probe_port() {
  python3 - "$1" <<'PY'
import socket
import sys
s = socket.socket()
s.settimeout(0.2)
try:
    s.connect(("127.0.0.1", int(sys.argv[1])))
except OSError:
    sys.exit(1)
finally:
    s.close()
PY
}

wait_for_port() {
  port=$1
  for _ in $(seq 1 200); do
    if python3 - "$port" <<'PY'
import socket
import sys
s = socket.socket()
s.settimeout(0.2)
try:
    s.connect(("127.0.0.1", int(sys.argv[1])))
except OSError:
    sys.exit(1)
finally:
    s.close()
PY
    then
      return 0
    fi
    sleep 0.1
  done
  return 1
}

setup_store() {
  mkdir -p "$1"
  printf 'a long failover password 1\n' | "$hub" --data-dir "$1" store init --password-stdin \
    >"$1/init.log" 2>&1 || fail "a store could not be initialized"
}

# Phase one: the leader dies hard, so only the expiry can free the term.
setup_store "$dir/one"
port_a=$(free_port)
step "serve the first hub on 127.0.0.1:$port_a"
timeout --signal=KILL 6 "$hub" --data-dir "$dir/one" serve --bind "127.0.0.1:$port_a" \
  >"$dir/one/a.log" 2>&1 &
leader=$!
pids="$pids $leader"
wait_for_port "$port_a" || fail "the first hub did not open its port"
grep -q "the hub holds the lease" "$dir/one/a.log" || fail "the first hub did not take the lease"

port_b=$(free_port)
step "a second hub beside it is refused"
if "$hub" --data-dir "$dir/one" serve --bind "127.0.0.1:$port_b" >"$dir/one/refused.log" 2>&1; then
  fail "a second hub served while the first held the lease"
fi
grep -q "another hub holds the lease" "$dir/one/refused.log" \
  || fail "the second hub failed for another reason"

step "a standby waits, and takes the term when the leader dies"
timeout --signal=KILL 40 "$hub" --data-dir "$dir/one" serve --bind "127.0.0.1:$port_b" \
  --lease-wait 40 >"$dir/one/b.log" 2>&1 &
pids="$pids $!"
sleep 1
if probe_port "$port_b"; then
  fail "the standby opened a port while the first hub still served"
fi
wait "$leader" 2>/dev/null || true
dead=$(date +%s)
took=-1
while [ $(( $(date +%s) - dead )) -lt 25 ]; do
  if grep -q "the hub holds the lease" "$dir/one/b.log"; then
    took=$(( $(date +%s) - dead ))
    break
  fi
  sleep 0.5
done
if [ "$took" -lt 0 ]; then
  fail "the standby did not take the lease within twenty-five seconds"
fi
if [ "$took" -lt 8 ]; then
  fail "the standby took the lease ${took}s after the leader died; the term did not expire"
fi
step "the standby took the term ${took}s after the leader died"
wait_for_port "$port_b" || fail "the standby never opened its port"
grep -q '"epoch":2' "$dir/one/b.log" || fail "the takeover did not move the epoch to two"

# Phase two: a clean stop hands the term over instead of leaving it to expire.
setup_store "$dir/two"
port_x=$(free_port)
step "serve a hub on 127.0.0.1:$port_x and stop it cleanly"
timeout --signal=TERM 6 "$hub" --data-dir "$dir/two" serve --bind "127.0.0.1:$port_x" \
  >"$dir/two/x.log" 2>&1 &
holder=$!
pids="$pids $holder"
wait_for_port "$port_x" || fail "the hub that was to stop cleanly never opened its port"

port_y=$(free_port)
timeout --signal=KILL 40 "$hub" --data-dir "$dir/two" serve --bind "127.0.0.1:$port_y" \
  --lease-wait 30 >"$dir/two/y.log" 2>&1 &
pids="$pids $!"
sleep 1
if probe_port "$port_y"; then
  fail "a second hub opened a port while the first held the lease"
fi
wait "$holder" 2>/dev/null || true
stopped=$(date +%s)
took=-1
while [ $(( $(date +%s) - stopped )) -lt 12 ]; do
  if grep -q "the hub holds the lease" "$dir/two/y.log"; then
    took=$(( $(date +%s) - stopped ))
    break
  fi
  sleep 0.25
done
if [ "$took" -lt 0 ]; then
  fail "a replacement hub did not take over after a clean stop"
fi
if [ "$took" -gt 6 ]; then
  fail "the replacement waited ${took}s; a clean stop did not release the lease"
fi
step "the replacement took the term ${took}s after a clean stop"

echo "$prog: the hub lease holds: one served, one waited, and the term moved"
