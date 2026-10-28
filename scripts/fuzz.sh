#!/usr/bin/env bash
# Runs the fuzz targets. Needs a nightly toolchain and cargo-fuzz.
# Usage: scripts/fuzz.sh [target] [seconds]
set -euo pipefail

# cargo install puts binaries in ~/.cargo/bin, which a non-login shell does not have.
case ":$PATH:" in
  *":$HOME/.cargo/bin:"*) ;;
  *) PATH="$HOME/.cargo/bin:$PATH" ;;
esac
export PATH

cd "$(dirname "$0")/../fuzz"
target="${1:-envelope}"
seconds="${2:-60}"

if ! command -v cargo-fuzz >/dev/null 2>&1; then
  echo "cargo-fuzz is not installed or not on PATH. Install with: cargo install cargo-fuzz --locked"
  exit 1
fi

echo "fuzzing $target for ${seconds}s"
cargo +nightly fuzz run "$target" -- -max_total_time="$seconds"
