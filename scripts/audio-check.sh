#!/usr/bin/env bash
# Proves audio capture against the machine's own sound server.
#
# The test returns early unless `AERIE_AUDIO_TEST` is set, because opening the microphone
# of whoever runs the suite is not something a test may do on its own. A host with no
# recorder or no device skips with a message rather than failing: the capability is real
# and the fixture is not.
set -euo pipefail

cd "$(dirname "$0")/.."
if ! command -v parec >/dev/null 2>&1 && ! command -v pw-record >/dev/null 2>&1; then
  echo "audio-check: no parec or pw-record on this machine; skipping" >&2
  exit 0
fi
AERIE_AUDIO_TEST=1 cargo test -p aerie-agent --bin aerie-agent audio:: \
  -- --nocapture --test-threads=1
