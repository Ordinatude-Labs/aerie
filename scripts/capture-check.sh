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
# Every test that touches a display is gated on `AERIE_X11_TEST`, which only a
# script that has started its own Xvfb sets: a developer's own session is not a
# fixture, and one of these tests sends a key press.
AERIE_X11_TEST=1 xvfb-run -a -s "-screen 0 320x240x24" \
  cargo test -p aerie-agent --bin aerie-agent \
  -- --nocapture --test-threads=1 capture::tests::the_x11_backend clipboard::tests input::tests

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
# A capture needs a recorded consent on the machine that captures, and the refusal is proved
# first: a capture without one must not open a display at all.
if "$binary" --config "$dir/agent.json" capture >"$dir/refused.out" 2>"$dir/refused.err"; then
  echo "capture-check: a capture ran without a recorded consent" >&2
  exit 1
fi
if ! grep -q "needs a recorded consent" "$dir/refused.err"; then
  echo "capture-check: the refusal says something else" >&2
  sed -n '1,5p' "$dir/refused.err" >&2
  exit 1
fi
"$binary" --config "$dir/agent.json" consent record --kind screen --hours 1 >/dev/null \
  2>/dev/null || {
  echo "capture-check: the consent was not recorded" >&2
  exit 1
}
# A consent is the standing permission; the confirmation is the question about this act. A
# capture that has the first and cannot ask the second reads nothing. `setsid` is what makes the
# proof hold on a developer's terminal as well as in the gate: without a controlling terminal
# there is nowhere to ask.
if setsid "$binary" --config "$dir/agent.json" capture --keep \
  >"$dir/unconfirmed.out" 2>"$dir/unconfirmed.err" </dev/null; then
  echo "capture-check: a capture ran without a confirmation" >&2
  exit 1
fi
if ! grep -q "needs a confirmation" "$dir/unconfirmed.err"; then
  echo "capture-check: the refusal to confirm says something else" >&2
  sed -n '1,5p' "$dir/unconfirmed.err" >&2
  exit 1
fi
# `--yes` because a script has no terminal to confirm on: the confirmation is a person at the
# machine, and the flag is the person who wrote the script saying so in advance.
out=$(AERIE_X11_TEST=1 xvfb-run -a -s "-screen 0 320x240x24" \
  "$binary" --config "$dir/agent.json" capture --keep --yes)
# The capture prints its consent line before it reads, and xvfb-run merges the streams, so
# the hash is taken by its shape rather than by its position.
sha=$(printf '%s' "$out" | grep -E '^[0-9a-f]{64}$' | head -1)
if [ -z "$sha" ]; then
  echo "capture-check: the capture printed no hash: $out" >&2
  exit 1
fi
case "$out" in
  *"capture in progress: screen"*) ;;
  *)
    echo "capture-check: the capture printed no indicator line" >&2
    exit 1
    ;;
esac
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
AERIE_X11_TEST=1 xvfb-run -a -s "-screen 0 320x240x24" \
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

# A frame that is marked sensitive goes to quarantine, not to the capture directory,
# and a purge removes it without a second command.
sensitive=$(xvfb-run -a -s "-screen 0 320x240x24" \
  "$binary" --config "$dir/agent.json" capture --sensitive --yes)
case "$sensitive" in
  *"quarantined at"*) ;;
  *)
    echo "capture-check: a sensitive frame did not go to quarantine: $sensitive" >&2
    exit 1
    ;;
esac
held=$(find "$dir/data/captures/quarantine" -type f | wc -l)
if [ "$held" != 1 ]; then
  echo "capture-check: the quarantine holds $held frames and should hold one" >&2
  exit 1
fi
purged=$(xvfb-run -a -s "-screen 0 320x240x24" \
  "$binary" --config "$dir/agent.json" capture --purge)
case "$purged" in
  "1 quarantined frames removed") ;;
  *)
    echo "capture-check: the purge said $purged" >&2
    exit 1
    ;;
esac
if [ -n "$(find "$dir/data/captures/quarantine" -type f)" ]; then
  echo "capture-check: the quarantine is not empty after a purge" >&2
  exit 1
fi
echo "capture-check: a sensitive frame is quarantined and purged"
