#!/usr/bin/env bash
# Proves the Wayland portal backend against a real D-Bus session bus.
#
# The test returns early without a bus, because every other run of the suite has none.
# This script starts a private one with `dbus-run-session` and stands a fake portal on
# it, so the call, the match rule, the answer, and the file removal are exercised
# rather than reasoned about. It is not a test against a real compositor: no Wayland
# session exists on a build host, and the row that records this says so.
set -euo pipefail

cd "$(dirname "$0")/.."
if ! command -v dbus-run-session >/dev/null 2>&1; then
  echo "portal-check: dbus-run-session is not installed; skipping. Install with: apt-get install dbus" >&2
  exit 0
fi
AERIE_PORTAL_TEST=1 dbus-run-session -- \
  cargo test -p aerie-agent --bin aerie-agent portal::tests::a_portal_answers_with_a_frame_and_the_file_is_removed \
  -- --exact --nocapture
