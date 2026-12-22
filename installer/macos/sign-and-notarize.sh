#!/bin/bash
# Signs, notarises, and staples the macOS installer package and desktop disk image.
#
# This script needs macOS: productsign, codesign, pkgutil, hdiutil, spctl, and
# xcrun are Apple tools. It runs on the macOS test host after build-pkg.sh and
# build-app.sh. It reads certificates from the signing keychain and notary
# credentials from a notarytool keychain profile. It takes no password or key on
# the command line and writes no secret to the repository.
#
# Usage:
#   ./installer/macos/build-pkg.sh
#   ./installer/macos/build-app.sh
#   AERIE_MACOS_INSTALLER_IDENTITY="Developer ID Installer: Name (TEAMID)" \
#   AERIE_MACOS_APP_IDENTITY="Developer ID Application: Name (TEAMID)" \
#   AERIE_NOTARY_PROFILE="aerie" \
#   ./installer/macos/sign-and-notarize.sh
#
#   ./installer/macos/sign-and-notarize.sh --check
#     Check the host, tools, environment variables, and keychain identities.
#     Do not sign, notarise, or change any output.
#
# Environment:
#   AERIE_MACOS_INSTALLER_IDENTITY  required  Developer ID Installer identity.
#   AERIE_MACOS_APP_IDENTITY        required  Developer ID Application identity.
#   AERIE_NOTARY_PROFILE            required  notarytool keychain profile name.
#   AERIE_MACOS_KEYCHAIN            optional  keychain path; default login keychain.
#
# See docs/operations/macos-package.md for the one-time setup.
set -euo pipefail

cd "$(dirname "$0")/../.."

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "sign-and-notarize.sh: this needs macOS; productsign, codesign, hdiutil, spctl, and xcrun are Apple tools" >&2
  exit 1
fi

check_only=0
for argument in "$@"; do
  case "$argument" in
    --check) check_only=1 ;;
    *)
      echo "sign-and-notarize.sh: unknown argument; usage: installer/macos/sign-and-notarize.sh [--check]" >&2
      exit 2
      ;;
  esac
done

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
if [[ -z "$version" ]]; then
  echo "sign-and-notarize.sh: cannot read the workspace version from Cargo.toml" >&2
  exit 1
fi

missing=0
installer_identity="${AERIE_MACOS_INSTALLER_IDENTITY:-}"
app_identity="${AERIE_MACOS_APP_IDENTITY:-}"
notary_profile="${AERIE_NOTARY_PROFILE:-}"
keychain="${AERIE_MACOS_KEYCHAIN:-}"

if [[ -z "$installer_identity" ]]; then
  echo "sign-and-notarize.sh: AERIE_MACOS_INSTALLER_IDENTITY is not set" >&2
  echo "  example: Developer ID Installer: Name (TEAMID)" >&2
  missing=1
fi
if [[ -z "$app_identity" ]]; then
  echo "sign-and-notarize.sh: AERIE_MACOS_APP_IDENTITY is not set" >&2
  echo "  example: Developer ID Application: Name (TEAMID)" >&2
  missing=1
fi
if [[ -z "$notary_profile" ]]; then
  echo "sign-and-notarize.sh: AERIE_NOTARY_PROFILE is not set" >&2
  echo "  store one with: xcrun notarytool store-credentials aerie --apple-id <apple-id> --team-id <TEAMID> --password <app-specific-password>" >&2
  missing=1
fi
if [[ $missing -ne 0 ]]; then
  echo "sign-and-notarize.sh: export the missing variables and run again; see docs/operations/macos-package.md" >&2
  exit 1
fi

case "$installer_identity" in
  "Developer ID Installer: "?*) ;;
  *)
    echo "sign-and-notarize.sh: AERIE_MACOS_INSTALLER_IDENTITY must name a Developer ID Installer identity, for example: Developer ID Installer: Name (TEAMID)" >&2
    exit 1
    ;;
esac

case "$app_identity" in
  "Developer ID Application: "?*) ;;
  *)
    echo "sign-and-notarize.sh: AERIE_MACOS_APP_IDENTITY must name a Developer ID Application identity, for example: Developer ID Application: Name (TEAMID)" >&2
    exit 1
    ;;
esac

if [[ -n "$keychain" && ! -f "$keychain" ]]; then
  echo "sign-and-notarize.sh: AERIE_MACOS_KEYCHAIN does not exist: ${keychain}" >&2
  exit 1
fi

for tool in productsign codesign pkgutil hdiutil xcrun spctl shasum security; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "sign-and-notarize.sh: required tool not found on PATH: ${tool}" >&2
    exit 1
  fi
done
for tool in notarytool stapler; do
  if ! xcrun --find "$tool" >/dev/null 2>&1; then
    echo "sign-and-notarize.sh: required Xcode tool not found: xcrun ${tool}" >&2
    exit 1
  fi
done

# Read the valid identities once. The identity strings must be in this list.
identities=""
if [[ -n "$keychain" ]]; then
  if ! identities="$(security find-identity -v -p basic "$keychain" 2>&1)"; then
    printf '%s\n' "$identities" >&2
    echo "sign-and-notarize.sh: cannot read identities from keychain ${keychain}" >&2
    exit 1
  fi
else
  if ! identities="$(security find-identity -v -p basic 2>&1)"; then
    printf '%s\n' "$identities" >&2
    echo "sign-and-notarize.sh: cannot read identities from the login keychain" >&2
    exit 1
  fi
fi

require_identity() {
  local variable="$1"
  local identity="$2"
  if ! printf '%s\n' "$identities" | grep -Fq "$identity"; then
    echo "sign-and-notarize.sh: ${variable} is not a valid identity in the keychain: ${identity}" >&2
    echo "  check with: security find-identity -v -p basic" >&2
    exit 1
  fi
}
require_identity AERIE_MACOS_INSTALLER_IDENTITY "$installer_identity"
require_identity AERIE_MACOS_APP_IDENTITY "$app_identity"

if [[ $check_only -eq 1 ]]; then
  echo "sign-and-notarize.sh: configuration check passed for version ${version}"
  echo "sign-and-notarize.sh: notary profile '${notary_profile}' is not tested here; it is used only when the script submits artefacts"
  exit 0
fi

pkg="dist/macos/aerie-${version}.pkg"
app="dist/macos/Aerie.app"
signed_pkg="dist/macos/aerie-${version}-signed.pkg"
signed_dmg="dist/macos/aerie-desktop-${version}-signed.dmg"
signed_binary_sha="dist/macos/aerie-desktop-${version}-signed.binary.sha256"

if [[ ! -f "$pkg" ]]; then
  echo "sign-and-notarize.sh: missing ${pkg}; run installer/macos/build-pkg.sh first" >&2
  exit 1
fi
if [[ ! -d "$app" ]]; then
  echo "sign-and-notarize.sh: missing ${app}; run installer/macos/build-app.sh first" >&2
  exit 1
fi
if [[ ! -x "$app/Contents/MacOS/aerie-desktop" ]]; then
  echo "sign-and-notarize.sh: missing ${app}/Contents/MacOS/aerie-desktop; run installer/macos/build-app.sh first" >&2
  exit 1
fi

# Remove earlier signed outputs and their checksums so a failed run cannot leave
# stale files that look like the result of this run. The unsigned build outputs
# and checksums stay as build-pkg.sh and build-app.sh wrote them.
rm -f "$signed_pkg" "${signed_pkg}.sha256" "$signed_dmg" "${signed_dmg}.sha256" "$signed_binary_sha"

notarise_and_staple() {
  local artifact="$1"
  local submit_output
  echo "sign-and-notarize.sh: notarising ${artifact}"
  if ! submit_output="$(xcrun notarytool submit "$artifact" --keychain-profile "$notary_profile" --wait 2>&1)"; then
    printf '%s\n' "$submit_output"
    echo "sign-and-notarize.sh: notarytool submit failed for ${artifact}" >&2
    exit 1
  fi
  printf '%s\n' "$submit_output"
  if ! printf '%s\n' "$submit_output" | grep -Fq "status: Accepted"; then
    echo "sign-and-notarize.sh: the notary service did not accept ${artifact}" >&2
    exit 1
  fi
  echo "sign-and-notarize.sh: stapling ${artifact}"
  xcrun stapler staple "$artifact"
  xcrun stapler validate "$artifact"
}

write_checksum() {
  local path="$1"
  local out="$2"
  shasum -a 256 "$path" > "$out"
  echo "sign-and-notarize.sh: wrote ${out}"
}

# The installer package: sign, verify, notarise, staple, assess, checksum.
productsign_args=(--sign "$installer_identity")
if [[ -n "$keychain" ]]; then
  productsign_args+=(--keychain "$keychain")
fi
echo "sign-and-notarize.sh: signing ${pkg}"
productsign "${productsign_args[@]}" "$pkg" "$signed_pkg"

if ! signature_text="$(pkgutil --check-signature "$signed_pkg" 2>&1)"; then
  printf '%s\n' "$signature_text" >&2
  echo "sign-and-notarize.sh: pkgutil --check-signature failed for ${signed_pkg}" >&2
  exit 1
fi
printf '%s\n' "$signature_text"
if ! printf '%s\n' "$signature_text" | grep -Fq "$installer_identity"; then
  echo "sign-and-notarize.sh: ${signed_pkg} is not signed with AERIE_MACOS_INSTALLER_IDENTITY" >&2
  exit 1
fi

notarise_and_staple "$signed_pkg"

echo "sign-and-notarize.sh: assessing ${signed_pkg}"
if ! spctl -a -vv --type install "$signed_pkg"; then
  echo "sign-and-notarize.sh: spctl refused ${signed_pkg}" >&2
  exit 1
fi
write_checksum "$signed_pkg" "${signed_pkg}.sha256"

# The desktop application bundle: sign, verify, then wrap in a signed disk image.
codesign_args=(--force --options runtime --timestamp --sign "$app_identity")
if [[ -n "$keychain" ]]; then
  codesign_args+=(--keychain "$keychain")
fi
echo "sign-and-notarize.sh: signing ${app}"
codesign "${codesign_args[@]}" "$app"
echo "sign-and-notarize.sh: verifying ${app}"
codesign --verify --deep --strict --verbose=2 "$app"

staging=""
cleanup() {
  if [[ -n "$staging" ]]; then
    rm -rf "$staging"
  fi
}
trap cleanup EXIT

staging="$(mktemp -d)"
cp -R "$app" "$staging/Aerie.app"
ln -s /Applications "$staging/Applications"
echo "sign-and-notarize.sh: building ${signed_dmg}"
hdiutil create -volname "Aerie" -srcfolder "$staging" -ov -format UDZO "$signed_dmg" >/dev/null
rm -rf "$staging"
staging=""

echo "sign-and-notarize.sh: signing ${signed_dmg}"
codesign "${codesign_args[@]}" "$signed_dmg"
echo "sign-and-notarize.sh: verifying ${signed_dmg}"
codesign --verify --verbose=2 "$signed_dmg"

notarise_and_staple "$signed_dmg"

echo "sign-and-notarize.sh: assessing ${signed_dmg}"
if ! spctl --assess --type open --context context:primary-signature -v "$signed_dmg"; then
  echo "sign-and-notarize.sh: spctl refused ${signed_dmg}" >&2
  exit 1
fi
write_checksum "$signed_dmg" "${signed_dmg}.sha256"
write_checksum "$app/Contents/MacOS/aerie-desktop" "$signed_binary_sha"

echo "sign-and-notarize.sh: wrote ${signed_pkg}"
echo "sign-and-notarize.sh: wrote ${signed_dmg}"
