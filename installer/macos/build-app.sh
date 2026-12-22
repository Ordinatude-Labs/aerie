#!/bin/bash
# Builds the macOS desktop application bundle and a disk image around it.
#
# The .pkg from build-pkg.sh installs the background hub and agent from
# launchd. This script packages the separate desktop window: a person runs it
# from /Applications (or from the disk image), and it starts its own hub on
# loopback with its data in ~/.local/share/aerie. That directory is not the
# package's /usr/local/var/aerie, so both can be installed on one Mac.
#
# Usage: installer/macos/build-app.sh
#
# The result is ad-hoc signed at best and not notarised. A release signs it
# with a Developer ID Application certificate and notarises the disk image; see
# docs/operations/macos-package.md.
set -euo pipefail

cd "$(dirname "$0")/../.."

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "build-app.sh: this needs macOS; sips, iconutil, codesign, and hdiutil are Apple tools" >&2
  exit 1
fi

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
if [[ -z "$version" ]]; then
  echo "build-app.sh: cannot read the workspace version from Cargo.toml" >&2
  exit 1
fi

target="$(uname -m)"
case "$target" in
  arm64) rust_target="aarch64-apple-darwin" ;;
  x86_64) rust_target="x86_64-apple-darwin" ;;
  *) echo "build-app.sh: unknown architecture ${target}" >&2; exit 1 ;;
esac

echo "build-app.sh: building ${version} for ${rust_target}"
rustup target add "$rust_target" >/dev/null 2>&1 || true
cargo build --release --locked --target "$rust_target" -p aerie-desktop

app="dist/macos/Aerie.app"
rm -rf "$app"
install -d "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 0755 "target/${rust_target}/release/aerie-desktop" "$app/Contents/MacOS/aerie-desktop"

sed "s/__VERSION__/${version}/g" installer/macos/Aerie.app.Info.plist \
  > "$app/Contents/Info.plist"

# The window's own mark becomes the Finder and Dock icon. A host without
# qlmanage or iconutil keeps the generic application icon rather than failing
# the bundle over decoration.
iconset="$(mktemp -d)"
trap 'rm -rf "$iconset"' EXIT
if qlmanage -t -s 1024 -o "$iconset" crates/desktop/ui/aerie.svg >/dev/null 2>&1; then
  source_png="$iconset/aerie.svg.png"
  if [[ -f "$source_png" ]] && command -v iconutil >/dev/null 2>&1; then
    mkdir -p "$iconset/Aerie.iconset"
    for size in 16 32 128 256 512; do
      double=$((size * 2))
      sips -z "$size" "$size" "$source_png" \
        --out "$iconset/Aerie.iconset/icon_${size}x${size}.png" >/dev/null
      sips -z "$double" "$double" "$source_png" \
        --out "$iconset/Aerie.iconset/icon_${size}x${size}@2x.png" >/dev/null
    done
    if iconutil -c icns "$iconset/Aerie.iconset" -o "$app/Contents/Resources/Aerie.icns"; then
      /usr/libexec/PlistBuddy -c "Add :CFBundleIconFile string Aerie" \
        "$app/Contents/Info.plist"
    fi
  fi
fi

# Ad-hoc signing gives Apple Silicon a valid local signature. It is not a
# Developer ID and Gatekeeper will still refuse a downloaded copy.
codesign --force --deep --sign - "$app" >/dev/null 2>&1 || {
  echo "build-app.sh: warning: ad-hoc codesign failed; the bundle is unsigned" >&2
}

mkdir -p dist/macos
staging="$(mktemp -d)"
cp -R "$app" "$staging/Aerie.app"
ln -s /Applications "$staging/Applications"
dmg="dist/macos/aerie-desktop-${version}.dmg"
rm -f "$dmg"
hdiutil create -volname "Aerie" -srcfolder "$staging" -ov -format UDZO "$dmg" >/dev/null
rm -rf "$staging"
shasum -a 256 "$dmg" > "${dmg}.sha256"
shasum -a 256 "$app/Contents/MacOS/aerie-desktop" \
  > "dist/macos/aerie-desktop-${version}.binary.sha256"

echo "build-app.sh: wrote ${app}"
echo "build-app.sh: wrote ${dmg}"
