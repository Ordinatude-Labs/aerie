#!/usr/bin/env bash
# Cross-platform acceptance: what this build does on a machine that is not the build host.
#
# The gate proves Linux. This script is what a second machine runs, and it is deliberately
# smaller than the gate: it builds, it runs the part of the suite that a platform can run,
# and it reports the platform the run happened on so a result can never be mistaken for
# another machine's.
#
# It prints one machine-readable line per check, and it exits non-zero only on a check that
# is not expected to fail on this platform. What is expected to fail is named here, so a
# failure that is understood does not look like a failure that is not.
#
#   Linux (x86_64, aarch64)   everything
#   FreeBSD                   nothing: the platform is refused by name (ADR 0027)
#   macOS                     everything except the Linux-only sandbox tests
#   Windows                   build and the doctor; the smoke run needs WSL
set -uo pipefail

cd "$(dirname "$0")/.."
prog="acceptance"
failed=0
platform="$(uname -s 2>/dev/null || echo unknown)"
arch="$(uname -m 2>/dev/null || echo unknown)"

pass() { printf '%s: pass %s\n' "$prog" "$1"; }
fail() { printf '%s: FAIL %s\n' "$prog" "$1"; failed=1; }
skip() { printf '%s: skip %s\n' "$prog" "$1"; }
refuse() { printf '%s: refused %s\n' "$prog" "$1"; exit 1; }

step() {
  local name="$1"
  shift
  if "$@" >/tmp/aerie-acceptance.log 2>&1; then
    pass "$name"
  else
    fail "$name (see the last lines)"
    tail -15 /tmp/aerie-acceptance.log | sed 's/^/    /' >&2
  fi
}

printf '%s: platform %s %s\n' "$prog" "$platform" "$arch"

# FreeBSD is not a supported platform in this version (ADR 0027). The agent has no
# compile-time refusal for FreeBSD, but the sandbox, the egress namespace, the container
# runtime, and the display backend are Linux features, so a job would run with no control.
# Refuse the platform before the build, so a result cannot read as a partial pass.
if [ "$platform" = FreeBSD ]; then
  refuse "FreeBSD is not a supported platform in this version: the sandbox, the egress namespace, the container runtime, and the display backend are Linux features (ADR 0027)"
fi

# A toolchain is the first thing a machine either has or does not.
if command -v cargo >/dev/null 2>&1; then
  pass "cargo $(cargo --version 2>/dev/null)"
else
  fail "cargo is not on the path; install Rust first"
  exit 1
fi
if command -v rustc >/dev/null 2>&1; then
  pass "rustc $(rustc --version 2>/dev/null)"
else
  fail "rustc is not on the path"
  exit 1
fi

step "build the workspace" cargo build --workspace

# The suite that is about SQLite, policy, and the protocol runs everywhere. The Linux-only
# tests are named in their own files and skip themselves when the platform is not Linux, so
# the command is the same on every machine and the result says what ran.
step "run the workspace tests" cargo test --workspace --quiet

step "the hub reports its platform" cargo run --quiet -p aerie-hub -- --help
step "the agent reports its platform" cargo run --quiet -p aerie-agent -- --help

case "$platform" in
  Linux)
    if command -v setpriv >/dev/null 2>&1; then
      pass "setpriv is present, so a job runs with no_new_privs"
    else
      fail "setpriv is missing; the sandbox refuses every job on this machine"
    fi
    if command -v xvfb-run >/dev/null 2>&1; then
      step "the X11 capture backend" bash scripts/capture-check.sh
    else
      skip "no xvfb-run, so the display tests were not run"
    fi
    ;;
  Darwin)
    skip "the smoke run and the display tests are Linux-only in this build"
    if command -v bash >/dev/null 2>&1; then
      pass "bash is present, so the scripts can run here"
    else
      fail "bash is missing; the scripts in this repository need it"
    fi
    ;;
  *)
    skip "the smoke run and the display tests are Linux-only in this build"
    ;;
esac

if [ "$failed" -ne 0 ]; then
  printf '%s: at least one check failed on %s %s\n' "$prog" "$platform" "$arch" >&2
  exit 1
fi
printf '%s: every check passed on %s %s\n' "$prog" "$platform" "$arch"
