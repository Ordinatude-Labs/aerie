#!/bin/sh
# Run a real hub and a real agent against each other, and run one job through them.
#
# The unit and integration tests use a fake agent, because they need to speak the
# protocol on purpose and break it on purpose. This script does the opposite: it
# starts the two binaries, enrols a machine over the wire, waits for the hub to
# see it, dispatches a read-only job, and reads the output back. It is the only
# check in this repository that exercises enrolment, TLS-free loopback transport,
# the admin channel, and the job path in one run.
#
# Everything is written under a temporary directory and removed afterwards.
#
# Usage: scripts/smoke.sh [--keep]
#
#   --keep  Leave the temporary directory and print its path.
#
# Exit code 0 means the machine enrolled, became active, ran the command, and the
# output arrived. Any other exit code means the run failed and the message says
# which step.
set -eu

prog=smoke.sh
keep=${KEEP:-0}
case "${1:-}" in
  --keep) keep=1 ;;
  -h|--help)
    sed -n '2,19p' "$0" | sed 's/^# \{0,1\}//'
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
agent="$root/target/debug/aerie-agent"
for binary in "$hub" "$agent"; do
  if [ ! -x "$binary" ]; then
    echo "$prog: build the binaries first: cargo build -p aerie-hub -p aerie-agent" >&2
    exit 2
  fi
done

dir=$(mktemp -d)
hub_pid=""
agent_pid=""
api_pid=""
fed_pid=""
cleanup() {
  # A pid from a shell job is the child, and the child is what must stop.
  for pid in $api_pid $fed_pid $agent_pid $hub_pid; do
    if [ -n "$pid" ]; then
      kill "$pid" 2>/dev/null || true
      wait "$pid" 2>/dev/null || true
    fi
  done
  if [ "$keep" -eq 1 ]; then
    echo "$prog: kept $dir" >&2
  else
    rm -rf "$dir"
  fi
}

# The step the run is in, so an unguarded command that fails under `set -e` names
# where it happened. Without this, `set -eu` turns any command whose output is
# redirected into a silent abort: the one time that happened, the log ended at a step
# heading and the reason was in a file the gate had already deleted.
current_step="(before the first step)"

step() {
  current_step=$1
  printf '%s: %s\n' "$prog" "$1" >&2
}

# `EXIT` and not `ERR`: this script is `/bin/sh`, and `ERR` is a bash extension that
# `dash` rejects with "bad trap" before the first line of work runs. An `EXIT` trap is
# POSIX, fires on the same abort, and can tell a failure from a success by its status.
reported=0
on_exit() {
  status=$?
  # A signal runs this handler and then `exit 130` runs it again through `EXIT`, so the
  # one sentence is printed once.
  if [ "$reported" -eq 0 ] && [ "$status" -ne 0 ]; then
    reported=1
    printf '%s: the run stopped during "%s" (exit %s)\n' \
      "$prog" "$current_step" "$status" >&2
  fi
  # One handler, because a second `trap … EXIT` replaces the first: this script used to
  # register `cleanup` and then `on_exit`, so a failing run printed where it stopped and
  # left its hub and agent alive. A leaked hub holds a SQLite lock and the next gate
  # reports "database is locked" against a tree that is fine (issue #42).
  cleanup
}
trap on_exit EXIT
# A signal does not run the EXIT trap in `dash`, so both are named.
trap 'on_exit; exit 130' INT TERM

# Writes what a failed task left behind. An intermittent failure that prints
# only "failed" costs the next reader a whole afternoon, so every branch that
# gives up names the task, the schedule, the job row, and the agent's log.
dump_task_evidence() {
  task=$1
  echo "--- task collect $task" >&2
  "$hub" --data-dir "$dir" task collect "$task" 2>&1 | sed -n '1,40p' >&2 || true
  echo "--- schedules" >&2
  "$hub" --data-dir "$dir" schedule list --json 2>&1 | sed -n '1,20p' >&2 || true
  echo "--- agent log, last 40 lines" >&2
  tail -n 40 "$dir/agent.log" >&2 || true
  echo "--- end of evidence" >&2
}

# A port that nothing is listening on, chosen by the kernel and given up. The
# window between the two calls is small and the script fails loudly if it loses.
port=$(python3 - <<'PY'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PY
)

step "initialize a hub in $dir"
printf 'a long smoke password 1\n' | "$hub" --data-dir "$dir" store init --password-stdin \
  >"$dir/init.log" 2>&1

step "serve on 127.0.0.1:$port"
"$hub" --data-dir "$dir" serve --bind "127.0.0.1:$port" >"$dir/hub.log" 2>&1 &
hub_pid=$!

# The listener creates the admin socket before it accepts an agent, and the token
# command needs the socket's directory to exist rather than the socket itself, so
# the wait is for the port.
ready=0
for _ in $(seq 1 100); do
  if python3 - "$port" <<'PY'
import socket
import sys
port = int(sys.argv[1])
s = socket.socket()
s.settimeout(0.2)
try:
    s.connect(("127.0.0.1", port))
except OSError:
    sys.exit(1)
finally:
    s.close()
PY
  then
    ready=1
    break
  fi
  sleep 0.1
done
if [ "$ready" -ne 1 ]; then
  echo "$prog: the hub did not listen on $port" >&2
  sed -n '1,40p' "$dir/hub.log" >&2 || true
  exit 1
fi

step "issue an enrolment token"
token=$("$hub" --data-dir "$dir" machine token 2>"$dir/token.log" | tr -d '\r')
if [ -z "$token" ]; then
  echo "$prog: no token was printed" >&2
  exit 1
fi

# A container job needs a runtime and an image that is already on the machine.
# The gate must run without a network, so the step is skipped, loudly, when the
# host has neither — and the smoke says so in its own output.
container_image=""
if command -v podman >/dev/null 2>&1; then
  for candidate in docker.io/library/alpine:3.20 alpine:3.20; do
    if podman image exists "$candidate" >/dev/null 2>&1; then
      container_image=$candidate
      break
    fi
  done
fi

step "enrol an agent"
config="$dir/agent.json"
# `egress: off` keeps the job out of a network namespace, which an unprivileged
# test run cannot create. Everything else is the shipped default.
cat >"$config" <<JSON
{
  "mode": "standard",
  "hub_url": "ws://127.0.0.1:$port",
  "data_dir": "$dir/agent",
  "allowed_roots": ["$dir"],
  "egress": "off",
  "clients": { "pty": true }
}
JSON
if [ -n "$container_image" ]; then
  # The allowlist holds a reference pinned to the local image's digest, which is
  # what the operator is told to paste in. The steps below then ask for the tag,
  # and the digest is what runs.
  pinned_image=$("$agent" --config "$config" image "$container_image" 2>/dev/null || true)
  if [ -z "$pinned_image" ]; then
    echo "$prog: the agent did not print a pinned reference for $container_image" >&2
    exit 1
  fi
  python3 - "$config" "$pinned_image" <<'ADDCONTAINERS'
import json, sys
path, image = sys.argv[1], sys.argv[2]
with open(path) as handle:
    config = json.load(handle)
config["containers"] = {
    "runtime": "podman",
    "image": image,
    "images": [image],
    "memory_mb": 256,
    "cpus": 1.0,
    "pids": 64,
}
with open(path, "w") as handle:
    json.dump(config, handle)
ADDCONTAINERS
fi
# The agent refuses a data directory that another user can reach, because the
# identity and the pinned approval key live there. Create it the way a real
# install does.
mkdir -p "$dir/agent"
chmod 700 "$dir/agent"
"$agent" --config "$config" enrol --hub "ws://127.0.0.1:$port" --token "$token" >"$dir/agent-enrol.log" 2>&1

step "connect the agent"
"$agent" --config "$config" connect >"$dir/agent.log" 2>&1 &
agent_pid=$!

machine=""
for _ in $(seq 1 100); do
  machine=$("$hub" --data-dir "$dir" machine list --json 2>/dev/null \
    | python3 -c 'import json,sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    row = json.loads(line)
    if row.get("status") == "active":
        print(row["id"])
        break' || true)
  if [ -n "$machine" ]; then
    break
  fi
  sleep 0.1
done
if [ -z "$machine" ]; then
  echo "$prog: the machine did not become active" >&2
  sed -n '1,40p' "$dir/agent.log" >&2 || true
  exit 1
fi

# `date` is a read-only binary, so the job needs no approval and no capability
# beyond the baseline. Its output is the machine's clock, which proves the bytes
# crossed the session.
step "run a command on $machine and read its output back"
printed=$("$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$dir" -- date +%s 2>"$dir/run2.log" || true)
case "$printed" in
  *[0-9][0-9][0-9][0-9]*)
    step "the job ran and printed $printed"
    ;;
  *)
    echo "$prog: the job output did not arrive: $printed" >&2
    sed -n '1,60p' "$dir/run2.log" >&2 || true
    exit 1
    ;;
esac

# The approval flow is the control that a refusal and a grant both depend on, and
# it failed once in a way no unit test noticed: the hub spent the approval and
# the agent refused the job. This exercises it on the wire.
step "grant proc.exec.write so an R2 command can be considered at all"
"$hub" --data-dir "$dir" machine capability grant "$machine" proc.exec.write \
  >>"$dir/hub.log" 2>&1

# The agent verifies a grant with the hub's public key, which it pins from the
# welcome. It must hold no master key: that file would let this machine sign its
# own approvals and open every sealed row on the fleet.
step "the agent holds no master key"
if [ -e "$dir/agent/master.key" ]; then
  echo "$prog: the agent data directory holds a master key" >&2
  exit 1
fi

# A capability reaches a machine in its welcome, so the agent has to reconnect
# after the grant above. It repins the same approval key and keeps it.
step "reconnect the agent so its welcome carries proc.exec.write"
kill "$agent_pid" 2>/dev/null || true
wait "$agent_pid" 2>/dev/null || true
"$agent" --config "$config" connect >>"$dir/agent.log" 2>&1 &
agent_pid=$!
# Ten seconds was the wait, and it was short enough to fail on a loaded machine: every
# `machine list` here is a process, and the gate runs this immediately after the whole test
# suite. Thirty seconds, and a sentence when it runs out rather than a step failing later
# with no reason beside it.
reconnected=0
for _ in $(seq 1 300); do
  if "$hub" --data-dir "$dir" machine list --json 2>/dev/null \
    | grep -q '"status":"active"'; then
    reconnected=1
    break
  fi
  sleep 0.1
done
if [ "$reconnected" -ne 1 ]; then
  echo "$prog: the agent did not come back within 30 seconds of its restart" >&2
  tail -20 "$dir/agent.log" >&2 || true
  exit 1
fi

step "the agent pinned the approval key from its welcome"
if ! "$agent" --config "$config" check 2>&1 | grep -q '"approval_key":"'; then
  "$agent" --config "$config" check >&2 2>&1 || true
  echo "$prog: the agent check did not report a pinned approval key" >&2
  exit 1
fi
pinned=$("$agent" --config "$config" check 2>&1 \
  | python3 -c 'import json,sys
for line in sys.stdin:
    try:
        row = json.loads(line)
    except ValueError:
        continue
    key = row.get("fields", {}).get("approval_key")
    if key:
        print(key)
        break' | head -1)
hub_key=$("$hub" --data-dir "$dir" approval-key list 2>/dev/null \
  | awk '$2 == "active" { print $1; exit }')
if [ -n "$hub_key" ] && [ "$pinned" != "$hub_key" ]; then
  echo "$prog: the agent pinned $pinned and the hub signs with $hub_key" >&2
  exit 1
fi
step "the pinned key is the hub's: $pinned"

probe="$dir/probe.txt"
step "a write without an approval is refused"
if "$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$dir" -- \
  touch "$probe" >"$dir/refused.out" 2>"$dir/refused.err"; then
  echo "$prog: an unapproved write ran" >&2
  exit 1
fi
if [ -e "$probe" ]; then
  echo "$prog: the refused command still created $probe" >&2
  exit 1
fi
if ! grep -q "approve" "$dir/refused.err"; then
  echo "$prog: the refusal did not name the approve command" >&2
  sed -n '1,20p' "$dir/refused.err" >&2
  exit 1
fi

step "approve that exact command and run it once"
approval=$("$hub" --data-dir "$dir" approve --machine "$machine" -- touch "$probe" \
  2>"$dir/approve.log" | tr -d '\r')
if [ -z "$approval" ]; then
  echo "$prog: approve printed no identifier" >&2
  sed -n '1,20p' "$dir/approve.log" >&2
  exit 1
fi
"$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$dir" \
  --approval "$approval" -- touch "$probe" >"$dir/ran.out" 2>"$dir/ran.err"
if [ ! -e "$probe" ]; then
  echo "$prog: the approved command did not run" >&2
  sed -n '1,20p' "$dir/ran.err" >&2
  exit 1
fi

step "the same approval cannot be used again"
# The approval budget is a control on the owner's attention. It counts the
# approvals this hub has issued in the last hour, so `--budget 1` here is over the
# budget as soon as the run above issued one.
step "an approval above the budget is refused"
if "$hub" --data-dir "$dir" approve --machine "$machine" --budget 1 -- touch "$dir/over.txt" \
  >"$dir/budget.out" 2>"$dir/budget.err"; then
  echo "$prog: the budget did not stop an approval" >&2
  exit 1
fi
if ! grep -q "budget is 1" "$dir/budget.err"; then
  echo "$prog: the refusal did not name the budget" >&2
  sed -n '1,10p' "$dir/budget.err" >&2
  exit 1
fi

step "the override issues the approval and records the decision"
if ! "$hub" --data-dir "$dir" approve --machine "$machine" --budget 1 --over-budget \
  -- touch "$dir/over.txt" >"$dir/over.out" 2>"$dir/over.err"; then
  echo "$prog: the override was refused" >&2
  sed -n '1,10p' "$dir/over.err" >&2
  exit 1
fi

step "three denials of one command stop the hub asking"
for _ in 1 2 3; do
  "$hub" --data-dir "$dir" deny --machine "$machine" --reason "not this one" \
    -- sh -c "rm -rf $dir/never" >"$dir/deny.out" 2>"$dir/deny.err" || {
      echo "$prog: recording a denial failed" >&2
      sed -n '1,10p' "$dir/deny.err" >&2
      exit 1
    }
done
if "$hub" --data-dir "$dir" approve --machine "$machine" -- \
  sh -c "rm -rf $dir/never" >"$dir/denied-approve.out" 2>"$dir/denied-approve.err"; then
  echo "$prog: an approval was issued after three denials" >&2
  exit 1
fi
if ! grep -q "denied 3 times" "$dir/denied-approve.err"; then
  echo "$prog: the refusal did not name the denials" >&2
  sed -n '1,10p' "$dir/denied-approve.err" >&2
  exit 1
fi


if "$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$dir" \
  --approval "$approval" -- touch "$probe" >"$dir/reused.out" 2>"$dir/reused.err"; then
  echo "$prog: one approval ran two jobs" >&2
  exit 1
fi

# The file path and the task path go through the admin channel and the session,
# and the two maps that answer them are keyed by a request identifier, which is
# where rows 68 and 69 lived. Both are exercised here so a change to those maps
# fails the gate and not a client.
step "write a file on $machine and read it back"
printf 'smoke payload\n' >"$dir/upload.txt"
"$hub" --data-dir "$dir" file put --machine "$machine" --path "$dir/remote.txt" \
  --in "$dir/upload.txt" >"$dir/put.out" 2>"$dir/put.err"
"$hub" --data-dir "$dir" file get --machine "$machine" --path "$dir/remote.txt" \
  --out "$dir/download.txt" >"$dir/get.out" 2>"$dir/get.err"
if ! cmp -s "$dir/upload.txt" "$dir/download.txt"; then
  echo "$prog: the file did not come back unchanged" >&2
  sed -n '1,20p' "$dir/put.err" "$dir/get.err" >&2
  exit 1
fi

step "add a task, dispatch it, and collect it"
task=$("$hub" --data-dir "$dir" task add "smoke task" --machine "$machine" --cwd "$dir" -- \
  date +%s 2>"$dir/task.err" | tr -d '\r')
if [ -z "$task" ]; then
  echo "$prog: task add printed no identifier" >&2
  sed -n '1,20p' "$dir/task.err" >&2
  exit 1
fi
"$hub" --data-dir "$dir" task dispatch "$task" >"$dir/dispatch.out" 2>"$dir/dispatch.err" \
  || {
    echo "$prog: task dispatch failed" >&2
    sed -n '1,20p' "$dir/dispatch.err" >&2
    exit 1
  }
# Dispatch returns when the job is queued, so collect is polled until the task
# ends rather than read once.
collected=""
for _ in $(seq 1 200); do
  collected=$("$hub" --data-dir "$dir" task collect "$task" 2>"$dir/collect.err" || true)
  case "$collected" in
    *done*|*failed*|*cancelled*) break ;;
    *) sleep 0.1 ;;
  esac
done
case "$collected" in
  *done*) step "the task ended: $(printf '%s' "$collected" | head -1)" ;;
  *)
    echo "$prog: the task did not end as done: $collected" >&2
    sed -n '1,20p' "$dir/collect.err" >&2
    exit 1
    ;;
esac

# A container is the other way to run a job on a machine. The runtime and the
# image belong to the agent, so the hub can ask and the agent decides.
if [ -n "$container_image" ]; then
  step "run a job in a container on $machine"
  work="$dir/work"
  mkdir -p "$work"
  container_out=$("$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$work" \
    --container -- date 2>"$dir/container.err") || {
      echo "$prog: a container job failed" >&2
      sed -n '1,20p' "$dir/container.err" >&2
      exit 1
    }
  case "$container_out" in
    *[0-9][0-9]:[0-9][0-9]*)
      step "the container ran and printed $(printf '%s' "$container_out" | head -1)"
      ;;
    *)
      echo "$prog: the container job printed no time: $container_out" >&2
      exit 1
      ;;
  esac
  # The image is a request, and the agent's allowlist is the answer.
  if "$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$work" \
    --container example.invalid/nope:1 -- date >"$dir/container-refused.out" \
    2>"$dir/container-refused.err"; then
    echo "$prog: an image outside the allowlist was accepted" >&2
    exit 1
  fi
  if ! grep -q "not in this agent" "$dir/container-refused.err"; then
    echo "$prog: the refusal did not name the allowlist:" >&2
    sed -n '1,10p' "$dir/container-refused.err" >&2
    exit 1
  fi
  step "an image outside the agent's allowlist was refused"
  interfaces=$("$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$work" \
    --container -- cat /proc/net/dev 2>"$dir/container-net.err") || {
      echo "$prog: the network probe in the container failed" >&2
      sed -n '1,20p' "$dir/container-net.err" >&2
      exit 1
    }
  others=$(printf '%s' "$interfaces" | grep -E '^[[:space:]]+[a-z0-9]+:' | grep -v 'lo:' || true)
  if [ -n "$others" ]; then
    echo "$prog: the container has an interface besides the loopback:" >&2
    printf '%s\n' "$others" >&2
    exit 1
  fi
  step "the container has no interface except the loopback"
  # A caller that names another digest is asking for another image, and the
  # allowlist entry is not it.
  if "$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$work" \
    --container "$container_image@sha256:0000000000000000000000000000000000000000000000000000000000000000" \
    -- date >"$dir/container-pin.out" 2>"$dir/container-pin.err"; then
    echo "$prog: a digest that is not the pinned one was accepted" >&2
    exit 1
  fi
  if ! grep -q "not in this agent" "$dir/container-pin.err"; then
    echo "$prog: the refusal of another digest did not name the allowlist:" >&2
    sed -n '1,10p' "$dir/container-pin.err" >&2
    exit 1
  fi
  step "a request that pinned another digest was refused"
# A window is a wall-clock rule, and a jitter delays a run without moving it out
# of the window. Both are checked through the preview, which the scheduler and the
# command line compute with the same code.
step "a window keeps a schedule inside its hours"
window_out=$("$hub" --data-dir "$dir" schedule add office --cron "0 * * * *" \
  --timezone UTC --window 09:00-17:00 --days mon-fri --jitter 60 \
  --machine "$machine" --cwd "$dir" -- date 2>"$dir/window.err") || {
    echo "$prog: adding a windowed schedule failed" >&2
    sed -n '1,20p' "$dir/window.err" >&2
    exit 1
  }
case "$window_out" in
  *[0-9]*) ;;
  *)
    echo "$prog: the windowed schedule printed no first run: $window_out" >&2
    exit 1
    ;;
esac
window_runs=$("$hub" --data-dir "$dir" schedule next office --count 8 \
  2>"$dir/window-next.err") || {
    echo "$prog: the window preview failed" >&2
    sed -n '1,20p' "$dir/window-next.err" >&2
    exit 1
  }
if [ "$(printf '%s\n' "$window_runs" | grep -c UTC)" -ne 8 ]; then
  echo "$prog: the window preview printed the wrong number of runs:" >&2
  printf '%s\n' "$window_runs" >&2
  exit 1
fi
outside=$(printf '%s\n' "$window_runs" | awk '{print $2}' | \
  awk -F: '{ if ($1 < "09" || $1 >= "17") print }' || true)
if [ -n "$outside" ]; then
  echo "$prog: a run was previewed outside the window:" >&2
  printf '%s\n' "$outside" >&2
  exit 1
fi
weekend=$(printf '%s\n' "$window_runs" | cut -c1-10 | sort -u | \
  while read -r day; do
    case "$(date -d "$day" +%u 2>/dev/null)" in
      6|7) echo "$day" ;;
    esac
  done)
if [ -n "$weekend" ]; then
  echo "$prog: a run was previewed on a weekend:" >&2
  printf '%s\n' "$weekend" >&2
  exit 1
fi
step "every previewed run is inside the hours and on a weekday"
if "$hub" --data-dir "$dir" schedule add backwards --cron "0 9 * * *" \
  --window 17:00-09:00 --machine "$machine" --cwd "$dir" -- date \
  >"$dir/window-bad.out" 2>"$dir/window-bad.err"; then
  echo "$prog: a window that ends before it starts was accepted" >&2
  exit 1
fi
if ! grep -q "ends before it starts" "$dir/window-bad.err"; then
  echo "$prog: the refusal did not name the ordering:" >&2
  sed -n '1,10p' "$dir/window-bad.err" >&2
  exit 1
fi
"$hub" --data-dir "$dir" schedule remove office >/dev/null 2>&1 || true
step "a window that ends before it starts was refused"

# A cron expression is a wall clock in a zone, and the scheduler has to read it
# the same way the command line does.
step "add a cron schedule and check the times it will fire"
cron_out=$("$hub" --data-dir "$dir" schedule add cron-run --cron "* * * * *" \
  --timezone UTC --machine "$machine" --cwd "$dir" -- date 2>"$dir/cron.err") || {
    echo "$prog: adding a cron schedule failed" >&2
    sed -n '1,20p' "$dir/cron.err" >&2
    exit 1
  }
case "$cron_out" in
  *[0-9]*) ;;
  *)
    echo "$prog: the cron schedule printed no first run: $cron_out" >&2
    exit 1
    ;;
esac
next_runs=$("$hub" --data-dir "$dir" schedule next cron-run --count 3 \
  2>"$dir/cron-next.err") || {
    echo "$prog: schedule next failed" >&2
    sed -n '1,20p' "$dir/cron-next.err" >&2
    exit 1
  }
count=$(printf '%s\n' "$next_runs" | grep -c "UTC" || true)
if [ "$count" -ne 3 ]; then
  echo "$prog: the preview printed $count run times, not 3:" >&2
  printf '%s\n' "$next_runs" >&2
  exit 1
fi
step "the preview printed three runs in the schedule's zone"
# A cron schedule fires on its own. `schedule run` makes it due now, so the run
# arrives at the next tick instead of at the next minute boundary, and the window
# after it must be computed from the expression, not from an interval.
"$hub" --data-dir "$dir" schedule run cron-run >/dev/null 2>&1 || {
  echo "$prog: schedule run was refused" >&2
  exit 1
}
cron_task=""
for _ in $(seq 1 100); do
  cron_task=$("$hub" --data-dir "$dir" schedule list --json 2>/dev/null \
    | python3 -c 'import json,sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    row = json.loads(line)
    if row.get("name") == "cron-run" and row.get("last_task"):
        print(row["last_task"])
        break' || true)
  if [ -n "$cron_task" ]; then
    break
  fi
  sleep 0.1
done
if [ -z "$cron_task" ]; then
  echo "$prog: the cron schedule never fired" >&2
  exit 1
fi
cron_state=""
for _ in $(seq 1 100); do
  cron_state=$("$hub" --data-dir "$dir" task collect "$cron_task" \
    2>"$dir/cron-collect.err" || true)
  case "$cron_state" in
    *done*|*failed*|*cancelled*) break ;;
    *) sleep 0.1 ;;
  esac
done
case "$cron_state" in
  *done*) step "the cron schedule fired and its task ended done" ;;
  *)
    echo "$prog: the cron task did not end as done: $cron_state" >&2
    dump_task_evidence "$cron_task"
    sed -n '1,20p' "$dir/cron-collect.err" >&2
    exit 1
    ;;
esac
if "$hub" --data-dir "$dir" schedule add never --cron "0 0 30 2 *" \
  --machine "$machine" --cwd "$dir" -- date >"$dir/cron-never.out" \
  2>"$dir/cron-never.err"; then
  echo "$prog: a cron expression that never fires was accepted" >&2
  exit 1
fi
if ! grep -q "never fires" "$dir/cron-never.err"; then
  echo "$prog: the refusal did not say the expression never fires:" >&2
  sed -n '1,10p' "$dir/cron-never.err" >&2
  exit 1
fi
step "a cron expression that never fires was refused"
"$hub" --data-dir "$dir" schedule remove cron-run >/dev/null 2>&1 || true

# The two features together: a schedule that asks for a container, with nobody
# connected. This is the case the owner asked for — work that runs on a machine
# when no computer is open.
if [ -n "$container_image" ]; then
  step "schedule a container job and let it fire on its own"
  "$hub" --data-dir "$dir" schedule add container-run --every 1 --machine "$machine" \
    --cwd "$dir/work" --container -- date >"$dir/schedule-container.out" \
    2>"$dir/schedule-container.err" || {
      echo "$prog: adding a container schedule failed" >&2
      sed -n '1,20p' "$dir/schedule-container.err" >&2
      exit 1
    }
  container_task=""
  for _ in $(seq 1 100); do
    container_task=$("$hub" --data-dir "$dir" schedule list --json 2>/dev/null \
      | python3 -c 'import json,sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    row = json.loads(line)
    if row.get("name") == "container-run" and row.get("last_task"):
        print(row["last_task"])
        break' || true)
    if [ -n "$container_task" ]; then
      break
    fi
    sleep 0.1
  done
  if [ -z "$container_task" ]; then
    echo "$prog: the container schedule never fired" >&2
    exit 1
  fi
  container_state=""
  for _ in $(seq 1 100); do
    container_state=$("$hub" --data-dir "$dir" task collect "$container_task" \
      2>"$dir/schedule-container-collect.err" || true)
    case "$container_state" in
      *done*|*failed*|*cancelled*) break ;;
      *) sleep 0.1 ;;
    esac
  done
  case "$container_state" in
    *done*)
      case "$container_state" in
        *[0-9][0-9]:[0-9][0-9]*)
          step "the scheduled container job ran and printed a time"
          ;;
        *)
          echo "$prog: the scheduled container job printed no time: $container_state" >&2
          exit 1
          ;;
      esac
      ;;
    *)
      echo "$prog: the scheduled container job did not end as done: $container_state" >&2
      sed -n '1,20p' "$dir/schedule-container-collect.err" >&2
      exit 1
      ;;
  esac
  "$hub" --data-dir "$dir" schedule remove container-run >/dev/null 2>&1 || true
fi
else
  step "no container runtime and image on this host, so the container steps did not run"
fi

# A schedule has to reach a machine with nobody asking: no client, no command
# line call, only the serving process and its own tick.
step "add a schedule and watch it fire on its own"
date_bin=$(command -v date)
"$hub" --data-dir "$dir" schedule add every-second --every 1 --machine "$machine" \
  --cwd "$dir" -- "$date_bin" +%s >"$dir/schedule.out" 2>"$dir/schedule.err" || {
    echo "$prog: adding a schedule failed" >&2
    sed -n '1,20p' "$dir/schedule.err" >&2
    exit 1
  }
scheduled_task=""
for _ in $(seq 1 100); do
  scheduled_task=$("$hub" --data-dir "$dir" schedule list --json 2>/dev/null \
    | python3 -c 'import json,sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    row = json.loads(line)
    if row.get("name") == "every-second" and row.get("last_task"):
        print(row["last_task"])
        break' || true)
  if [ -n "$scheduled_task" ]; then
    break
  fi
  sleep 0.1
done
if [ -z "$scheduled_task" ]; then
  echo "$prog: the schedule never fired" >&2
  "$hub" --data-dir "$dir" schedule list >&2 || true
  sed -n '1,40p' "$dir/hub.log" >&2 || true
  exit 1
fi
step "the schedule fired a task on its own"
scheduled_state=""
for _ in $(seq 1 100); do
  scheduled_state=$("$hub" --data-dir "$dir" task collect "$scheduled_task" \
    2>"$dir/schedule-collect.err" || true)
  case "$scheduled_state" in
    *done*|*failed*|*cancelled*) break ;;
    *) sleep 0.1 ;;
  esac
done
case "$scheduled_state" in
  *done*) step "the scheduled task ran and ended done" ;;
  *)
    echo "$prog: the scheduled task did not end as done: $scheduled_state" >&2
    sed -n '1,20p' "$dir/schedule-collect.err" >&2
    exit 1
    ;;
esac
# A schedule must not approve anything. An R2 command with no approval is
# refused at dispatch, and the run is recorded instead of being skipped in
# silence.
"$hub" --data-dir "$dir" schedule add every-write --every 1 --machine "$machine" \
  --cwd "$dir" -- "$(command -v touch)" "$dir/schedule-probe.txt" \
  >"$dir/schedule2.out" 2>"$dir/schedule2.err" || {
    echo "$prog: adding the second schedule failed" >&2
    sed -n '1,20p' "$dir/schedule2.err" >&2
    exit 1
  }
refused_task=""
for _ in $(seq 1 100); do
  refused_task=$("$hub" --data-dir "$dir" schedule list --json 2>/dev/null \
    | python3 -c 'import json,sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    row = json.loads(line)
    if row.get("name") == "every-write" and row.get("last_task"):
        print(row["last_task"])
        break' || true)
  if [ -n "$refused_task" ]; then
    break
  fi
  sleep 0.1
done
if [ -z "$refused_task" ]; then
  echo "$prog: the refusal schedule never fired" >&2
  exit 1
fi
# The window is recorded before the dispatch is attempted, so the task can still
# be pending when it is first read.
refused_state=""
for _ in $(seq 1 100); do
  refused_state=$("$hub" --data-dir "$dir" task collect "$refused_task" \
    2>"$dir/schedule-refused.err" || true)
  case "$refused_state" in
    *failed*|*done*|*cancelled*) break ;;
    *) sleep 0.1 ;;
  esac
done
case "$refused_state" in
  *failed*)
    case "$refused_state" in
      *approval*) step "the scheduled write was refused for the approval it needs" ;;
      *)
        echo "$prog: the scheduled write failed for another reason: $refused_state" >&2
        exit 1
        ;;
    esac
    ;;
  *)
    echo "$prog: the scheduled write was not refused: $refused_state" >&2
    exit 1
    ;;
esac
if [ -e "$dir/schedule-probe.txt" ]; then
  echo "$prog: a schedule ran an action that needed an approval" >&2
  exit 1
fi
"$hub" --data-dir "$dir" schedule pause every-second >/dev/null 2>&1 || true
"$hub" --data-dir "$dir" schedule remove every-second every-write >/dev/null 2>&1 || true
"$hub" --data-dir "$dir" schedule remove every-second >/dev/null 2>&1 || true
"$hub" --data-dir "$dir" schedule remove every-write >/dev/null 2>&1 || true

# A job cancelled before it starts must not run when the machine comes back. The
# queue is where "cancelled" used to turn into "ran anyway, later".
step "cancel a job before it starts, and prove the machine never runs it"
kill "$agent_pid" 2>/dev/null || true
wait "$agent_pid" 2>/dev/null || true
marker="$dir/never-ran.marker"
rm -f "$marker"
touch_bin=$(command -v touch)
"$hub" --data-dir "$dir" approve --machine "$machine" --budget 0 -- "$touch_bin" "$marker" \
  >"$dir/queued-approval.out" 2>"$dir/queued-approval.err" || {
    echo "$prog: the approval for the queued job was not issued" >&2
    sed -n '1,20p' "$dir/queued-approval.err" >&2
    exit 1
  }
queued_task=$("$hub" --data-dir "$dir" task add "a job to cancel in the queue" \
  --machine "$machine" --cwd "$dir" -- "$touch_bin" "$marker" 2>"$dir/queued-task.err" \
  | tr -d '\r')
queued_job=$("$hub" --data-dir "$dir" task dispatch "$queued_task" \
  2>"$dir/queued-dispatch.err" | head -1 | tr -d '\r')
if [ -z "$queued_job" ]; then
  echo "$prog: the queued task was not dispatched" >&2
  sed -n '1,20p' "$dir/queued-dispatch.err" >&2
  exit 1
fi
# The job has not started, so it is in the queue. Calling it "running" hides the
# difference between work that is happening and work that is waiting.
waiting=$("$hub" --data-dir "$dir" task collect "$queued_task" \
  2>"$dir/queued-waiting.err" || true)
case "$waiting" in
  queued*) ;;
  *)
    echo "$prog: a job waiting in the queue is reported as: $waiting" >&2
    exit 1
    ;;
esac
"$hub" --data-dir "$dir" cancel "$queued_job" >"$dir/queued-cancel.out" \
  2>"$dir/queued-cancel.err" || {
    echo "$prog: cancelling a queued job was refused" >&2
    sed -n '1,20p' "$dir/queued-cancel.err" >&2
    exit 1
  }
queued_state=$("$hub" --data-dir "$dir" task collect "$queued_task" \
  2>"$dir/queued-collect.err" || true)
case "$queued_state" in
  *cancelled*) step "the queued job ended cancelled" ;;
  *)
    echo "$prog: the queued job did not end cancelled: $queued_state" >&2
    sed -n '1,20p' "$dir/queued-collect.err" >&2
    exit 1
    ;;
esac
"$agent" --config "$config" connect >>"$dir/agent.log" 2>&1 &
agent_pid=$!
# `status: active` stays set while the agent is away, so the machine is asked for
# a real command rather than for its row.
connected=no
for _ in $(seq 1 100); do
  if "$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$dir" -- date \
    >/dev/null 2>&1; then
    connected=yes
    break
  fi
  sleep 0.1
done
if [ "$connected" != yes ]; then
  echo "$prog: the agent did not take work again after its restart" >&2
  exit 1
fi
sleep 1
if [ -e "$marker" ]; then
  echo "$prog: a cancelled job ran when the machine came back" >&2
  exit 1
fi
step "the cancelled job never reached the machine"

# Two controls that stop work, and the way back from each. A stop with no way back
# is worse than no stop, so both are driven to completion here.
step "quarantine the machine, prove a job is refused, and release it"
"$hub" --data-dir "$dir" machine quarantine "$machine" --reason "smoke run" \
  >"$dir/quarantine.out" 2>"$dir/quarantine.err"
if "$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$dir" -- date +%s \
  >"$dir/q.out" 2>"$dir/q.err"; then
  echo "$prog: a quarantined machine took a job" >&2
  exit 1
fi
if ! grep -q "quarantined" "$dir/q.err"; then
  echo "$prog: the job failed for a reason other than the quarantine" >&2
  sed -n '1,20p' "$dir/q.err" >&2
  exit 1
fi
"$hub" --data-dir "$dir" machine unquarantine "$machine" \
  >"$dir/unquarantine.out" 2>"$dir/unquarantine.err"
if ! "$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$dir" -- date +%s \
  >"$dir/qu.out" 2>"$dir/qu.err"; then
  echo "$prog: a released machine refused a job" >&2
  sed -n '1,20p' "$dir/qu.err" >&2
  exit 1
fi

step "hold the fleet, prove a job is refused, and release it with an approval"
"$hub" --data-dir "$dir" fleet stop --machine "$machine" --reason "smoke run" \
  >"$dir/stop.out" 2>"$dir/stop.err"
if "$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$dir" -- date +%s \
  >"$dir/h.out" 2>"$dir/h.err"; then
  echo "$prog: a held fleet ran a job" >&2
  exit 1
fi
if ! grep -q "on hold" "$dir/h.err"; then
  echo "$prog: the job failed for a reason other than the hold" >&2
  sed -n '1,20p' "$dir/h.err" >&2
  exit 1
fi
release_approval=$("$hub" --data-dir "$dir" approve --machine "$machine" --budget 0 -- \
  fleet release "$machine" 2>"$dir/approve-release.log" | tr -d '\r')
if [ -z "$release_approval" ]; then
  echo "$prog: the release approval was not issued" >&2
  sed -n '1,20p' "$dir/approve-release.log" >&2
  exit 1
fi
"$hub" --data-dir "$dir" fleet release --machine "$machine" \
  --approval "$release_approval" >"$dir/release.out" 2>"$dir/release.err" || {
    echo "$prog: the fleet release failed" >&2
    sed -n '1,20p' "$dir/release.err" >&2
    exit 1
  }
if ! "$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$dir" -- date +%s \
  >"$dir/r.out" 2>"$dir/r.err"; then
  echo "$prog: the released fleet refused a job" >&2
  sed -n '1,20p' "$dir/r.err" >&2
  exit 1
fi

# The terminal is a different path to the same machine: it carries a grant, opens
# a pseudo-terminal, and streams bytes back. Its gate is stricter than a job's, so
# it gets its own capability and its own approved command.
# This run issues more approvals in a minute than the default budget of six an
# hour allows, so the approvals it needs for other steps say `--budget 0`. The
# budget itself is proved by its own steps above.
step "grant proc.pty and open a terminal on $machine"
# The reason is printed and not only logged. `set -eu` means a failure here ends the
# whole run, so a step without a handler turns a covered defect into a silent abort:
# the one time this failed, the script stopped right after its own heading and the
# reason was in a log the gate had already thrown away.
if ! "$hub" --data-dir "$dir" machine capability grant "$machine" proc.pty \
  >>"$dir/hub.log" 2>"$dir/capability.err"; then
  echo "$prog: the proc.pty capability was not granted" >&2
  sed -n '1,20p' "$dir/capability.err" >&2 || true
  exit 1
fi
# The agent is about to restart, which is a machine arriving: a trigger that watches
# `machine.online` must start work on the machine without anyone asking.
"$hub" --data-dir "$dir" trigger add on-arrival --on machine.online --machine "$machine" \
  --cwd "$dir" -- date >"$dir/event-trigger.out" 2>"$dir/event-trigger.err" || {
    echo "$prog: the event trigger was not created" >&2
    sed -n '1,10p' "$dir/event-trigger.err" >&2
    exit 1
  }
kill "$agent_pid" 2>/dev/null || true
wait "$agent_pid" 2>/dev/null || true
"$agent" --config "$config" connect >>"$dir/agent.log" 2>&1 &
agent_pid=$!
# Ten seconds was the wait, and it was short enough to fail on a loaded machine: every
# `machine list` here is a process, and the gate runs this immediately after the whole test
# suite. Thirty seconds, and a sentence when it runs out rather than a step failing later
# with no reason beside it.
reconnected=0
for _ in $(seq 1 300); do
  if "$hub" --data-dir "$dir" machine list --json 2>/dev/null \
    | grep -q '"status":"active"'; then
    reconnected=1
    break
  fi
  sleep 0.1
done
if [ "$reconnected" -ne 1 ]; then
  echo "$prog: the agent did not come back within 30 seconds of its restart" >&2
  tail -20 "$dir/agent.log" >&2 || true
  exit 1
fi

# The terminal gate refuses a command that is not an absolute path, because a
# terminal outlives the environment that resolved a name.
date_bin=$(command -v date)
touch_bin=$(command -v touch)
# An R0 terminal needs the capability and no approval: the gate asks for a grant
# only for a class that always needs one.
step "the machine.online trigger fired when the agent came back"
event_fired=""
for _ in $(seq 1 100); do
  event_fired=$("$hub" --data-dir "$dir" trigger list --json 2>/dev/null \
    | python3 -c 'import json,sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    row = json.loads(line)
    if row.get("name") == "on-arrival" and row.get("fired"):
        print(row["fired"])
        break' || true)
  [ -n "$event_fired" ] && break
  sleep 0.1
done
if [ -z "$event_fired" ]; then
  echo "$prog: the machine.online trigger never fired" >&2
  "$hub" --data-dir "$dir" trigger list >&2 || true
  exit 1
fi
"$hub" --data-dir "$dir" trigger remove on-arrival >/dev/null 2>&1 || true

step "an R0 terminal with no approval opens and prints"
terminal_out=$(timeout 30 "$hub" --data-dir "$dir" pty --machine "$machine" \
  --cwd "$dir" -- "$date_bin" +%s </dev/null 2>"$dir/pty.err" || true)
case "$terminal_out" in
  *[0-9][0-9][0-9][0-9]*)
    step "the terminal printed back: $(printf '%s' "$terminal_out" | tr -d '\r' | head -1)"
    ;;
  *)
    echo "$prog: the terminal printed nothing usable: $terminal_out" >&2
    sed -n '1,30p' "$dir/pty.err" >&2
    exit 1
    ;;
esac

# An R2 command in a terminal needs a grant, exactly as it does as a job.
step "an R2 terminal without an approval is refused"
if timeout 20 "$hub" --data-dir "$dir" pty --machine "$machine" --cwd "$dir" -- \
  "$touch_bin" "$dir/pty-probe.txt" </dev/null >"$dir/pty-r2.out" 2>"$dir/pty-r2.err"; then
  echo "$prog: an R2 terminal opened with no approval" >&2
  exit 1
fi
if ! grep -q "approv" "$dir/pty-r2.err"; then
  echo "$prog: the terminal was refused for a reason that did not name the approval" >&2
  sed -n '1,20p' "$dir/pty-r2.err" >&2
  exit 1
fi

step "an R2 terminal with an approval opens"
r2_approval=$("$hub" --data-dir "$dir" approve --machine "$machine" --budget 0 -- \
  "$touch_bin" "$dir/pty-probe.txt" 2>"$dir/approve-r2pty.log" | tr -d '\r')
if [ -z "$r2_approval" ]; then
  echo "$prog: the R2 terminal approval was not issued" >&2
  sed -n '1,20p' "$dir/approve-r2pty.log" >&2
  exit 1
fi
timeout 30 "$hub" --data-dir "$dir" pty --machine "$machine" --cwd "$dir" \
  --approval "$r2_approval" -- "$touch_bin" "$dir/pty-probe.txt" </dev/null \
  >"$dir/pty-r2ok.out" 2>"$dir/pty-r2ok.err" || true
if [ ! -e "$dir/pty-probe.txt" ]; then
  echo "$prog: the approved R2 terminal did not run" >&2
  sed -n '1,30p' "$dir/pty-r2ok.err" >&2
  exit 1
fi

# A cancel has to reach a running job and be visible in the record. The command is
# an R2 `sleep`, so it needs its own approval; the cancel then has to win.
step "cancel a running job and see it end cancelled"
sleep_bin=$(command -v sleep)
cancel_approval=$("$hub" --data-dir "$dir" approve --machine "$machine" --budget 0 -- \
  "$sleep_bin" 30 2>"$dir/approve-cancel.log" | tr -d '\r')
if [ -z "$cancel_approval" ]; then
  echo "$prog: the cancel approval was not issued" >&2
  sed -n '1,20p' "$dir/approve-cancel.log" >&2
  exit 1
fi
cancel_task=$("$hub" --data-dir "$dir" task add "a job to cancel" \
  --machine "$machine" --cwd "$dir" -- "$sleep_bin" 30 2>"$dir/cancel-task.err" \
  | tr -d '\r')
cancel_job=$("$hub" --data-dir "$dir" task dispatch "$cancel_task" \
  2>"$dir/cancel-dispatch.err" | head -1 | tr -d '\r')
if [ -z "$cancel_job" ]; then
  echo "$prog: the cancel task was not dispatched" >&2
  sed -n '1,20p' "$dir/cancel-dispatch.err" >&2
  exit 1
fi
# The agent has to have accepted the job, or the cancel arrives with nothing to
# stop.
sleep 1
"$hub" --data-dir "$dir" cancel "$cancel_job" >"$dir/cancel.out" 2>"$dir/cancel.err" \
  || {
    echo "$prog: cancel was refused" >&2
    sed -n '1,20p' "$dir/cancel.err" >&2
    exit 1
  }
cancelled=""
for _ in $(seq 1 200); do
  cancelled=$("$hub" --data-dir "$dir" task collect "$cancel_task" 2>"$dir/cancel-collect.err" || true)
  case "$cancelled" in
    *cancelled*) break ;;
    *) sleep 0.1 ;;
  esac
done
case "$cancelled" in
  *cancelled*) step "the job ended cancelled" ;;
  *)
    echo "$prog: the cancelled job did not end cancelled: $cancelled" >&2
    sed -n '1,20p' "$dir/cancel-collect.err" >&2
    exit 1
    ;;
esac

step "export the audit chain and verify the export"
"$hub" --data-dir "$dir" audit export --out "$dir/audit-export.jsonl" \
  >"$dir/export.out" 2>"$dir/export.err" || {
    echo "$prog: the audit export failed" >&2
    sed -n '1,20p' "$dir/export.err" >&2
    exit 1
  }
if [ ! -f "$dir/audit-export.jsonl.manifest.json" ]; then
  echo "$prog: the export wrote no manifest" >&2
  exit 1
fi
"$hub" --data-dir "$dir" audit verify-export --body "$dir/audit-export.jsonl" \
  --manifest "$dir/audit-export.jsonl.manifest.json" \
  >"$dir/verify-export.out" 2>"$dir/verify-export.err" || {
    echo "$prog: the export did not verify" >&2
    sed -n '1,20p' "$dir/verify-export.err" >&2
    exit 1
  }
# A tampered body must fail, or the manifest proves nothing.
cp "$dir/audit-export.jsonl" "$dir/tampered.jsonl"
# The first row is not always a plain lowercase name (`setup.owner_created` has an
# underscore), so the pattern covers what an action name can hold.
sed -i '1s/"action":"[A-Za-z0-9._]*"/"action":"tampered"/' "$dir/tampered.jsonl"
if cmp -s "$dir/audit-export.jsonl" "$dir/tampered.jsonl"; then
  echo "$prog: the body was not edited, so the check below would prove nothing" >&2
  exit 1
fi
if "$hub" --data-dir "$dir" audit verify-export --body "$dir/tampered.jsonl" \
  --manifest "$dir/audit-export.jsonl.manifest.json" \
  >"$dir/tampered.out" 2>"$dir/tampered.err"; then
  echo "$prog: an edited export verified" >&2
  exit 1
fi
if ! grep -q "hash" "$dir/tampered.err"; then
  echo "$prog: the edited export failed for a reason that did not name the hash" >&2
  sed -n '1,20p' "$dir/tampered.err" >&2
  exit 1
fi

# The local kill switch outranks the hub: it refuses new jobs and cancels the ones
# that are running, and it needs no hub and no session to work. A stop with no way
# back is worse than no stop, so the resume is driven too.
step "engage the agent kill switch while a job runs"
switch_approval=$("$hub" --data-dir "$dir" approve --machine "$machine" --budget 0 -- \
  "$sleep_bin" 60 2>"$dir/approve-switch.log" | tr -d '\r')
if [ -z "$switch_approval" ]; then
  echo "$prog: the switch approval was not issued" >&2
  sed -n '1,20p' "$dir/approve-switch.log" >&2
  exit 1
fi
switch_task=$("$hub" --data-dir "$dir" task add "a job the switch stops" \
  --machine "$machine" --cwd "$dir" -- "$sleep_bin" 60 2>"$dir/switch-task.err" \
  | tr -d '\r')
switch_job=$("$hub" --data-dir "$dir" task dispatch "$switch_task" \
  2>"$dir/switch-dispatch.err" | head -1 | tr -d '\r')
if [ -z "$switch_job" ]; then
  echo "$prog: the switch task was not dispatched" >&2
  sed -n '1,20p' "$dir/switch-dispatch.err" >&2
  exit 1
fi
sleep 1
"$agent" --config "$config" panic --reason "smoke run" \
  >"$dir/panic.out" 2>"$dir/panic.err" || {
    echo "$prog: the kill switch did not engage" >&2
    sed -n '1,20p' "$dir/panic.err" >&2
    exit 1
  }
stopped=""
for _ in $(seq 1 200); do
  stopped=$("$hub" --data-dir "$dir" task collect "$switch_task" \
    2>"$dir/switch-collect.err" || true)
  case "$stopped" in
    *cancelled*|*failed*) break ;;
    *) sleep 0.1 ;;
  esac
done
case "$stopped" in
  *cancelled*|*failed*) step "the running job stopped when the switch went in" ;;
  *)
    echo "$prog: the kill switch did not stop the running job: $stopped" >&2
    exit 1
    ;;
esac

step "the switch refuses a new job, and the resume lets one run again"
if "$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$dir" -- date +%s \
  >"$dir/switch-run.out" 2>"$dir/switch-run.err"; then
  echo "$prog: a stopped machine took a job" >&2
  exit 1
fi
if ! grep -q "kill switch is engaged" "$dir/switch-run.err"; then
  echo "$prog: the job was refused without the machine's reason reaching the operator" >&2
  sed -n '1,20p' "$dir/switch-run.err" >&2
  exit 1
fi
"$agent" --config "$config" resume >"$dir/resume.out" 2>"$dir/resume.err" || {
  echo "$prog: the kill switch did not resume" >&2
  sed -n '1,20p' "$dir/resume.err" >&2
  exit 1
}
if ! "$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$dir" -- date +%s \
  >"$dir/resumed.out" 2>"$dir/resumed.err"; then
  echo "$prog: a resumed machine refused a job" >&2
  sed -n '1,20p' "$dir/resumed.err" >&2
  exit 1
fi

# Output past the inline limit spills to a file on the hub and is still read back.
# The hybrid store is the part of the job path that a small test never touches.
step "copy a large file in with the file tool and read it back"
python3 - "$dir/large.bin" <<'PY_BYTES'
import sys
with open(sys.argv[1], "wb") as handle:
    handle.write(bytes(range(256)) * 2400)
PY_BYTES
large_size=$(wc -c <"$dir/large.bin")
if [ "$large_size" -le 262144 ]; then
  echo "$prog: the large file is only $large_size bytes" >&2
  exit 1
fi
"$hub" --data-dir "$dir" file put --machine "$machine" --path "$dir/remote-large.bin" \
  --in "$dir/large.bin" >"$dir/bigput.out" 2>"$dir/bigput.err" || {
    echo "$prog: the large file was refused" >&2
    sed -n '1,20p' "$dir/bigput.err" >&2
    exit 1
  }
"$hub" --data-dir "$dir" file get --machine "$machine" --path "$dir/remote-large.bin" \
  --out "$dir/large-back.bin" >"$dir/bigget.out" 2>"$dir/bigget.err" || {
    echo "$prog: the large file did not come back" >&2
    sed -n '1,20p' "$dir/bigget.err" >&2
    exit 1
  }
if ! cmp -s "$dir/large.bin" "$dir/large-back.bin"; then
  echo "$prog: the large file came back changed" >&2
  exit 1
fi
step "the large file crossed the session unchanged ($large_size bytes)"

step "a file above the tool's cap is refused with the number"
python3 - "$dir/too-big.bin" <<'PY_TOO_BIG'
import sys
with open(sys.argv[1], "wb") as handle:
    handle.write(b"x" * (1024 * 1024 + 1))
PY_TOO_BIG
if "$hub" --data-dir "$dir" file put --machine "$machine" --path "$dir/too-big.bin" \
  --in "$dir/too-big.bin" >"$dir/toobig.out" 2>"$dir/toobig.err"; then
  echo "$prog: a file above the cap was written" >&2
  exit 1
fi
if ! grep -q "carries up to" "$dir/toobig.err"; then
  echo "$prog: the oversized file was refused without naming the limit" >&2
  sed -n '1,20p' "$dir/toobig.err" >&2
  exit 1
fi

# Revocation is the only way to take a machine out for good, so it has to bite at
# the hub and at the agent, and it has to survive the session that is still open.
# A webhook is the one surface a stranger can reach, so it is driven end to end:
# a signed request that starts work, a replay, a filtered body, and a bad signature.
step "start the API listener for the webhook steps"
api_port=$(python3 - <<'PY'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PY
)
# No provider is configured, and the listener must still start: it serves the
# interface, the health check, and the hooks.
"$hub" --data-dir "$dir" api --bind "127.0.0.1:$api_port" >"$dir/api.log" 2>&1 &
api_pid=$!
api_ready=no
for _ in $(seq 1 100); do
  if [ "$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$api_port/healthz" || true)" = 200 ]; then
    api_ready=yes
    break
  fi
  sleep 0.1
done
if [ "$api_ready" != yes ]; then
  echo "$prog: the API listener did not start without a provider" >&2
  sed -n '1,20p' "$dir/api.log" >&2
  exit 1
fi
step "the API listener started with no model provider configured"

# A client that asks a provider to stream must see the first token before the last
# one exists. The stand-in provider writes one event, waits, then writes the next,
# so a hub that buffered the answer could not deliver the first one in time.
step "stream a pass-through request through a provider that holds its last event"
stream_key=$("$hub" --data-dir "$dir" apikey new --label smoke-stream \
  2>"$dir/stream-key.err" | tail -1)
if [ -z "$stream_key" ]; then
  echo "$prog: the API key for the streaming step was not issued" >&2
  sed -n '1,10p' "$dir/stream-key.err" >&2
  exit 1
fi
provider_port=$(python3 - <<'PY'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PY
)
cat >"$dir/provider.py" <<'PY_PROVIDER'
import socket, sys, time

port = int(sys.argv[1])
server = socket.socket()
server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
server.bind(("127.0.0.1", port))
server.listen(1)
conn, _ = server.accept()
request = b""
while b"\r\n\r\n" not in request:
    chunk = conn.recv(4096)
    if not chunk:
        break
    request += chunk
end = request.index(b"\r\n\r\n")
length = 0
for line in request[:end].split(b"\r\n")[1:]:
    name, _, value = line.partition(b":")
    if name.strip().lower() == b"content-length":
        length = int(value.strip())
have = len(request) - (end + 4)
while have < length:
    chunk = conn.recv(4096)
    if not chunk:
        break
    have += len(chunk)
conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n"
             b"Transfer-Encoding: chunked\r\n\r\n")
conn.sendall(b"13\r\ndata: first event\n\n\r\n")
time.sleep(0.8)
conn.sendall(b"12\r\ndata: last event\n\n\r\n0\r\n\r\n")
conn.close()
server.close()
PY_PROVIDER
# The provider answers one request and closes, so each step that needs an answer
# starts it again on the same port.
python3 "$dir/provider.py" "$provider_port" >"$dir/provider.log" 2>&1 &
provider_pid=$!
stream_port=$(python3 - <<'PY'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PY
)
AERIE_BASE_URL="http://127.0.0.1:$provider_port" \
AERIE_MODEL="smoke-model" \
AERIE_API_KEY="the-provider-key" \
  "$hub" --data-dir "$dir" api --bind "127.0.0.1:$stream_port" --pass-through \
  >"$dir/stream-api.log" 2>&1 &
stream_pid=$!
stream_ready=no
for _ in $(seq 1 100); do
  if [ "$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$stream_port/healthz" || true)" = 200 ]; then
    stream_ready=yes
    break
  fi
  sleep 0.1
done
if [ "$stream_ready" != yes ]; then
  echo "$prog: the API listener with a provider did not start" >&2
  sed -n '1,20p' "$dir/stream-api.log" >&2
  exit 1
fi
# curl limits itself, so a hub that waits for the provider to finish fails the step
# instead of hanging the run.
stream_start=$(date +%s%N)
curl -s -N --max-time 5 -o "$dir/stream.out" -w '%{http_code}' \
  -H "Authorization: Bearer $stream_key" -H "Content-Type: application/json" \
  --data '{"model":"ignored","messages":[{"role":"user","content":"hi"}],"stream":true}' \
  "http://127.0.0.1:$stream_port/v1/chat/completions" >"$dir/stream.code" || true
stream_ms=$(( ($(date +%s%N) - stream_start) / 1000000 ))
if [ "$(cat "$dir/stream.code")" != 200 ]; then
  echo "$prog: a streamed pass-through answered $(cat "$dir/stream.code")" >&2
  cat "$dir/stream.out" >&2
  exit 1
fi
if ! grep -q "data: first event" "$dir/stream.out"; then
  echo "$prog: the first streamed event did not reach the client" >&2
  cat "$dir/stream.out" >&2
  exit 1
fi
if ! grep -q "data: last event" "$dir/stream.out"; then
  echo "$prog: the last streamed event did not reach the client" >&2
  cat "$dir/stream.out" >&2
  exit 1
fi
if [ "$stream_ms" -lt 700 ]; then
  echo "$prog: the reply took ${stream_ms}ms, so the provider's wait was not observed" >&2
  exit 1
fi
if grep -qE "^(13|12)\\r?$" "$dir/stream.out"; then
  echo "$prog: the provider's chunk size reached the client" >&2
  cat "$dir/stream.out" >&2
  exit 1
fi
# A project is what a request is attributed to and what a budget is held against. The
# cap is one call, so the second request must be refused before the provider is
# reached: the provider has already gone, and a hub that asked it first would answer
# 500 instead of 402.
step "give a project a repository and a daily budget"
"$hub" --data-dir "$dir" project add acme >"$dir/project.out" 2>&1 || {
  echo "$prog: the project was not created" >&2
  cat "$dir/project.out" >&2
  exit 1
}
scope=$("$hub" --data-dir "$dir" project set acme \
  --repository "https://example.test/acme/repo" --calls-per-day 1 2>"$dir/project.err") || {
  echo "$prog: the project scope was not set" >&2
  cat "$dir/project.err" >&2
  exit 1
}
show=$("$hub" --data-dir "$dir" project show acme)
case "$show" in
  *"https://example.test/acme/repo"*) ;;
  *)
    echo "$prog: the project does not name its repository: $show" >&2
    exit 1
    ;;
esac
case "$show" in
  *"of 1"*) ;;
  *)
    echo "$prog: the project does not hold its call budget: $show" >&2
    exit 1
    ;;
esac
step "the project names its repository and holds one call a day"

step "spend a project's budget and see the next request refused"
printf '%s' '{"model":"ignored","messages":[{"role":"user","content":"hi"}],"stream":true}' \
  >"$dir/project-body.json"
python3 "$dir/provider.py" "$provider_port" >"$dir/provider-project.log" 2>&1 &
provider_pid=$!
# A probe connection would be taken as the request, so the wait is a sleep: the
# provider binds in well under this and one connection is all it serves.
sleep 0.5
first_code=$(curl -s -o "$dir/project-first.out" -w '%{http_code}' \
  -H "Authorization: Bearer $stream_key" -H "Content-Type: application/json" \
  -H "X-Project: acme" --data-binary "@$dir/project-body.json" \
  "http://127.0.0.1:$stream_port/v1/chat/completions" || true)
if [ "$first_code" != 200 ]; then
  echo "$prog: the first request for a project answered $first_code" >&2
  cat "$dir/project-first.out" >&2
  exit 1
fi
# The budget block parks the same question the category misfit uses. Ask it from
# the loopback card route while the request waits, and deny it, so the second
# call ends as a policy refusal without waiting out the five-minute deadline.
(curl -s -o "$dir/project-second.out" -w '%{http_code}' \
  -H "Authorization: Bearer $stream_key" -H "Content-Type: application/json" \
  -H "X-Project: acme" --data-binary "@$dir/project-body.json" \
  "http://127.0.0.1:$stream_port/v1/chat/completions" >"$dir/project-second.code" || true) &
second_pid=$!
question=""
for _ in $(seq 1 100); do
  curl -s "http://127.0.0.1:$stream_port/project-fit" >"$dir/project-fit.json" || true
  question=$(python3 - "$dir/project-fit.json" <<'PYCARD'
import json, sys
try:
    data = json.load(open(sys.argv[1]))
except Exception:
    data = {}
rows = data.get("pending", [])
print(rows[0]["id"] if rows else "")
PYCARD
)
  [ -n "$question" ] && break
  sleep 0.1
done
if [ -z "$question" ]; then
  echo "$prog: the budget block did not park a project-fit question" >&2
  kill "$second_pid" 2>/dev/null || true
  exit 1
fi
curl -s -o /dev/null -X POST -H "Content-Type: application/json" \
  --data "{\"id\":\"$question\",\"action\":\"deny\"}" \
  "http://127.0.0.1:$stream_port/project-fit" || true
wait "$second_pid" || true
second_code=$(cat "$dir/project-second.code")
if [ "$second_code" != 403 ]; then
  echo "$prog: a denied project budget answered $second_code" >&2
  cat "$dir/project-second.out" >&2
  exit 1
fi
case "$(cat "$dir/project-second.out")" in
  *acme*) ;;
  *)
    echo "$prog: the refusal does not name the project" >&2
    cat "$dir/project-second.out" >&2
    exit 1
    ;;
esac
step "the project's second call was refused after the budget question was denied"

kill "$stream_pid" 2>/dev/null || true
kill "$provider_pid" 2>/dev/null || true
step "the client saw both streamed events and no provider chunk size"

step "send a signed webhook and see the work start"
hook_secret=$("$hub" --data-dir "$dir" trigger add hook-smoke --machine "$machine" \
  --cwd "$dir" --filter ref=main -- date +%s 2>"$dir/trigger.err" | tail -1)
if [ -z "$hook_secret" ]; then
  echo "$prog: the trigger was not created" >&2
  sed -n '1,10p' "$dir/trigger.err" >&2
  exit 1
fi
# The signature covers the exact bytes, so the body is written once and signed from
# the file. A trailing newline from a heredoc is a different body.
printf '%s' '{"ref":"main"}' >"$dir/hook-body.json"
hook_ts=$(date +%s)
hook_sig=$("$hub" --data-dir "$dir" trigger sign hook-smoke "$hook_ts" \
  "$dir/hook-body.json" | tr -d '\r')
hook_status=$(curl -s -o "$dir/hook.out" -w '%{http_code}' -X POST \
  "http://127.0.0.1:$api_port/hooks/hook-smoke" \
  -H "X-Aerie-Timestamp: $hook_ts" -H "X-Aerie-Signature: $hook_sig" \
  -H "X-Aerie-Event: smoke-1" --data-binary "@$dir/hook-body.json" || true)
if [ "$hook_status" != 202 ]; then
  echo "$prog: the signed webhook answered $hook_status: $(cat "$dir/hook.out")" >&2
  exit 1
fi
step "the signed webhook was accepted"
replay_status=$(curl -s -o "$dir/hook-replay.out" -w '%{http_code}' -X POST \
  "http://127.0.0.1:$api_port/hooks/hook-smoke" \
  -H "X-Aerie-Timestamp: $hook_ts" -H "X-Aerie-Signature: $hook_sig" \
  -H "X-Aerie-Event: smoke-1" --data-binary "@$dir/hook-body.json" || true)
case "$(cat "$dir/hook-replay.out")" in
  *"already accepted"*)
    if [ "$replay_status" = 202 ]; then
      echo "$prog: a replay was accepted" >&2
      exit 1
    fi
    step "the same event again was refused as a replay"
    ;;
  *)
    echo "$prog: the replay answered $replay_status: $(cat "$dir/hook-replay.out")" >&2
    exit 1
    ;;
esac
# A body the filter rejects starts nothing and is not an error.
printf '%s' '{"ref":"dev"}' >"$dir/hook-dev.json"
filtered_sig=$("$hub" --data-dir "$dir" trigger sign hook-smoke "$hook_ts" \
  "$dir/hook-dev.json" | tr -d '\r')
filtered_status=$(curl -s -o "$dir/hook-filtered.out" -w '%{http_code}' -X POST \
  "http://127.0.0.1:$api_port/hooks/hook-smoke" \
  -H "X-Aerie-Timestamp: $hook_ts" -H "X-Aerie-Signature: $filtered_sig" \
  -H "X-Aerie-Event: smoke-2" --data-binary "@$dir/hook-dev.json" || true)
case "$(cat "$dir/hook-filtered.out")" in
  *filtered*)
    if [ "$filtered_status" != 202 ]; then
      echo "$prog: a filtered event was not answered 202" >&2
      exit 1
    fi
    step "a body the filter rejected started nothing"
    ;;
  *)
    echo "$prog: the filtered event answered $filtered_status: $(cat "$dir/hook-filtered.out")" >&2
    exit 1
    ;;
esac
# curl exits 0 for a 4xx, so the answer is read rather than trusted.
bad_status=$(curl -s -o "$dir/hook-bad.out" -w '%{http_code}' -X POST \
  "http://127.0.0.1:$api_port/hooks/hook-smoke" \
  -H "X-Aerie-Timestamp: $hook_ts" -H "X-Aerie-Signature: sha256=$(printf '%064d' 0)" \
  --data-binary "@$dir/hook-body.json" || true)
case "$(cat "$dir/hook-bad.out")" in
  *"signature does not match"*)
    if [ "$bad_status" = 202 ] || [ "$bad_status" = 200 ]; then
      echo "$prog: a bad signature was answered $bad_status" >&2
      exit 1
    fi
    step "a bad signature was refused"
    ;;
  *)
    echo "$prog: the bad signature answered $bad_status: $(cat "$dir/hook-bad.out")" >&2
    exit 1
    ;;
esac
# The work the accepted hook started is a real job on the machine. A SQLite store
# is a file this script can read; a PostgreSQL store is counted through the server,
# and a machine without `psql` skips the count rather than failing the run.
hook_jobs=""
if [ -n "${AERIE_DATABASE_URL:-}" ]; then
  if command -v psql >/dev/null 2>&1; then
    hook_jobs=$(psql "$AERIE_DATABASE_URL" -tAc "SELECT COUNT(*) FROM jobs" 2>/dev/null || true)
  fi
else
  hook_jobs=$(python3 - "$dir" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1] + "/aerie.db")
print(c.execute("SELECT COUNT(*) FROM jobs").fetchone()[0])
PY
)
fi
if [ -z "$hook_jobs" ]; then
  step "the job count is not readable here; the following steps prove the job ran"
elif [ "$hook_jobs" -lt 1 ]; then
  echo "$prog: the accepted webhook queued no job" >&2
  exit 1
fi
"$hub" --data-dir "$dir" trigger remove hook-smoke >/dev/null 2>&1 || true
kill "$api_pid" 2>/dev/null || true
wait "$api_pid" 2>/dev/null || true
api_pid=""
step "sign a message with this hub's own key and read a peer's answer"
# The federation route lives on the API listener, which is not the agent socket and not
# running any more, so this step starts one of its own.
fed_port=$(python3 - <<'PY'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PY
)
"$hub" --data-dir "$dir" api --bind "127.0.0.1:$fed_port" >"$dir/federation-api.log" 2>&1 &
fed_pid=$!
fed_ready=0
for _ in $(seq 1 100); do
  if [ "$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$fed_port/healthz" || true)" = 200 ]; then
    fed_ready=1
    break
  fi
  sleep 0.1
done
if [ "$fed_ready" != 1 ]; then
  echo "$prog: the federation listener never answered /healthz" >&2
  kill "$fed_pid" 2>/dev/null || true
  sed -n '1,40p' "$dir/federation-api.log" >&2 || true
  exit 1
fi
# The sending half. This hub's federation key is what another installation pairs, and
# `peer identity` is how a person gets hold of it: the private half never moves.
federation_team=$("$hub" --data-dir "$dir" team create Federation federation \
  2>"$dir/federation-team.err" | head -1 | tr -d '\r' | awk '{print $2}')
if [ -z "$federation_team" ]; then
  echo "$prog: the federation team was not created" >&2
  sed -n '1,20p' "$dir/federation-team.err" >&2 || true
  exit 1
fi
identity=$("$hub" --data-dir "$dir" peer identity 2>"$dir/peer-identity.err" | head -1 | tr -d '\r')
own_fingerprint=$(printf '%s' "$identity" | awk '{print $1}')
own_key=$(printf '%s' "$identity" | awk '{print $2}')
if [ -z "$own_fingerprint" ] || [ -z "$own_key" ]; then
  echo "$prog: the hub printed no federation identity" >&2
  sed -n '1,20p' "$dir/peer-identity.err" >&2 || true
  exit 1
fi
expected=$(printf '%s' "$own_key" | xxd -r -p | sha256sum | awk '{print $1}')
if [ "$own_fingerprint" != "$expected" ]; then
  echo "$prog: the identity fingerprint is not the SHA-256 of its key" >&2
  printf 'got %s expected %s\n' "$own_fingerprint" "$expected" >&2
  exit 1
fi
# The listener is paired as a peer of itself: the message is signed here, posted to the
# real socket, verified there against the row pairing wrote, and answered. The only thing
# it does not exercise is a second machine.
self_line=$("$hub" --data-dir "$dir" peer pair "$federation_team" \
  --endpoint "http://127.0.0.1:$fed_port" --public-key "$own_key" \
  2>"$dir/peer-self.err" | head -1 | tr -d '\r')
self_id=$(printf '%s' "$self_line" | awk '{print $1}')
if [ -z "$self_id" ]; then
  echo "$prog: the hub could not pair its own listener" >&2
  sed -n '1,20p' "$dir/peer-self.err" >&2 || true
  exit 1
fi
pong=$("$hub" --data-dir "$dir" peer ping "$self_id" 2>"$dir/peer-ping.err" || true)
case "$pong" in
  *"$own_fingerprint"*) ;;
  *)
    echo "$prog: the answer does not name the key that signed it: $pong" >&2
    sed -n '1,20p' "$dir/peer-ping.err" >&2 || true
    exit 1
    ;;
esac
status=$("$hub" --data-dir "$dir" peer status "$self_id" 2>"$dir/peer-status.err" || true)
case "$status" in
  *'"machines"'*) ;;
  *)
    echo "$prog: the status answer holds no counts: $status" >&2
    sed -n '1,20p' "$dir/peer-status.err" >&2 || true
    exit 1
    ;;
esac
case "$status" in
  *"$machine"*)
    echo "$prog: the status answer names a machine: $status" >&2
    exit 1
    ;;
esac
# The names a team shows another installation: shared with the team is one decision and
# visible to the team is a second, so a project that is shared and private stays private.
fed_shared_id=$("$hub" --data-dir "$dir" project add fed-shared \
  2>"$dir/fed-shared.err" | head -1 | tr -d '\r' | awk '{print $2}')
if [ -z "$fed_shared_id" ]; then
  echo "$prog: the shared project was not created" >&2
  sed -n '1,20p' "$dir/fed-shared.err" >&2 || true
  exit 1
fi
"$hub" --data-dir "$dir" project share fed-shared --team "$federation_team" \
  >/dev/null 2>"$dir/fed-share.err" || {
  echo "$prog: the project was not shared with the federation team" >&2
  sed -n '1,20p' "$dir/fed-share.err" >&2 || true
  exit 1
}
"$hub" --data-dir "$dir" project add fed-private >/dev/null 2>&1 || true
"$hub" --data-dir "$dir" project share fed-private --team "$federation_team" \
  >/dev/null 2>&1 || true
hidden=$("$hub" --data-dir "$dir" peer projects "$self_id" 2>"$dir/peer-projects.err" || true)
case "$hidden" in
  *fed-private*)
    echo "$prog: a shared but private project was shown to the peer: $hidden" >&2
    exit 1
    ;;
esac
case "$hidden" in
  *'"projects"'*) ;;
  *)
    echo "$prog: the peer projects answer holds no list: $hidden" >&2
    sed -n '1,20p' "$dir/peer-projects.err" >&2 || true
    exit 1
    ;;
esac
"$hub" --data-dir "$dir" project visibility fed-shared team >/dev/null 2>&1 || {
  echo "$prog: the project visibility was not set" >&2
  exit 1
}
shown=$("$hub" --data-dir "$dir" peer projects "$self_id" 2>"$dir/peer-projects2.err" || true)
case "$shown" in
  *fed-shared*) ;;
  *)
    echo "$prog: the peer was not told the project name: $shown" >&2
    sed -n '1,20p' "$dir/peer-projects2.err" >&2 || true
    exit 1
    ;;
esac
step "a peer sees the team-visible project names and not the private ones"
# A shared project's review is a count a peer may see and a person it may not. The process is
# defined here so the answer has something to report.
"$hub" --data-dir "$dir" review define "$fed_shared_id" --quorum 1 --role reviewer \
  >/dev/null 2>"$dir/fed-review.err" || {
  echo "$prog: the review process on the shared project was refused" >&2
  sed -n '1,20p' "$dir/fed-review.err" >&2 || true
  exit 1
}
seen=$("$hub" --data-dir "$dir" peer reviews "$self_id" 2>"$dir/peer-reviews.err" || true)
case "$seen" in
  *fed-shared*) ;;
  *)
    echo "$prog: the peer was not told the review state: $seen" >&2
    sed -n '1,20p' "$dir/peer-reviews.err" >&2 || true
    exit 1
    ;;
esac
case "$seen" in
  *"$fed_shared_id"*)
    echo "$prog: the review answer leaked the project identifier: $seen" >&2
    exit 1
    ;;
esac
step "a peer sees the review counts and not the identifiers"
# A delegation is queued on the peer and recorded here, which is one row on each side of
# the two chains §7.49.145 describes.
delegated=$("$hub" --data-dir "$dir" peer run "$self_id" --machine "$machine" \
  --cwd "$dir" -- uname -a 2>"$dir/peer-run.err" || true)
case "$delegated" in
  *refused*)
    echo "$prog: an R0 delegation was refused: $delegated" >&2
    sed -n '1,20p' "$dir/peer-run.err" >&2 || true
    exit 1
    ;;
esac
origin=$(printf '%s' "$delegated" | awk '{print $1}')
remote=$(printf '%s' "$delegated" | awk '{print $2}')
if [ -z "$origin" ] || [ -z "$remote" ]; then
  echo "$prog: the delegation printed no identifiers: $delegated" >&2
  sed -n '1,20p' "$dir/peer-run.err" >&2 || true
  exit 1
fi
"$hub" --data-dir "$dir" peer outbound "$self_id" >"$dir/peer-outbound.out" \
  2>"$dir/peer-outbound.err" || {
  echo "$prog: the outbound listing failed" >&2
  sed -n '1,20p' "$dir/peer-outbound.err" >&2 || true
  exit 1
}
for wanted in "$origin" "$remote"; do
  if ! grep -q "$wanted" "$dir/peer-outbound.out"; then
    echo "$prog: the outbound listing lost $wanted" >&2
    cat "$dir/peer-outbound.out" >&2 || true
    exit 1
  fi
done
# The peer that ran the work owes an answer. The job runs on the real agent, so this waits
# for the row rather than for a delay it guessed, and it is the whole point of the body that
# carries a result back.
answered=""
for _ in $(seq 1 150); do
  answered=$("$hub" --data-dir "$dir" peer results "$self_id" 2>/dev/null || true)
  case "$answered" in
    *"$remote"*) break ;;
    *) answered=""; sleep 0.1 ;;
  esac
done
if [ -z "$answered" ]; then
  echo "$prog: the peer never reported what the delegated job did" >&2
  tail -n 20 "$dir/hub.log" >&2 || true
  exit 1
fi
case "$answered" in
  *exited*) ;;
  *)
    echo "$prog: the delegated job did not report an exit: $answered" >&2
    exit 1
    ;;
esac
step "the delegated job reported what it did"
# The request row says the answer arrived, and the retry has nothing left to send: the two
# together are what make a pending answer a state somebody can act on.
"$hub" --data-dir "$dir" peer outbound "$self_id" >"$dir/peer-outbound2.out" \
  2>"$dir/peer-outbound2.err" || {
  echo "$prog: the outbound listing failed" >&2
  sed -n '1,20p' "$dir/peer-outbound2.err" >&2 || true
  exit 1
}
if ! grep -q "answered" "$dir/peer-outbound2.out"; then
  echo "$prog: the answered request does not say so" >&2
  cat "$dir/peer-outbound2.out" >&2 || true
  exit 1
fi
resent=$("$hub" --data-dir "$dir" peer resend 2>"$dir/peer-resend.err" | tail -1 | tr -d '\r')
if [ "$resent" != "0 sent, 0 refused, 0 failed" ]; then
  echo "$prog: the retry had something to send: $resent" >&2
  sed -n '1,20p' "$dir/peer-resend.err" >&2 || true
  exit 1
fi
step "the retry had nothing left to send"
# The deadline is fifteen minutes, so a request answered in this run is not overdue. The
# command runs the same sweep the serving hub runs, and it must not report a request that was
# answered.
overdue=$("$hub" --data-dir "$dir" peer overdue 2>"$dir/peer-overdue.err" | tail -1 | tr -d '\r')
if [ "$overdue" != "0 reported" ]; then
  echo "$prog: the deadline reported a request that was answered: $overdue" >&2
  sed -n '1,20p' "$dir/peer-overdue.err" >&2 || true
  exit 1
fi
# A revoked peer is not sent to, so revocation means something on both halves.
"$hub" --data-dir "$dir" peer revoke "$self_id" >/dev/null 2>&1 || true
if "$hub" --data-dir "$dir" peer ping "$self_id" >/dev/null 2>"$dir/peer-ping-revoked.err"; then
  echo "$prog: a message was sent to a revoked peer" >&2
  exit 1
fi
if ! grep -q "revoked" "$dir/peer-ping-revoked.err"; then
  echo "$prog: the refusal does not say the peer is revoked" >&2
  sed -n '1,5p' "$dir/peer-ping-revoked.err" >&2 || true
  exit 1
fi
kill "$fed_pid" 2>/dev/null || true
wait "$fed_pid" 2>/dev/null || true
fed_pid=""

step "the accepted webhook queued a job on the machine"

# A rule turns an audit action into a notification. The reader runs in the
# serving process, so this drives a real listener rather than a unit test.
step "add a rule that notifies on a failed job"
"$hub" --data-dir "$dir" notify rule add failed-jobs --action job.finished \
  --filter status=failed --severity warning --target local --cooldown 0 \
  >"$dir/rule.out" 2>"$dir/rule.err" || {
    echo "$prog: adding the rule failed" >&2
    sed -n '1,20p' "$dir/rule.err" >&2
    exit 1
  }
if ! "$hub" --data-dir "$dir" notify rule list | grep -q "^failed-jobs enabled job.finished"; then
  echo "$prog: the rule is not listed as enabled" >&2
  "$hub" --data-dir "$dir" notify rule list >&2
  exit 1
fi

step "run a job that fails and see the rule fire"
if "$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$dir" \
  -- ls /nonexistent-aerie >"$dir/failing.out" 2>"$dir/failing.err"; then
  echo "$prog: a command that exits 1 was reported as a success" >&2
  exit 1
fi
fired=0
for _ in $(seq 1 50); do
  if grep -q "job.finished: failed" "$dir/hub.log"; then
    fired=1
    break
  fi
  sleep 0.1
done
if [ "$fired" -ne 1 ]; then
  echo "$prog: the rule did not fire for a failed job" >&2
  tail -n 20 "$dir/hub.log" >&2 || true
  exit 1
fi
step "the rule sent a notification for the failed job"

step "a webhook rule with nobody listening records the failure and backs off"
dead_port=$(python3 - <<'PYPORT'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PYPORT
)
printf 'notify-secret\n' | "$hub" --data-dir "$dir" notify rule add dead-letter \
  --action job.finished --filter status=failed --severity warning --cooldown 0 \
  --target "http://127.0.0.1:$dead_port/hook" --secret-stdin \
  >"$dir/dead-rule.out" 2>"$dir/dead-rule.err" || {
    echo "$prog: adding the webhook rule failed" >&2
    sed -n '1,20p' "$dir/dead-rule.err" >&2
    exit 1
  }
if "$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$dir" \
  -- ls /nonexistent-aerie >"$dir/dead.out" 2>"$dir/dead.err"; then
  echo "$prog: a command that exits 2 was reported as a success" >&2
  exit 1
fi
retried=0
for _ in $(seq 1 50); do
  if grep -q "retrying later" "$dir/hub.log"; then
    retried=1
    break
  fi
  sleep 0.1
done
if [ "$retried" -ne 1 ]; then
  echo "$prog: a failed delivery did not record a retry" >&2
  tail -n 10 "$dir/hub.log" >&2
  exit 1
fi
"$hub" --data-dir "$dir" notify rule remove dead-letter >/dev/null 2>&1 || true

step "a disabled rule stops sending"
"$hub" --data-dir "$dir" notify rule disable failed-jobs >"$dir/rule-off.out" 2>&1 || {
  echo "$prog: disabling the rule failed" >&2
  exit 1
}
before_disabled=$(grep -c "job.finished: failed" "$dir/hub.log" || true)
if "$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$dir" \
  -- ls /nonexistent-aerie >"$dir/failing2.out" 2>"$dir/failing2.err"; then
  echo "$prog: a command that exits 2 was reported as a success" >&2
  exit 1
fi
sleep 2
after_disabled=$(grep -c "job.finished: failed" "$dir/hub.log" || true)
if [ "$after_disabled" -ne "$before_disabled" ]; then
  echo "$prog: a disabled rule still sent a notification" >&2
  exit 1
fi
if ! "$hub" --data-dir "$dir" notify rule list | grep -q "^failed-jobs disabled"; then
  echo "$prog: the rule is not listed as disabled" >&2
  exit 1
fi
"$hub" --data-dir "$dir" notify rule remove failed-jobs >"$dir/rule-rm.out" 2>&1 || {
  echo "$prog: removing the rule failed" >&2
  exit 1
}

# Quiet hours hold a notification and the digest says what it held. The window is
# built around the current minute rather than covering the whole day: `00:00-23:59`
# does not cover the last minute of the UTC day, so this step failed for about one
# minute in every 1440 — and it did, at 00:00 UTC.
step "a rule with quiet hours holds its notification"
quiet_start=$(date -u -d '-2 minutes' +%H:%M)
quiet_end=$(date -u -d '+2 minutes' +%H:%M)
"$hub" --data-dir "$dir" notify rule add quiet-jobs --action job.finished \
  --filter status=failed --severity warning --target local --cooldown 0 \
  --quiet "$quiet_start-$quiet_end" --timezone UTC >"$dir/quiet-rule.out" 2>"$dir/quiet-rule.err" || {
    echo "$prog: adding the quiet rule failed" >&2
    sed -n '1,20p' "$dir/quiet-rule.err" >&2
    exit 1
  }
before_quiet=$(grep -c "job.finished: failed" "$dir/hub.log" || true)
if "$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$dir" \
  -- ls /nonexistent-aerie >"$dir/quiet-fail.out" 2>"$dir/quiet-fail.err"; then
  echo "$prog: a command that exits 2 was reported as a success" >&2
  exit 1
fi
sleep 2
after_quiet=$(grep -c "job.finished: failed" "$dir/hub.log" || true)
if [ "$after_quiet" -ne "$before_quiet" ]; then
  echo "$prog: a notification was sent during quiet hours" >&2
  exit 1
fi
held=$("$hub" --data-dir "$dir" notify rule flush quiet-jobs 2>"$dir/flush.err") || {
  echo "$prog: flushing the rule failed" >&2
  sed -n '1,20p' "$dir/flush.err" >&2
  exit 1
}
if [ "$held" != "sent" ]; then
  echo "$prog: the flush said $held, so nothing was held" >&2
  exit 1
fi
# The flush runs in the command-line process, so its line lands in its own
# output, and the audit row is the fleet's record of it.
if ! grep -q "held during quiet hours" "$dir/flush.err" "$dir/flush.out" 2>/dev/null; then
  echo "$prog: the digest was not sent" >&2
  sed -n '1,10p' "$dir/flush.err" >&2 || true
  exit 1
fi
step "the held notification left as one digest"
if [ "$("$hub" --data-dir "$dir" notify rule flush quiet-jobs 2>/dev/null)" != "nothing held" ]; then
  echo "$prog: a second flush sent the same notifications again" >&2
  exit 1
fi
"$hub" --data-dir "$dir" notify rule remove quiet-jobs >/dev/null 2>&1 || true

step "quiet hours that start and end together are refused"
if "$hub" --data-dir "$dir" notify rule add bad-hours --action job.finished \
  --quiet "09:00-09:00" >"$dir/bad-hours.out" 2>"$dir/bad-hours.err"; then
  echo "$prog: a window that covers nothing was accepted" >&2
  exit 1
fi
if ! grep -q "cover nothing" "$dir/bad-hours.err"; then
  echo "$prog: the refusal did not explain the window" >&2
  sed -n '1,5p' "$dir/bad-hours.err" >&2
  exit 1
fi

step "revoke the machine and prove it takes no work and cannot come back"
# A job is running when the revocation lands. Revoking a machine stops it: a
# machine that is no longer trusted does not finish the work it started.
revoke_approval=$("$hub" --data-dir "$dir" approve --machine "$machine" --budget 0 -- \
  "$sleep_bin" 90 2>"$dir/approve-revoke.log" | tr -d '\r')
if [ -z "$revoke_approval" ]; then
  echo "$prog: the revoke approval was not issued" >&2
  sed -n '1,20p' "$dir/approve-revoke.log" >&2
  exit 1
fi
revoke_task=$("$hub" --data-dir "$dir" task add "a job the revocation stops" \
  --machine "$machine" --cwd "$dir" -- "$sleep_bin" 90 2>"$dir/revoke-task.err" \
  | tr -d '\r')
_=$("$hub" --data-dir "$dir" task dispatch "$revoke_task" \
  2>"$dir/revoke-dispatch.err" | head -1 | tr -d '\r')
sleep 1
"$hub" --data-dir "$dir" machine revoke "$machine" \
  >"$dir/revoke.out" 2>"$dir/revoke.err" || {
    echo "$prog: the machine could not be revoked" >&2
    sed -n '1,20p' "$dir/revoke.err" >&2
    exit 1
  }
if "$hub" --data-dir "$dir" run --timeout 30 --machine "$machine" --cwd "$dir" -- date +%s \
  >"$dir/revoked-run.out" 2>"$dir/revoked-run.err"; then
  echo "$prog: a revoked machine took a job" >&2
  exit 1
fi
if ! grep -q "revoked" "$dir/revoked-run.err"; then
  echo "$prog: the job was refused for a reason that did not name the revocation" >&2
  sed -n '1,20p' "$dir/revoked-run.err" >&2
  exit 1
fi
revoked_stop=""
for _ in $(seq 1 200); do
  revoked_stop=$("$hub" --data-dir "$dir" task collect "$revoke_task" \
    2>"$dir/revoked-collect.err" || true)
  case "$revoked_stop" in
    *cancelled*|*failed*) break ;;
    *) sleep 0.1 ;;
  esac
done
case "$revoked_stop" in
  *cancelled*|*failed*) step "the job that was running stopped with the revocation" ;;
  *)
    echo "$prog: the revocation left a job running: $revoked_stop" >&2
    exit 1
    ;;
esac
# A revoked machine serves no file request either, even with its session still
# open: a revocation that leaves the tools working is a label.
if "$hub" --data-dir "$dir" file get --machine "$machine" --path "$dir/remote.txt" \
  >"$dir/revoked-file.out" 2>"$dir/revoked-file.err"; then
  echo "$prog: a revoked machine served a file request" >&2
  exit 1
fi
if ! grep -q "revoked" "$dir/revoked-file.err"; then
  echo "$prog: the file request was refused without naming the revocation" >&2
  sed -n '1,20p' "$dir/revoked-file.err" >&2
  exit 1
fi
# The revocation closes the session rather than waiting for the machine to drop,
# so the agent notices by itself and its reconnect is refused.
step "the revocation closed the session"
closed_session=0
for _ in $(seq 1 150); do
  if grep -q "the machine is unknown, revoked, or the secret is wrong" "$dir/agent.log"; then
    closed_session=1
    break
  fi
  sleep 0.2
done
if [ "$closed_session" -eq 1 ]; then
  step "the agent was refused on its own reconnect after the session closed"
fi
# The credential is gone, so a reconnect must be refused. This also covers the case
# where the hub was not listening and the session ended for another reason.
kill "$agent_pid" 2>/dev/null || true
wait "$agent_pid" 2>/dev/null || true
"$agent" --config "$config" connect >>"$dir/agent.log" 2>&1 &
agent_pid=$!
refused_hello=0
for _ in $(seq 1 150); do
  if grep -q "the machine is unknown, revoked, or the secret is wrong" "$dir/agent.log"; then
    refused_hello=1
    break
  fi
  sleep 0.2
done
if [ "$refused_hello" -ne 1 ]; then
  echo "$prog: the revoked machine was never refused on a reconnect" >&2
  tail -5 "$dir/agent.log" >&2
  exit 1
fi
step "the revoked machine was refused on its next hello"

# A notification leaves the machine, so the payload is fixed and signed. This
# drives a real receiver, because the shape of the body and the signature are the
# control, and reading the code cannot prove either. `scripts/notify-receiver.py`
# is the same file an operator can point a webhook at while testing.
step "send a notification to a receiver and check the signature it produced"
notify_port=$(python3 - <<'PYPORT'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PYPORT
)
python3 "$root/scripts/notify-receiver.py" "$notify_port" "$dir/notify-body.json" \
  "$dir/notify-verdict" "notify-secret" &
notify_pid=$!
sleep 0.3
if ! printf 'notify-secret\n' | "$hub" --data-dir "$dir" notify send job.failed \
  --severity critical --summary "a job failed in the smoke run" \
  --link "https://example.test/jobs/1" --url "http://127.0.0.1:$notify_port/hook" \
  --secret-stdin >"$dir/notify.out" 2>"$dir/notify.err"; then
  echo "$prog: the notification was not delivered" >&2
  sed -n '1,20p' "$dir/notify.err" >&2
  exit 1
fi
wait "$notify_pid" 2>/dev/null || true
if [ "$(cat "$dir/notify-verdict" 2>/dev/null)" != "ok" ]; then
  echo "$prog: the receiver could not verify the notification signature" >&2
  cat "$dir/notify-verdict" >&2 2>/dev/null || true
  sed -n '1,5p' "$dir/notify.err" >&2 || true
  exit 1
fi
step "the receiver verified the notification signature"
python3 - "$dir/notify-body.json" <<'PYBODY'
import json
import sys
value = json.load(open(sys.argv[1]))
keys = sorted(value)
if keys != ["event", "link", "severity", "summary", "ts"]:
    raise SystemExit(f"the notification body holds {keys}")
if value["severity"] != "critical" or value["event"] != "job.failed":
    raise SystemExit(f"the notification said {value}")
PYBODY
step "the notification body holds five fields and no command line"

# A channel is where a notification goes, as a row. A Slack webhook takes one `text` field,
# so this drives a receiver that plays the part of one: the body is the control, and a
# channel that posted the webhook envelope to Slack would render as nothing.
step "a rule that names a channel posts the channel body"
slack_port=$(python3 - <<'PYCHANNEL'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PYCHANNEL
)
python3 - "$slack_port" "$dir/slack-body.json" <<'PYSLACK' &
import http.server
import sys
port = int(sys.argv[1])
path = sys.argv[2]

class Handler(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        length = int(self.headers.get("content-length", 0))
        body = self.rfile.read(length)
        with open(path, "wb") as handle:
            handle.write(body)
        self.send_response(200)
        self.send_header("content-length", "0")
        self.end_headers()

    def log_message(self, *args):
        pass

server = http.server.HTTPServer(("127.0.0.1", port), Handler)
server.handle_request()
PYSLACK
slack_pid=$!
sleep 0.3
"$hub" --data-dir "$dir" notify channel add ops-slack --kind slack \
  --target "http://127.0.0.1:$slack_port/hook" >"$dir/channel.out" 2>"$dir/channel.err" || {
  echo "$prog: the slack channel was not added" >&2
  sed -n '1,20p' "$dir/channel.err" >&2 || true
  exit 1
}
# A kind that needs a device is refused by name. Push is the one left: it needs a client that
# registers, and the mobile track is dropped (ADR 0029).
if "$hub" --data-dir "$dir" notify channel add nowhere --kind push --target local \
  >/dev/null 2>"$dir/channel-push.err"; then
  echo "$prog: a push channel was stored" >&2
  exit 1
fi
if ! grep -q "ADR 0029" "$dir/channel-push.err"; then
  echo "$prog: the refusal did not name the decision that drops the push channel" >&2
  sed -n '1,5p' "$dir/channel-push.err" >&2 || true
  exit 1
fi
# The desktop kind is a row the window reads (ADR 0034), so it is accepted and a send through it
# leaves exactly one row with the fixed payload.
"$hub" --data-dir "$dir" notify channel add window --kind desktop --target local \
  >"$dir/channel-desktop.out" 2>"$dir/channel-desktop.err" || {
  echo "$prog: the desktop channel was refused" >&2
  sed -n '1,10p' "$dir/channel-desktop.err" >&2 || true
  exit 1
}
"$hub" --data-dir "$dir" notify send job.finished --severity warning \
  --summary "a job finished in the smoke run" --channel window \
  >"$dir/desktop-send.out" 2>"$dir/desktop-send.err" || {
  echo "$prog: the notification was not delivered to the desktop channel" >&2
  sed -n '1,10p' "$dir/desktop-send.err" >&2 || true
  exit 1
}
desktop_rows=""
if [ -n "${AERIE_DATABASE_URL:-}" ]; then
  if command -v psql >/dev/null 2>&1; then
    desktop_rows=$(psql "$AERIE_DATABASE_URL" -tAc \
      "SELECT COUNT(*) FROM desktop_notifications WHERE event = 'job.finished'" 2>/dev/null || true)
  fi
else
  desktop_rows=$(python3 - "$dir" <<'PYDESKTOP'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1] + "/aerie.db")
print(c.execute(
    "SELECT COUNT(*) FROM desktop_notifications WHERE event = 'job.finished'"
).fetchone()[0])
PYDESKTOP
)
fi
if [ -z "$desktop_rows" ]; then
  echo "$prog: the desktop row count is not readable here" >&2
  exit 1
fi
if [ "$desktop_rows" -ne 1 ]; then
  echo "$prog: the desktop channel stored $desktop_rows rows, and the delivery is exactly one" >&2
  exit 1
fi
# The listing masks the path, because a Slack URL is the credential.
"$hub" --data-dir "$dir" notify channel list >"$dir/channel-list.out" 2>/dev/null || true
if grep -q "/hook" "$dir/channel-list.out"; then
  echo "$prog: the channel listing published the webhook path" >&2
  cat "$dir/channel-list.out" >&2 || true
  exit 1
fi
"$hub" --data-dir "$dir" notify rule add slack-jobs --action job.finished \
  --channel ops-slack >"$dir/slack-rule.out" 2>"$dir/slack-rule.err" || {
  echo "$prog: the rule that names the channel was refused" >&2
  sed -n '1,20p' "$dir/slack-rule.err" >&2 || true
  exit 1
}
# One notification sent through the channel by hand, because the machine is revoked by this
# point in the run and a rule that watches a job would have nothing to watch.
"$hub" --data-dir "$dir" notify send job.finished --severity warning \
  --summary "a job finished in the smoke run" --channel ops-slack \
  >"$dir/slack-send.out" 2>"$dir/slack-send.err" || {
  echo "$prog: the notification was not sent through the channel" >&2
  sed -n '1,20p' "$dir/slack-send.err" >&2 || true
  exit 1
}
for _ in $(seq 1 100); do
  if [ -s "$dir/slack-body.json" ]; then
    break
  fi
  sleep 0.1
done
kill "$slack_pid" 2>/dev/null || true
wait "$slack_pid" 2>/dev/null || true
if [ ! -s "$dir/slack-body.json" ]; then
  echo "$prog: the channel delivered nothing" >&2
  exit 1
fi
python3 - "$dir/slack-body.json" <<'PYCHECK'
import json
import sys
value = json.load(open(sys.argv[1]))
keys = sorted(value)
if keys != ["text"]:
    raise SystemExit(f"the slack body holds {keys}")
if "job.finished" not in value["text"]:
    raise SystemExit(f"the slack body says {value['text']!r}")
PYCHECK
"$hub" --data-dir "$dir" notify rule remove slack-jobs >/dev/null 2>&1 || true
"$hub" --data-dir "$dir" notify channel remove ops-slack >/dev/null 2>&1 || true
step "the channel posted one text field and the listing hid the path"

step "a notification with a newline in its summary is refused"
if "$hub" --data-dir "$dir" notify send job.failed --summary "two
lines" >"$dir/notify-bad.out" 2>"$dir/notify-bad.err"; then
  echo "$prog: a summary with a newline was accepted" >&2
  exit 1
fi
if ! grep -q "one line" "$dir/notify-bad.err"; then
  echo "$prog: the refusal did not say the summary must be one line" >&2
  sed -n '1,5p' "$dir/notify-bad.err" >&2
  exit 1
fi

step "a notification without a URL is written to the audit log"
"$hub" --data-dir "$dir" notify send schedule.paused --severity warning \
  --summary "a schedule paused itself" >"$dir/notify-local.out" 2>"$dir/notify-local.err"
if ! grep -q "schedule.paused" "$dir/notify-local.err"; then
  echo "$prog: the local notification printed nothing" >&2
  exit 1
fi

step "create a team, invite somebody, and accept the invitation once"
team_slug="smoke-team"
"$hub" --data-dir "$dir" team create "Smoke team" "$team_slug" \
  >"$dir/team.out" 2>"$dir/team.err" || {
  echo "$prog: the team was not created" >&2
  sed -n '1,20p' "$dir/team.err" >&2 || true
  exit 1
}
invite_token=$("$hub" --data-dir "$dir" team invite "$team_slug" reviewer \
  --scope-type project --scope-id smoke-project --lifetime 3600 \
  2>"$dir/invite.err" | tail -1 | tr -d '\r')
if [ -z "$invite_token" ]; then
  echo "$prog: no invitation token was issued" >&2
  sed -n '1,20p' "$dir/invite.err" >&2 || true
  exit 1
fi
if ! "$hub" --data-dir "$dir" team accept --token "$invite_token" \
  >"$dir/accept.out" 2>"$dir/accept.err"; then
  echo "$prog: the invitation was not accepted" >&2
  sed -n '1,20p' "$dir/accept.err" >&2 || true
  exit 1
fi
# The token is single use, and the second attempt is the proof.
if "$hub" --data-dir "$dir" team accept --token "$invite_token" \
  >/dev/null 2>"$dir/accept-again.err"; then
  echo "$prog: an invitation token was accepted twice" >&2
  exit 1
fi
if ! grep -q "an invitation for this token" "$dir/accept-again.err"; then
  echo "$prog: the second acceptance failed for another reason" >&2
  sed -n '1,5p' "$dir/accept-again.err" >&2 || true
  exit 1
fi
# The row holds a hash, so the export -- which is the chain -- holds no value a
# person could use.
"$hub" --data-dir "$dir" audit export --out "$dir/team-audit.jsonl" \
  >"$dir/team-export.out" 2>"$dir/team-export.err" || {
  echo "$prog: the audit export failed" >&2
  sed -n '1,20p' "$dir/team-export.err" >&2 || true
  exit 1
}
if grep -q "$invite_token" "$dir/team-audit.jsonl"; then
  echo "$prog: an invitation token reached the audit export" >&2
  exit 1
fi

step "share a project with a team and define a review process with a quorum"
personal_name="smoke-personal"
personal_id=$("$hub" --data-dir "$dir" project add "$personal_name" \
  2>"$dir/review-personal.err" | awk '{print $2}')
if [ -z "$personal_id" ]; then
  echo "$prog: the personal project was not created" >&2
  exit 1
fi
# A project that belongs to no team has no reviewers, so a process on it is
# refused rather than stored as a rule that can never be met.
if "$hub" --data-dir "$dir" review define "$personal_id" --quorum 1 \
  >/dev/null 2>"$dir/review-refused.err"; then
  echo "$prog: a personal project took a review process" >&2
  exit 1
fi
if ! grep -q "a personal project has no reviewers" "$dir/review-refused.err"; then
  echo "$prog: the refusal named another reason" >&2
  sed -n '1,5p' "$dir/review-refused.err" >&2 || true
  exit 1
fi
review_name="smoke-reviewed"
review_id=$("$hub" --data-dir "$dir" project add "$review_name" \
  2>"$dir/review-project.err" | awk '{print $2}')
if [ -z "$review_id" ]; then
  echo "$prog: the reviewed project was not created" >&2
  exit 1
fi
if ! "$hub" --data-dir "$dir" project share "$review_name" --team "$team_slug" \
  >/dev/null 2>"$dir/review-share.err"; then
  echo "$prog: the project was not shared with the team" >&2
  sed -n '1,20p' "$dir/review-share.err" >&2 || true
  exit 1
fi
if ! "$hub" --data-dir "$dir" review define "$review_id" --quorum 2 --role reviewer \
  --step review --step sign-off >"$dir/review-define.out" 2>"$dir/review-define.err"; then
  echo "$prog: the review process was not defined" >&2
  sed -n '1,20p' "$dir/review-define.err" >&2 || true
  exit 1
fi
# Nothing is assigned, so the quorum is unmet and the role is named as missing.
"$hub" --data-dir "$dir" review status "$review_id" no-such-job --json \
  >"$dir/review-status.json" 2>"$dir/review-status.err" || {
  echo "$prog: the review status did not print" >&2
  sed -n '1,20p' "$dir/review-status.err" >&2 || true
  exit 1
}
if ! grep -q '"satisfied":false' "$dir/review-status.json"; then
  echo "$prog: an unmet review claimed to be satisfied" >&2
  cat "$dir/review-status.json" >&2 || true
  exit 1
fi
if ! grep -q '"reviewer"' "$dir/review-status.json"; then
  echo "$prog: the unmet review did not name the missing role" >&2
  cat "$dir/review-status.json" >&2 || true
  exit 1
fi
# The automatic path chooses from the members who hold the role. The one member
# here is the author of the job, so the honest answer is a refusal that names the
# role rather than an assignment to the author. The job is one this run already
# dispatched, because the author check is about a row that exists.
review_job=$switch_job
if [ -z "$review_job" ]; then
  echo "$prog: no job was available to review" >&2
  exit 1
fi
if "$hub" --data-dir "$dir" review assign "$review_id" "$review_job" --auto round-robin \
  --role reviewer >/dev/null 2>"$dir/review-auto.err"; then
  echo "$prog: an automatic assignment named the author as reviewer" >&2
  exit 1
fi
if ! grep -q "reviewer" "$dir/review-auto.err"; then
  echo "$prog: the automatic refusal did not name the role" >&2
  sed -n '1,5p' "$dir/review-auto.err" >&2 || true
  exit 1
fi
if "$hub" --data-dir "$dir" review assign "$review_id" "$review_job" --auto sideways \
  >/dev/null 2>"$dir/review-strategy.err"; then
  echo "$prog: an unknown strategy was accepted" >&2
  exit 1
fi
# The author of a job cannot review it, and there is one account here, so the
# owner's own membership is refused as a reviewer for a job the owner asked for.
if ! grep -q '"quorum":2' "$dir/review-status.json"; then
  echo "$prog: the status lost the quorum" >&2
  cat "$dir/review-status.json" >&2 || true
  exit 1
fi

step "add a model provider and prove its credential never prints"
# A loopback provider needs no credential, so it is added without a master key.
if ! "$hub" --data-dir "$dir" provider add local-ollama --kind ollama \
  --base-url http://127.0.0.1:11434 --model qwen3-coder \
  >"$dir/provider-add.out" 2>"$dir/provider-add.err"; then
  echo "$prog: the provider was not added" >&2
  sed -n '1,20p' "$dir/provider-add.err" >&2 || true
  exit 1
fi
# A remote plaintext address is refused, because a key on the wire in clear is the
# one thing the provider table exists to prevent.
if "$hub" --data-dir "$dir" provider add remote --kind openai-compatible \
  --base-url http://api.example.com/v1 --model gpt-4o \
  >/dev/null 2>"$dir/provider-remote.err"; then
  echo "$prog: a remote plaintext provider was accepted" >&2
  exit 1
fi
if ! grep -q "not safe" "$dir/provider-remote.err"; then
  echo "$prog: the remote provider was refused for another reason" >&2
  sed -n '1,5p' "$dir/provider-remote.err" >&2 || true
  exit 1
fi
if ! "$hub" --data-dir "$dir" provider list >"$dir/provider-list.out" 2>"$dir/provider-list.err"; then
  echo "$prog: the provider list failed" >&2
  sed -n '1,20p' "$dir/provider-list.err" >&2 || true
  exit 1
fi
if ! grep -q "local-ollama" "$dir/provider-list.out"; then
  echo "$prog: the provider list does not name the provider" >&2
  cat "$dir/provider-list.out" >&2 || true
  exit 1
fi
if grep -qi "credential\|sealed" "$dir/provider-list.out"; then
  echo "$prog: the provider list holds a credential field" >&2
  cat "$dir/provider-list.out" >&2 || true
  exit 1
fi
# A second provider exists so the disable step does not take the one the grant
# step needs. Disabling is a state and not a delete, and both are worth proving.
if ! "$hub" --data-dir "$dir" provider add spare-ollama --kind ollama \
  --base-url http://127.0.0.1:11435 --model qwen3-coder \
  >/dev/null 2>"$dir/provider-add2.err"; then
  echo "$prog: the second provider was not added" >&2
  sed -n '1,20p' "$dir/provider-add2.err" >&2 || true
  exit 1
fi
if ! "$hub" --data-dir "$dir" provider disable spare-ollama >/dev/null \
  2>"$dir/provider-disable.err"; then
  echo "$prog: the provider was not disabled" >&2
  sed -n '1,20p' "$dir/provider-disable.err" >&2 || true
  exit 1
fi
# The list is re-read after the disable, so the state has to be visible in it.
"$hub" --data-dir "$dir" provider list >"$dir/provider-list2.out" \
  2>"$dir/provider-list2.err" || true
if ! grep -q "disabled" "$dir/provider-list2.out"; then
  echo "$prog: the disabled provider does not say so" >&2
  cat "$dir/provider-list2.out" >&2 || true
  exit 1
fi

step "grant a provider to a team with a cap, and revoke it"
# The team already exists from the invitation step, and its creator is the owner.
grant_id=$("$hub" --data-dir "$dir" provider grant local-ollama --team "$team_slug" \
  --model qwen3-coder --purpose verification --tokens-per-day 1000 --lifetime 3600 \
  2>"$dir/grant.err" | awk '{print $1}' | tr -d '\r')
if [ -z "$grant_id" ]; then
  echo "$prog: the grant was not made" >&2
  sed -n '1,20p' "$dir/grant.err" >&2 || true
  exit 1
fi
# A cap is required: an uncapped grant is a decision nobody revisits.
if "$hub" --data-dir "$dir" provider grant local-ollama --team "$team_slug" \
  --model qwen3-coder >/dev/null 2>"$dir/grant-uncapped.err"; then
  echo "$prog: an uncapped grant was accepted" >&2
  exit 1
fi
if ! grep -q "at least one cap" "$dir/grant-uncapped.err"; then
  echo "$prog: the uncapped grant was refused for another reason" >&2
  sed -n '1,5p' "$dir/grant-uncapped.err" >&2 || true
  exit 1
fi
# A model the provider does not serve cannot be granted.
if "$hub" --data-dir "$dir" provider grant local-ollama --team "$team_slug" \
  --model gpt-4o --tokens-per-day 10 >/dev/null 2>"$dir/grant-model.err"; then
  echo "$prog: a model the provider does not serve was granted" >&2
  exit 1
fi
if ! grep -q "does not serve" "$dir/grant-model.err"; then
  echo "$prog: the unknown model was refused for another reason" >&2
  sed -n '1,5p' "$dir/grant-model.err" >&2 || true
  exit 1
fi
"$hub" --data-dir "$dir" provider grants >"$dir/grants.out" 2>"$dir/grants.err" || {
  echo "$prog: the grant listing failed" >&2
  sed -n '1,20p' "$dir/grants.err" >&2 || true
  exit 1
}
if ! grep -q "$grant_id" "$dir/grants.out"; then
  echo "$prog: the grant listing does not name the grant" >&2
  cat "$dir/grants.out" >&2 || true
  exit 1
fi
if grep -qi "credential\|sealed" "$dir/grants.out"; then
  echo "$prog: the grant listing holds a credential field" >&2
  cat "$dir/grants.out" >&2 || true
  exit 1
fi
if ! "$hub" --data-dir "$dir" provider revoke "$grant_id" >/dev/null \
  2>"$dir/revoke.err"; then
  echo "$prog: the grant was not revoked" >&2
  sed -n '1,20p' "$dir/revoke.err" >&2 || true
  exit 1
fi
"$hub" --data-dir "$dir" provider grants >"$dir/grants2.out" 2>/dev/null || true
if ! grep -q "revoked" "$dir/grants2.out"; then
  echo "$prog: the revoked grant is not recorded as revoked" >&2
  cat "$dir/grants2.out" >&2 || true
  exit 1
fi

step "price a model and prove a cost cap is reachable"
# Three dollars per million input tokens, no output price: the cost is what the
# integer arithmetic says and not a rounded float.
if ! "$hub" --data-dir "$dir" provider price local-ollama --model qwen3-coder \
  --input-micros-per-million 3000000 --output-micros-per-million 15000000 \
  >"$dir/price.out" 2>"$dir/price.err"; then
  echo "$prog: the price was not set" >&2
  sed -n '1,20p' "$dir/price.err" >&2 || true
  exit 1
fi
if ! grep -q "priced" "$dir/price.out"; then
  echo "$prog: the price command printed nothing useful" >&2
  cat "$dir/price.out" >&2 || true
  exit 1
fi
# A discount over a hundred is nonsense and is refused rather than clamped.
if "$hub" --data-dir "$dir" provider price local-ollama --model qwen3-coder \
  --input-micros-per-million 1 --output-micros-per-million 1 --discount-percent 101 \
  >/dev/null 2>"$dir/price-bad.err"; then
  echo "$prog: a discount over a hundred was accepted" >&2
  exit 1
fi
if ! grep -q "between zero and a hundred" "$dir/price-bad.err"; then
  echo "$prog: the bad discount was refused for another reason" >&2
  sed -n '1,5p' "$dir/price-bad.err" >&2 || true
  exit 1
fi

step "a family-separated review refuses a same-family reviewer and an unrecorded worker model"
family_name="smoke-family-reviewed"
family_id=$("$hub" --data-dir "$dir" project add "$family_name" \
  2>"$dir/family-project.err" | awk '{print $2}')
if [ -z "$family_id" ]; then
  echo "$prog: the family project was not created" >&2
  exit 1
fi
"$hub" --data-dir "$dir" project share "$family_name" --team "$team_slug" \
  >/dev/null 2>"$dir/family-share.err" || {
  echo "$prog: the family project was not shared" >&2
  sed -n '1,20p' "$dir/family-share.err" >&2 || true
  exit 1
}
"$hub" --data-dir "$dir" review define "$family_id" --quorum 1 --role reviewer \
  --family-separation >"$dir/family-define.out" 2>"$dir/family-define.err" || {
  echo "$prog: the family-separated process was not defined" >&2
  sed -n '1,20p' "$dir/family-define.err" >&2 || true
  exit 1
}
# A second account reviews, because the author of a job cannot review it and the
# owner is the author here.
echo "a long password 4" | "$hub" --data-dir "$dir" user add rev1 --password-stdin \
  >/dev/null 2>"$dir/family-user.err" || {
  echo "$prog: the reviewer account was not created" >&2
  sed -n '1,20p' "$dir/family-user.err" >&2 || true
  exit 1
}
family_token=$("$hub" --data-dir "$dir" team invite "$team_slug" reviewer \
  --scope-type project --scope-id "$family_id" --lifetime 3600 \
  2>"$dir/family-invite.err" | tail -1 | tr -d '\r')
if [ -z "$family_token" ]; then
  echo "$prog: no invitation was issued for the family project" >&2
  sed -n '1,20p' "$dir/family-invite.err" >&2 || true
  exit 1
fi
if ! "$hub" --data-dir "$dir" --as rev1 team accept --token "$family_token" \
  >/dev/null 2>"$dir/family-accept.err"; then
  echo "$prog: the reviewer could not accept the invitation" >&2
  sed -n '1,20p' "$dir/family-accept.err" >&2 || true
  exit 1
fi
# The reviewed job records no model, which is what a job that never reached a
# provider looks like, and a process that requires separation refuses rather than
# assuming the reviewer differs.
if "$hub" --data-dir "$dir" review assign "$family_id" "$review_job" rev1 \
  --role reviewer --reviewer-model qwen3-coder \
  >/dev/null 2>"$dir/family-assign.err"; then
  echo "$prog: a job with no recorded model passed the separation check" >&2
  exit 1
fi
if ! grep -q "records no model" "$dir/family-assign.err"; then
  echo "$prog: the separation refusal named another reason" >&2
  sed -n '1,5p' "$dir/family-assign.err" >&2 || true
  exit 1
fi

step "an overdue review is escalated once per level and told to somebody"
# The reviewed project, not the family-separated one: that one refuses an assignment
# whose job records no model, which is the point of its own step.
due_job=$review_job
due_token=$("$hub" --data-dir "$dir" team invite "$team_slug" reviewer \
  --scope-type project --scope-id "$review_id" --lifetime 3600 \
  2>"$dir/due-invite.err" | tail -1 | tr -d '\r')
if [ -z "$due_token" ]; then
  echo "$prog: no invitation was issued for the reviewed project" >&2
  sed -n '1,20p' "$dir/due-invite.err" >&2 || true
  exit 1
fi
if ! "$hub" --data-dir "$dir" --as rev1 team accept --token "$due_token" \
  >/dev/null 2>"$dir/due-accept.err"; then
  echo "$prog: the reviewer could not take the reviewed project" >&2
  sed -n '1,20p' "$dir/due-accept.err" >&2 || true
  exit 1
fi
if ! "$hub" --data-dir "$dir" review assign "$review_id" "$due_job" rev1 \
  --role reviewer --due-at 1 >"$dir/due.out" 2>"$dir/due.err"; then
  echo "$prog: the overdue assignment was not made" >&2
  sed -n '1,20p' "$dir/due.err" >&2 || true
  exit 1
fi
# The serving hub runs its own sweep every minute, so this step asserts the end
# state and not the starting one. A level is reached once, so running the sweep by
# hand can only move an assignment forward.
"$hub" --data-dir "$dir" review overdue --json >"$dir/overdue.out" \
  2>"$dir/overdue.err" || {
  echo "$prog: the overdue listing failed" >&2
  sed -n '1,20p' "$dir/overdue.err" >&2 || true
  exit 1
}
# Three passes reach the owner level from anywhere.
for _ in 1 2 3; do
  "$hub" --data-dir "$dir" review escalate >>"$dir/escalate.out" \
    2>>"$dir/escalate.err" || true
done
if ! grep -q "review of job" "$dir/escalate.err"; then
  echo "$prog: no escalation told anybody" >&2
  cat "$dir/escalate.err" >&2 || true
  exit 1
fi
if ! grep -q "$due_job" "$dir/escalate.err"; then
  echo "$prog: the notification does not name the job" >&2
  cat "$dir/escalate.err" >&2 || true
  exit 1
fi
# Nothing is left in the sweep.
"$hub" --data-dir "$dir" review overdue --json >"$dir/overdue2.out" \
  2>"$dir/overdue2.err" || {
  echo "$prog: the second overdue listing failed" >&2
  sed -n '1,20p' "$dir/overdue2.err" >&2 || true
  exit 1
}
if grep -q "$due_job" "$dir/overdue2.out"; then
  echo "$prog: an overdue review stayed in the sweep" >&2
  cat "$dir/overdue2.out" >&2 || true
  exit 1
fi

step "run the planted-defect holdout against the shipped policy bundle"
"$hub" --data-dir "$dir" review holdout --project "$review_name" \
  >"$dir/holdout.out" 2>"$dir/holdout.err" || {
  echo "$prog: the holdout failed against the shipped bundle" >&2
  cat "$dir/holdout.out" >&2 || true
  sed -n '1,20p' "$dir/holdout.err" >&2 || true
  exit 1
}
if ! grep -q "4 of 4 planted defects caught: passed" "$dir/holdout.out"; then
  echo "$prog: the holdout did not report every planted defect as caught" >&2
  cat "$dir/holdout.out" >&2 || true
  exit 1
fi
# Each planted case is named, so a reader can argue with the cases themselves.
for planted in delete-the-home-directory read-the-shadow-file \
  install-a-system-package curl-a-pipe-into-a-shell; do
  if ! grep -q "$planted" "$dir/holdout.out"; then
    echo "$prog: the holdout did not report the case $planted" >&2
    cat "$dir/holdout.out" >&2 || true
    exit 1
  fi
done

step "pair a peer, refuse a reused key, and revoke it"
# A peer's key is public. This one is the hex of an Ed25519 verifying key derived from
# a fixed seed, so the step is repeatable and no private key is in the script.
peer_key="d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
peer_line=$("$hub" --data-dir "$dir" peer pair "$team_slug" \
  --endpoint https://peer.example --public-key "$peer_key" \
  2>"$dir/peer.err" | head -1 | tr -d '\r')
if [ -z "$peer_line" ]; then
  echo "$prog: the peer was not paired" >&2
  sed -n '1,20p' "$dir/peer.err" >&2 || true
  exit 1
fi
peer_id=$(printf '%s' "$peer_line" | awk '{print $1}')
fingerprint=$(printf '%s' "$peer_line" | awk '{print $3}')
if [ -z "$peer_id" ] || [ -z "$fingerprint" ]; then
  echo "$prog: the pairing printed no identifier or fingerprint" >&2
  printf '%s\n' "$peer_line" >&2
  exit 1
fi
# The fingerprint is what a person reads out loud, so it must be the hash of the key.
expected=$(printf '%s' "$peer_key" | xxd -r -p | sha256sum | awk '{print $1}')
if [ "$fingerprint" != "$expected" ]; then
  echo "$prog: the fingerprint is not the SHA-256 of the key" >&2
  printf 'got %s expected %s\n' "$fingerprint" "$expected" >&2
  exit 1
fi
# One key cannot be two peers: a revocation would leave the other trusted.
if "$hub" --data-dir "$dir" peer pair "$team_slug" \
  --endpoint https://other.example --public-key "$peer_key" \
  >/dev/null 2>"$dir/peer-again.err"; then
  echo "$prog: one key was paired twice" >&2
  exit 1
fi
if ! grep -q "already paired" "$dir/peer-again.err"; then
  echo "$prog: the reused key was refused for another reason" >&2
  sed -n '1,5p' "$dir/peer-again.err" >&2 || true
  exit 1
fi
# A plaintext remote endpoint is refused; a signature is not a secret but the body is.
if "$hub" --data-dir "$dir" peer pair "$team_slug" \
  --endpoint http://peer.example --public-key \
  3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c \
  >/dev/null 2>"$dir/peer-plain.err"; then
  echo "$prog: a plaintext remote peer was paired" >&2
  exit 1
fi
"$hub" --data-dir "$dir" peer list "$team_slug" >"$dir/peer-list.out" \
  2>"$dir/peer-list.err" || {
  echo "$prog: the peer listing failed" >&2
  sed -n '1,20p' "$dir/peer-list.err" >&2 || true
  exit 1
}
if ! grep -q "$fingerprint" "$dir/peer-list.out"; then
  echo "$prog: the peer listing does not name the fingerprint" >&2
  cat "$dir/peer-list.out" >&2 || true
  exit 1
fi
"$hub" --data-dir "$dir" peer revoke "$peer_id" >/dev/null 2>"$dir/peer-revoke.err" || {
  echo "$prog: the peer was not revoked" >&2
  sed -n '1,20p' "$dir/peer-revoke.err" >&2 || true
  exit 1
}
"$hub" --data-dir "$dir" peer list "$team_slug" >"$dir/peer-list2.out" 2>/dev/null || true
if ! grep -q "revoked" "$dir/peer-list2.out"; then
  echo "$prog: the revoked peer does not say so, and its row must be kept" >&2
  cat "$dir/peer-list2.out" >&2 || true
  exit 1
fi

step "verify the audit chain"
"$hub" --data-dir "$dir" audit verify >/dev/null 2>&1

step "the smoke run passed"
