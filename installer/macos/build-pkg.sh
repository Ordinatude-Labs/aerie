#!/bin/bash
# Builds the macOS installer package.
#
# This script needs macOS: `pkgbuild` and `productbuild` are Apple tools and there
# is no honest way to produce a .pkg on Linux. It runs on a macOS host or in the
# manual `macos.yml` workflow.
#
# Usage: installer/macos/build-pkg.sh
#
# The result is an unsigned .pkg. A release signs it with a Developer ID
# Installer certificate and notarises it; see
# docs/operations/macos-package.md.
set -euo pipefail

cd "$(dirname "$0")/../.."

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "build-pkg.sh: this needs macOS; pkgbuild and productbuild are Apple tools" >&2
  exit 1
fi

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
if [[ -z "$version" ]]; then
  echo "build-pkg.sh: cannot read the workspace version from Cargo.toml" >&2
  exit 1
fi

target="$(uname -m)"
case "$target" in
  arm64) rust_target="aarch64-apple-darwin" ;;
  x86_64) rust_target="x86_64-apple-darwin" ;;
  *) echo "build-pkg.sh: unknown architecture ${target}" >&2; exit 1 ;;
esac

echo "build-pkg.sh: building ${version} for ${rust_target}"
rustup target add "$rust_target" >/dev/null 2>&1 || true
cargo build --release --locked --target "$rust_target" \
  -p aerie-hub -p aerie-agent -p aerie-installer

root="target/macos/pkgroot"
rm -rf "$root"
install -d "$root/usr/local/bin" "$root/Library/LaunchDaemons"

for binary in aerie-hub aerie-agent aerie-install; do
  install -m 0755 "target/${rust_target}/release/${binary}" "$root/usr/local/bin/${binary}"
done
install -m 0644 installer/macos/launchd/com.ordinatude.aerie.hub.plist "$root/Library/LaunchDaemons/"
install -m 0644 installer/macos/launchd/com.ordinatude.aerie.agent.plist "$root/Library/LaunchDaemons/"

mkdir -p dist/macos
pkgbuild \
  --root "$root" \
  --identifier "com.ordinatude.aerie" \
  --version "$version" \
  --scripts installer/macos/scripts \
  --install-location "/" \
  "dist/macos/aerie-${version}.pkg"

# A component package is enough for a daemon. A .dmg is for a drag-to-Applications
# app; it arrives with the desktop app, not before.
shasum -a 256 "dist/macos/aerie-${version}.pkg" > "dist/macos/aerie-${version}.pkg.sha256"
echo "build-pkg.sh: wrote dist/macos/aerie-${version}.pkg"
