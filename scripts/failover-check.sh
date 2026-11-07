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
# twenty seconds of the first stopping, a replacement started at once after a clean
# stop, and a hub stopped with a job in hand drained before it handed over.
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

# A PostgreSQL server is optional: with one, both phases run a second time
# against a server, which is the only way to prove the lease arbitrates between
# processes that do not share a file. Without one, the run covers SQLite only and
# says so.
pg_base=""
pg_prefix="aerie_failover_"
dsn=${AERIE_PG_TEST:-postgres://aerie:aerie@127.0.0.1/postgres}
dsn_base=${dsn%/*}
# The port the precheck reaches is the port the hubs are given. A URL with no port is not one
# server to psql and another to sqlx: psql here is Debian's wrapper, which picks the cluster this
# host installed, and sqlx uses 5432 unless the URL says otherwise. This host has a server on both
# 5432 and 5433, so an unported URL made the check talk to one and the hub to the other, and the
# hub's `store init` failed with a password error that read as "the gate is flaky".
if command -v psql >/dev/null 2>&1 \
   && pg_port=$(psql "$dsn_base/postgres" -tAc "SELECT current_setting('port')" 2>/dev/null); then
  pg_port=$(printf '%s' "$pg_port" | tr -d '[:space:]')
  case "$dsn_base" in
    *@*:[0-9]*) ;;
    *) dsn_base="$dsn_base:$pg_port" ;;
  esac
  pg_base=$dsn_base
fi
cleanup() {
  for pid in $pids; do
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  done
  drop_db 1
  drop_db 2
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

# Creates the store a pair runs against. `$2` numbers the scratch database, so a
# second run never inherits a row from the first.
setup_store() {
  mkdir -p "$1"
  if [ "$pg_mode" -eq 1 ]; then
    drop_db "$2"
    if ! psql "$pg_base/postgres" -q -c "CREATE DATABASE $pg_prefix$2" 2>/dev/null; then
      fail "the PostgreSQL role cannot create a database; grant CREATEDB and rerun"
    fi
    # Each phase gets its own database, and every hub started after this point
    # inherits the URL.
    AERIE_DATABASE_URL="$pg_base/$pg_prefix$2"
    export AERIE_DATABASE_URL
  else
    unset AERIE_DATABASE_URL || true
  fi
  printf 'a long failover password 1\n' | "$hub" --data-dir "$1" store init --password-stdin \
    >"$1/init.log" 2>&1 || fail "a store could not be initialized"
}

# Drops one scratch database, if it exists.
drop_db() {
  [ -n "${pg_base:-}" ] || return 0
  psql "$pg_base/postgres" -q -c "DROP DATABASE IF EXISTS $pg_prefix$1" >/dev/null 2>&1 || true
}

# Runs one statement that returns nothing against the store of one data
# directory. The store is a SQLite file or a PostgreSQL database, and the runner
# has a tool for each: python3 holds sqlite3, and psql is what the phase already
# proved is installed.
sql_exec() {
  if [ "$pg_mode" -eq 1 ]; then
    psql "$AERIE_DATABASE_URL" -q -v ON_ERROR_STOP=1 -c "$2" >/dev/null
  else
    python3 - "$1/aerie.db" "$2" <<'PY'
import sqlite3
import sys

con = sqlite3.connect(sys.argv[1], timeout=10)
try:
    con.executescript(sys.argv[2])
    con.commit()
finally:
    con.close()
PY
  fi
}

# Runs one statement against the store and prints one value per row.
sql_scalar() {
  if [ "$pg_mode" -eq 1 ]; then
    psql "$AERIE_DATABASE_URL" -q -tA -c "$2"
  else
    python3 - "$1/aerie.db" "$2" <<'PY'
import sqlite3
import sys

con = sqlite3.connect(sys.argv[1], timeout=10)
try:
    for row in con.execute(sys.argv[2]).fetchall():
        print(row[0])
finally:
    con.close()
PY
  fi
}

# Records one job that the serving hub dispatched and that no agent reports on.
#
# This is the state a hub leaves when it dies with a job running: the row says
# `running` and the exit never comes. The `served_by` value is the holder the
# lease row names, so the drain counts it as work in hand.
record_running_job() {
  sql_exec "$1" "
    INSERT INTO machines (id, name, hostname, os, arch, agent_version, status, created_at)
    VALUES ('m-drain', 'drain', 'drain', 'linux', 'x86_64', '0', 'active', 0);
    INSERT INTO jobs (id, machine_id, kind, argv_json, cwd, risk_class, network_policy,
                      status, created_at, served_by)
    VALUES ('j-drain', 'm-drain', 'exec', '[]', '/', 'R0', 'none', 'running', 0,
            (SELECT holder FROM leases WHERE name = 'hub'));
  "
}

# Runs both phases against one pair of stores.
#
# A store is a SQLite file or a PostgreSQL database, and the only difference is
# `AERIE_DATABASE_URL`: the hub reads it from the environment, so every hub this
# function starts inherits the same store. The data directory still holds the
# master key in both cases.
run_pair() {
  label=$1
  mode=$2
  work="$dir/$label"
  mkdir -p "$work"
  if [ "$mode" = postgres ]; then pg_mode=1; else pg_mode=0; fi
  step "== $label =="

  # Phase one: the leader dies hard, so only the expiry can free the term.
  setup_store "$work/one" 1
  port_a=$(free_port)
  step "serve the first hub on 127.0.0.1:$port_a"
  timeout --signal=KILL 6 "$hub" --data-dir "$work/one" serve --bind "127.0.0.1:$port_a" \
    >"$work/one/a.log" 2>&1 &
  leader=$!
  pids="$pids $leader"
  wait_for_port "$port_a" || fail "the first hub did not open its port"
  grep -q "the hub holds the lease" "$work/one/a.log" || fail "the first hub did not take the lease"

  port_b=$(free_port)
  step "a second hub beside it is refused"
  if "$hub" --data-dir "$work/one" serve --bind "127.0.0.1:$port_b" >"$work/one/refused.log" 2>&1; then
    fail "a second hub served while the first held the lease"
  fi
  grep -q "another hub holds the lease" "$work/one/refused.log" \
    || fail "the second hub failed for another reason"

  step "a standby waits, and takes the term when the leader dies"
  timeout --signal=KILL 40 "$hub" --data-dir "$work/one" serve --bind "127.0.0.1:$port_b" \
    --lease-wait 40 >"$work/one/b.log" 2>&1 &
  pids="$pids $!"
  sleep 1
  if probe_port "$port_b"; then
    fail "the standby opened a port while the first hub still served"
  fi
  wait "$leader" 2>/dev/null || true
  dead=$(date +%s)
  took=-1
  while [ $(( $(date +%s) - dead )) -lt 25 ]; do
    if grep -q "the hub holds the lease" "$work/one/b.log"; then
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
  grep -q '"epoch":2' "$work/one/b.log" || fail "the takeover did not move the epoch to two"

  # Phase two: a clean stop hands the term over instead of leaving it to expire.
  setup_store "$work/two" 2
  port_x=$(free_port)
  step "serve a hub on 127.0.0.1:$port_x and stop it cleanly"
  timeout --signal=TERM 6 "$hub" --data-dir "$work/two" serve --bind "127.0.0.1:$port_x" \
    >"$work/two/x.log" 2>&1 &
  holder=$!
  pids="$pids $holder"
  wait_for_port "$port_x" || fail "the hub that was to stop cleanly never opened its port"

  port_y=$(free_port)
  timeout --signal=KILL 40 "$hub" --data-dir "$work/two" serve --bind "127.0.0.1:$port_y" \
    --lease-wait 30 >"$work/two/y.log" 2>&1 &
  pids="$pids $!"
  sleep 1
  if probe_port "$port_y"; then
    fail "a second hub opened a port while the first held the lease"
  fi
  wait "$holder" 2>/dev/null || true
  stopped=$(date +%s)
  took=-1
  while [ $(( $(date +%s) - stopped )) -lt 12 ]; do
    if grep -q "the hub holds the lease" "$work/two/y.log"; then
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

  # Phase three: a hub stopped with work in hand drains before it hands over, and
  # the hub that follows settles the job the drain could not finish. The job row is
  # written into the store, because no agent runs here: the row this proves is the
  # one a dead hub leaves behind.
  setup_store "$work/three" 3
  port_d=$(free_port)
  step "serve a hub on 127.0.0.1:$port_d with a running job, and stop it cleanly"
  timeout --signal=KILL 60 "$hub" --data-dir "$work/three" serve \
    --bind "127.0.0.1:$port_d" --drain-grace 3 >"$work/three/d.log" 2>&1 &
  draining=$!
  pids="$pids $draining"
  wait_for_port "$port_d" || fail "the hub that was to drain never opened its port"
  record_running_job "$work/three" || fail "a running job could not be recorded"
  asked=$(date +%s)
  kill -TERM "$draining"
  wait "$draining" 2>/dev/null || true
  drained=$(( $(date +%s) - asked ))
  if [ "$drained" -lt 2 ]; then
    fail "the hub stopped in ${drained}s with a job it held; it did not drain"
  fi
  grep -q "the drain grace ended with jobs still running" "$work/three/d.log" \
    || fail "the drain did not report the job it left"
  step "the hub drained for ${drained}s before it stopped"

  port_e=$(free_port)
  step "the hub that follows settles the job the drained hub could not finish"
  timeout --signal=KILL 30 "$hub" --data-dir "$work/three" serve \
    --bind "127.0.0.1:$port_e" --lease-wait 10 >"$work/three/e.log" 2>&1 &
  pids="$pids $!"
  wait_for_port "$port_e" || fail "the hub that followed never opened its port"
  grep -q "settled jobs another hub was running" "$work/three/e.log" \
    || fail "the takeover did not settle the inherited job"
  status=$(sql_scalar "$work/three" "SELECT status FROM jobs WHERE id = 'j-drain'")
  if [ "$status" != "cancelled" ]; then
    fail "the inherited job is ${status}, not cancelled"
  fi
  step "the inherited job is settled"

  unset AERIE_DATABASE_URL || true
}

pg_mode=0
run_pair sqlite file
if [ -n "$pg_base" ]; then
  run_pair postgres postgres
else
  step "no PostgreSQL server answered; the run covers SQLite only"
fi

echo "$prog: the hub lease holds: one served, one waited, and the term moved"
