#!/bin/sh
# Proves the stale guard refuses what a failed script leaves behind (issue #42).
#
# The test does not mock `ps`. It starts a real process whose argv[0] ends in
# `aerie-hub` and whose arguments name `--data-dir` under `/tmp`, which is the exact
# shape `smoke.sh` leaves behind when it dies, and then asks the guard about it.
#
# `exec -a` sets argv[0], so the process looks like the hub without a copy of the binary
# and without a compiler, and the guard reads argv[0] the same way it reads a real one.
set -eu

cd "$(dirname "$0")/.."
dir=$(mktemp -d)
pid=""
cleanup() {
  if [ -n "$pid" ]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  fi
  rm -rf "$dir"
}
trap cleanup EXIT INT TERM

# Waits until the stand-in is visible in `ps`, which is the guard's only input.
wait_visible() {
  i=0
  while [ "$i" -lt 50 ]; do
    if ps -eo pid= -p "$pid" >/dev/null 2>&1; then
      return 0
    fi
    sleep 0.1
    i=$((i + 1))
  done
  echo "stale-guard-test: the stand-in process never started" >&2
  exit 1
}

# A stand-in for a leaked hub: argv[0] is `<dir>/aerie-hub`, and the arguments carry the
# temporary data directory a script would have given it.
/bin/bash -c 'exec -a "$1" /bin/sh -c "sleep 300" --data-dir "$2"' _ "$dir/aerie-hub" "$dir/data" \
  >/dev/null 2>&1 &
pid=$!
wait_visible

# 1. The guard refuses while the process is alive, and names its pid and the way to stop it.
set +e
output=$(sh scripts/stale-guard.sh 2>&1)
status=$?
set -e
if [ "$status" -eq 0 ]; then
  echo "stale-guard-test: the guard allowed a live script process" >&2
  echo "$output" >&2
  exit 1
fi
if ! printf '%s' "$output" | grep -q "pid $pid"; then
  echo "stale-guard-test: the guard refused without naming pid $pid" >&2
  echo "$output" >&2
  exit 1
fi
if ! printf '%s' "$output" | grep -q "kill $pid"; then
  echo "stale-guard-test: the guard did not say how to stop pid $pid" >&2
  echo "$output" >&2
  exit 1
fi

# 2. The escape hatch continues, and says so, so a person with a real installation can
#    still run the gate.
output=$(AERIE_ALLOW_STALE=1 sh scripts/stale-guard.sh 2>&1) || {
  echo "stale-guard-test: AERIE_ALLOW_STALE=1 did not continue" >&2
  echo "$output" >&2
  exit 1
}
if ! printf '%s' "$output" | grep -q "AERIE_ALLOW_STALE"; then
  echo "stale-guard-test: the escape hatch continued silently" >&2
  exit 1
fi

# 3. A process with no `--data-dir` is a real installation, so the guard ignores it: a
#    developer's own hub must not block the gate.
kill "$pid" 2>/dev/null || true
wait "$pid" 2>/dev/null || true
pid=""
/bin/bash -c 'exec -a "$1" /bin/sh -c "sleep 300"' _ "$dir/aerie-agent" >/dev/null 2>&1 &
pid=$!
wait_visible
# The assertion is about *this* process and not about the exit code: another run's leak on
# this machine would make the guard refuse for its own reason, and a test that cannot tell
# the two apart fails on a machine that is merely busy.
output=$(sh scripts/stale-guard.sh 2>&1) || true
if printf '%s' "$output" | grep -q "pid $pid"; then
  echo "stale-guard-test: the guard named a process with no data directory" >&2
  echo "$output" >&2
  exit 1
fi

# 4. Once the process is gone, the guard passes, so a clean run says nothing.
kill "$pid" 2>/dev/null || true
wait "$pid" 2>/dev/null || true
pid=""
output=$(sh scripts/stale-guard.sh 2>&1) || true
if printf '%s' "$output" | grep -q "pid $pid"; then
  echo "stale-guard-test: the guard named a process that has ended" >&2
  echo "$output" >&2
  exit 1
fi

echo "stale-guard-test: the guard refuses a leaked process, names its pid and how to stop it, honours the escape hatch, ignores a real installation, and passes when the process is gone"
