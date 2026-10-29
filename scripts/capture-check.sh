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

# The command has to work as well as the backend, and the frame it keeps has to be
# sealed: the file on disk must not hold the PNG, and `--show` must give it back. The
# identity is written by hand, because enrolment needs a hub and this is about the key.
binary="target/debug/aerie-agent"
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cat >"$dir/agent.json" <<CONFIG
{
  "machine_id": "00000000-0000-4000-8000-000000000001",
  "hub_url": "ws://127.0.0.1:1",
  "data_dir": "$dir/data"
}
CONFIG
mkdir -p "$dir/data"
cat >"$dir/data/machine.json" <<IDENTITY
{
  "machine_id": "00000000-0000-4000-8000-000000000001",
  "secret": "$(python3 -c 'print("ab" * 32)')",
  "hub_url": "ws://127.0.0.1:1"
}
IDENTITY
chmod 600 "$dir/data/machine.json"
out=$(AERIE_CAPTURE_TEST=1 xvfb-run -a -s "-screen 0 320x240x24" \
  "$binary" --config "$dir/agent.json" capture --keep)
sha=$(printf '%s' "$out" | head -1)
sealed=$(ls "$dir/data/captures")
case "$sealed" in
  "$sha".sealed) ;;
  *)
    echo "capture-check: the kept frame is $sealed and not $sha.sealed" >&2
    exit 1
    ;;
esac
if head -c 4 "$dir/data/captures/$sealed" | grep -q PNG; then
  echo "capture-check: the kept frame holds the PNG in the clear" >&2
  exit 1
fi
head -c 9 "$dir/data/captures/$sealed" | grep -q "AERIE-CAP" || {
  echo "capture-check: the kept frame is not a sealed frame" >&2
  exit 1
}
AERIE_CAPTURE_TEST=1 xvfb-run -a -s "-screen 0 320x240x24" \
  "$binary" --config "$dir/agent.json" capture --show "$sha" --out "$dir/back.png" >/dev/null
head -c 4 "$dir/back.png" | grep -q PNG || {
  echo "capture-check: the frame that came back is not a PNG" >&2
  exit 1
}
sha_back=$(python3 -c "import hashlib,sys;print(hashlib.sha256(open(sys.argv[1],'rb').read()).hexdigest())" "$dir/back.png")
if [ "$sha_back" != "$sha" ]; then
  echo "capture-check: the frame that came back is not the frame that was taken" >&2
  exit 1
fi
echo "capture-check: a kept frame is sealed and comes back unchanged"
