#!/usr/bin/env bash
# Proves that the X11 capture backend reads a real screen.
#
# The unit test returns early when there is no display, because every other run
# of the suite happens on a machine that has none. This script starts a virtual
# one, so the backend is exercised against a real X server rather than a mock.
set -euo pipefail

cd "$(dirname "$0")/.."
if ! command -v xvfb-run >/dev/null 2>&1; then
  echo "capture-check: xvfb-run is not installed; skipping. Install with: apt-get install xvfb" >&2
  exit 0
fi
AERIE_CAPTURE_TEST=1 xvfb-run -a -s "-screen 0 320x240x24" \
  cargo test -p aerie-agent --bin aerie-agent capture::tests::the_x11_backend_reads_the_screen \
  -- --exact --nocapture
