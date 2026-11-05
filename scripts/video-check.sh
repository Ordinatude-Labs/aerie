#!/usr/bin/env bash
# Proves a screen recording is a file a player opens.
#
# The AVI this writes is checked with `ffprobe`, which is a decoder and not this project:
# a header this code believes in and no player accepts is exactly the failure a structural
# test cannot catch. A host without ffprobe, or with no display, skips with a message.
set -euo pipefail

cd "$(dirname "$0")/.."
if ! command -v xvfb-run >/dev/null 2>&1; then
  echo "video-check: xvfb-run is not installed; skipping. Install with: apt-get install xvfb" >&2
  exit 0
fi
if ! command -v ffprobe >/dev/null 2>&1; then
  echo "video-check: ffprobe is not installed; skipping. Install with: apt-get install ffmpeg" >&2
  exit 0
fi

binary="target/debug/aerie-agent"
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cat >"$dir/agent.json" <<CONFIG
{
  "machine_id": "00000000-0000-4000-8000-000000000002",
  "hub_url": "ws://127.0.0.1:1",
  "data_dir": "$dir/data",
  "clients": {"video": true}
}
CONFIG
mkdir -p "$dir/data"
cat >"$dir/data/machine.json" <<IDENTITY
{
  "machine_id": "00000000-0000-4000-8000-000000000002",
  "secret": "$(python3 -c 'print("cd" * 32)')",
  "hub_url": "ws://127.0.0.1:1"
}
IDENTITY
chmod 600 "$dir/data/machine.json"

# A recording needs a recorded consent on the machine that records.
"$binary" --config "$dir/agent.json" consent record --kind video --hours 1 >/dev/null 2>&1 || {
  echo "video-check: the consent was not recorded" >&2
  exit 1
}
out=$(xvfb-run -a -s "-screen 0 320x240x24" \
  "$binary" --config "$dir/agent.json" video --seconds 1 --fps 4 --yes)
# The indicator line is printed before the frames are read, and xvfb-run merges the streams.
sha=$(printf '%s' "$out" | grep -E '^[0-9a-f]{64}$' | head -1)
if [ -z "$sha" ]; then
  echo "video-check: the recording printed no hash: $out" >&2
  exit 1
fi
case "$out" in
  *"capture in progress: video"*) ;;
  *)
    echo "video-check: the recording printed no indicator line" >&2
    exit 1
    ;;
esac
frames=$(printf '%s' "$out" | grep -E '^[0-9]+ frames' | head -1 | cut -d' ' -f1)
if [ "$frames" -lt 2 ]; then
  echo "video-check: a one-second recording at four a second held $frames frames" >&2
  printf '%s\n' "$out" >&2
  exit 1
fi

# With no --keep the file is discarded, so the recording is made again and kept.
xvfb-run -a -s "-screen 0 320x240x24" \
  "$binary" --config "$dir/agent.json" video --seconds 1 --fps 4 --keep --yes >"$dir/keep.out"
kept_sha=$(grep -E '^[0-9a-f]{64}$' "$dir/keep.out" | head -1)
xvfb-run -a -s "-screen 0 320x240x24" \
  "$binary" --config "$dir/agent.json" video --show "$kept_sha" --out "$dir/out.avi" >/dev/null

probe=$(ffprobe -v error -show_entries stream=codec_name,width,height,nb_frames \
  -of default=noprint_wrappers=1 "$dir/out.avi")
printf '%s\n' "$probe"
case "$probe" in
  *codec_name=mjpeg*) ;;
  *)
    echo "video-check: ffprobe does not see an MJPEG stream" >&2
    exit 1
    ;;
esac
case "$probe" in
  *width=320*) ;;
  *)
    echo "video-check: the recording is not the screen's width" >&2
    exit 1
    ;;
esac

# A frame that is not a JPEG would make a stream a player stops at.
ffmpeg -v error -i "$dir/out.avi" -f null - 2>"$dir/decode.err" || {
  echo "video-check: ffmpeg could not decode the recording" >&2
  cat "$dir/decode.err" >&2
  exit 1
}
if [ -s "$dir/decode.err" ]; then
  echo "video-check: ffmpeg reported problems while decoding" >&2
  cat "$dir/decode.err" >&2
  exit 1
fi
echo "video-check: a $frames-frame recording decodes as MJPEG at 320x240"
