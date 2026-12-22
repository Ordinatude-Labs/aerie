#!/usr/bin/env bash
# Proves the macOS signing script's fail-closed rules and mock tool order.
#
# The real Apple tools exist only on macOS. This test runs
# installer/macos/sign-and-notarize.sh against a temporary repository root with
# fake `uname` and fake Apple tools in PATH. It proves what the shell script
# controls: refusal on a non-macOS host, argument and environment validation,
# keychain identity checks, the --check mode, the staging and cleanup rules, and
# the order of tool calls. It does not sign, notarise, or staple anything, and
# it does not prove Apple's tools accept the commands.
set -euo pipefail

cd "$(dirname "$0")/.."

root="$(mktemp -d)"
cleanup() {
  rm -rf "$root"
}
trap cleanup EXIT INT TERM

repo="$root/repo"
bin="$root/bin"
identities="$root/identities.txt"
log="$root/calls.log"
mkdir -p "$repo/installer/macos" "$repo/dist/macos/Aerie.app/Contents/MacOS" "$bin"
cp installer/macos/sign-and-notarize.sh "$repo/installer/macos/"
printf '[workspace.package]\nversion = "9.9.9"\n' > "$repo/Cargo.toml"
printf 'unsigned package\n' > "$repo/dist/macos/aerie-9.9.9.pkg"
printf '#!/bin/sh\necho aerie-desktop\n' > "$repo/dist/macos/Aerie.app/Contents/MacOS/aerie-desktop"
chmod +x "$repo/dist/macos/Aerie.app/Contents/MacOS/aerie-desktop"

cat > "$identities" <<'EOF'
  1) 1111111111111111111111111111111111111111 "Developer ID Installer: Test Co (TEAMID)"
  2) 2222222222222222222222222222222222222222 "Developer ID Application: Test Co (TEAMID)"
EOF

# Fake Apple tools. Each tool logs one normalized line to $FAKE_LOG so the test
# can compare the complete call order.
cat > "$bin/uname" <<'EOF'
#!/usr/bin/env bash
printf 'uname\n' >> "$FAKE_LOG"
printf '%s\n' "${FAKE_UNAME:-Darwin}"
EOF
cat > "$bin/security" <<'EOF'
#!/usr/bin/env bash
printf 'security %s\n' "$*" >> "$FAKE_LOG"
cat "$FAKE_IDENTITIES"
EOF
cat > "$bin/productsign" <<'EOF'
#!/usr/bin/env bash
previous=""
last=""
for arg in "$@"; do
  previous="$last"
  last="$arg"
done
printf 'productsign %s %s\n' "$(basename "$previous")" "$(basename "$last")" >> "$FAKE_LOG"
cp "$previous" "$last"
EOF
cat > "$bin/pkgutil" <<'EOF'
#!/usr/bin/env bash
last=""
for arg in "$@"; do
  last="$arg"
done
printf 'pkgutil --check-signature %s\n' "$(basename "$last")" >> "$FAKE_LOG"
echo 'Package:'
grep 'Developer ID Installer' "$FAKE_IDENTITIES"
EOF
cat > "$bin/codesign" <<'EOF'
#!/usr/bin/env bash
action="sign"
last=""
for arg in "$@"; do
  if [[ "$arg" == "--verify" ]]; then
    action="verify"
  fi
  last="$arg"
done
printf 'codesign %s %s\n' "$action" "$(basename "$last")" >> "$FAKE_LOG"
if [[ "$action" == "sign" && "$(basename "$last")" == "Aerie.app" ]]; then
  printf 'signed\n' >> "$last/Contents/MacOS/aerie-desktop"
fi
EOF
cat > "$bin/hdiutil" <<'EOF'
#!/usr/bin/env bash
last=""
for arg in "$@"; do
  last="$arg"
done
printf 'hdiutil %s\n' "$(basename "$last")" >> "$FAKE_LOG"
: > "$last"
EOF
cat > "$bin/ln" <<'EOF'
#!/usr/bin/env bash
printf 'ln\n' >> "$FAKE_LOG"
EOF
cat > "$bin/spctl" <<'EOF'
#!/usr/bin/env bash
last=""
for arg in "$@"; do
  last="$arg"
done
printf 'spctl %s\n' "$(basename "$last")" >> "$FAKE_LOG"
echo 'accepted'
EOF
cat > "$bin/shasum" <<'EOF'
#!/usr/bin/env bash
last=""
for arg in "$@"; do
  last="$arg"
done
printf 'shasum %s\n' "$(basename "$last")" >> "$FAKE_LOG"
crc="$(cksum "$last" | awk '{print $1}')"
printf '%s  %s\n' "$crc" "$last"
EOF
cat > "$bin/xcrun" <<'EOF'
#!/usr/bin/env bash
if [[ "$1" == "--find" ]]; then
  printf 'xcrun --find %s\n' "$2" >> "$FAKE_LOG"
  exit 0
fi
if [[ "$1" == "notarytool" ]]; then
  name="$(basename "$3")"
  printf 'notarytool submit %s\n' "$name" >> "$FAKE_LOG"
  result="Accepted"
  if [[ -n "${FAKE_NOTARY_REJECT:-}" && "$FAKE_NOTARY_REJECT" == "$name" ]]; then
    result="Invalid"
  fi
  echo 'Waiting for processing to complete.'
  echo "Current status: ${result}........Processing complete"
  echo "  status: ${result}"
  exit 0
fi
if [[ "$1" == "stapler" ]]; then
  printf 'stapler %s %s\n' "$2" "$(basename "$3")" >> "$FAKE_LOG"
  echo 'The staple and validate action worked!'
  exit 0
fi
echo "xcrun: unexpected arguments: $*" >&2
exit 1
EOF
for tool in uname security productsign pkgutil codesign hdiutil ln spctl shasum xcrun; do
  chmod +x "$bin/$tool"
done

installer_identity=""
app_identity=""
notary_profile=""
keychain=""
fake_uname="Darwin"
fake_reject=""
case_output=""
case_status=0

set_valid_env() {
  installer_identity="Developer ID Installer: Test Co (TEAMID)"
  app_identity="Developer ID Application: Test Co (TEAMID)"
  notary_profile="aerie"
  keychain=""
  fake_uname="Darwin"
  fake_reject=""
}

run_signing() {
  set +e
  case_output="$(
    PATH="$bin:$PATH" \
    FAKE_LOG="$log" \
    FAKE_IDENTITIES="$identities" \
    FAKE_UNAME="$fake_uname" \
    FAKE_NOTARY_REJECT="$fake_reject" \
    AERIE_MACOS_INSTALLER_IDENTITY="$installer_identity" \
    AERIE_MACOS_APP_IDENTITY="$app_identity" \
    AERIE_NOTARY_PROFILE="$notary_profile" \
    AERIE_MACOS_KEYCHAIN="$keychain" \
    bash "$repo/installer/macos/sign-and-notarize.sh" "$@" 2>&1
  )"
  case_status=$?
  set -e
}

fail() {
  echo "macos-signing-test: $*" >&2
  exit 1
}

expect_status() {
  local expected="$1"
  if [ "$case_status" -ne "$expected" ]; then
    printf '%s\n' "$case_output" >&2
    fail "expected exit ${expected}, got ${case_status}"
  fi
}

expect_output() {
  local pattern="$1"
  if ! printf '%s\n' "$case_output" | grep -Fq -e "$pattern"; then
    printf '%s\n' "$case_output" >&2
    fail "output does not contain: ${pattern}"
  fi
}

reject_output() {
  local pattern="$1"
  if printf '%s\n' "$case_output" | grep -Fq -e "$pattern"; then
    printf '%s\n' "$case_output" >&2
    fail "output unexpectedly contains: ${pattern}"
  fi
}

expect_log() {
  local expected="$1"
  local actual
  actual="$(cat "$log")"
  if [[ "$actual" != "$expected" ]]; then
    printf '%s\n' "--- expected tool log ---" "$expected" "--- actual tool log ---" "$actual" >&2
    fail "tool invocation order differs"
  fi
}

snapshot() {
  (
    cd "$repo"
    find . -print | LC_ALL=C sort
    find . -type f | LC_ALL=C sort | while IFS= read -r file; do
      printf '%s %s\n' "$file" "$(cksum "$file" | awk '{print $1 " " $2}')"
    done
  )
}

check_checksum() {
  local checksum_file="$1"
  local path="$2"
  local expected_hash recorded_hash recorded_path
  expected_hash="$(cksum "$repo/$path" | awk '{print $1}')"
  recorded_hash="$(awk '{print $1}' "$checksum_file")"
  recorded_path="$(awk '{print $2}' "$checksum_file")"
  if [[ "$recorded_path" != "$path" ]]; then
    fail "checksum file ${checksum_file} names ${recorded_path}, expected ${path}"
  fi
  if [[ "$recorded_hash" != "$expected_hash" ]]; then
    fail "checksum file ${checksum_file} has hash ${recorded_hash}, expected ${expected_hash}"
  fi
}

assert_no_work_dir() {
  if ls -d "$repo/dist/macos"/.signing.* >/dev/null 2>&1; then
    fail "temporary signing directory left behind"
  fi
}

# 1. Refuse a non-macOS host.
set_valid_env
fake_uname="Linux"
: > "$log"
run_signing --check
expect_status 1
expect_output "this needs macOS"
expect_log "uname"

# 2. Unknown argument exits 2 and does not echo its value.
set_valid_env
: > "$log"
run_signing "secret-argv-value"
expect_status 2
expect_output "unknown argument"
reject_output "secret-argv-value"

# 3. Missing required variables fail closed and name every missing variable.
set_valid_env
installer_identity=""
app_identity=""
notary_profile=""
run_signing --check
expect_status 1
expect_output "AERIE_MACOS_INSTALLER_IDENTITY is not set"
expect_output "AERIE_MACOS_APP_IDENTITY is not set"
expect_output "AERIE_NOTARY_PROFILE is not set"
reject_output "--password"

set_valid_env
installer_identity=""
run_signing --check
expect_status 1
expect_output "AERIE_MACOS_INSTALLER_IDENTITY is not set"
reject_output "AERIE_MACOS_APP_IDENTITY is not set"
reject_output "AERIE_NOTARY_PROFILE is not set"

set_valid_env
app_identity=""
run_signing --check
expect_status 1
expect_output "AERIE_MACOS_APP_IDENTITY is not set"
reject_output "AERIE_MACOS_INSTALLER_IDENTITY is not set"
reject_output "AERIE_NOTARY_PROFILE is not set"

set_valid_env
notary_profile=""
run_signing --check
expect_status 1
expect_output "AERIE_NOTARY_PROFILE is not set"
reject_output "AERIE_MACOS_INSTALLER_IDENTITY is not set"
reject_output "AERIE_MACOS_APP_IDENTITY is not set"
reject_output "--password"

# 4. Wrong identity prefixes fail closed.
set_valid_env
installer_identity="Developer ID Application: Test Co (TEAMID)"
run_signing --check
expect_status 1
expect_output "AERIE_MACOS_INSTALLER_IDENTITY must name a Developer ID Installer identity"

set_valid_env
app_identity="Developer ID Installer: Test Co (TEAMID)"
run_signing --check
expect_status 1
expect_output "AERIE_MACOS_APP_IDENTITY must name a Developer ID Application identity"

# 5. Identities absent from the keychain fail closed.
set_valid_env
installer_identity="Developer ID Installer: Other Co (TEAMID)"
run_signing --check
expect_status 1
expect_output "AERIE_MACOS_INSTALLER_IDENTITY is not a valid identity in the keychain"

set_valid_env
app_identity="Developer ID Application: Other Co (TEAMID)"
run_signing --check
expect_status 1
expect_output "AERIE_MACOS_APP_IDENTITY is not a valid identity in the keychain"

# 6. --check creates and modifies nothing.
set_valid_env
before="$(snapshot)"
: > "$log"
run_signing --check
expect_status 0
expect_output "configuration check passed for version 9.9.9"
expect_log "$(
  cat <<'EOF'
uname
xcrun --find notarytool
xcrun --find stapler
security find-identity -v -p basic
EOF
)"
after="$(snapshot)"
if [[ "$before" != "$after" ]]; then
  fail "--check changed the repository tree"
fi

# 7. A full mock run calls the tools in order and regenerates the signed
#    artefacts and checksums.
set_valid_env
printf 'old signed package\n' > "$repo/dist/macos/aerie-9.9.9-signed.pkg"
printf 'old package checksum\n' > "$repo/dist/macos/aerie-9.9.9-signed.pkg.sha256"
printf 'old signed image\n' > "$repo/dist/macos/aerie-desktop-9.9.9-signed.dmg"
printf 'old image checksum\n' > "$repo/dist/macos/aerie-desktop-9.9.9-signed.dmg.sha256"
printf 'old binary checksum\n' > "$repo/dist/macos/aerie-desktop-9.9.9-signed.binary.sha256"
printf 'unsigned binary checksum\n' > "$repo/dist/macos/aerie-desktop-9.9.9.binary.sha256"
printf 'unsigned package checksum\n' > "$repo/dist/macos/aerie-9.9.9.pkg.sha256"
: > "$log"
run_signing
expect_status 0
expect_log "$(
  cat <<'EOF'
uname
xcrun --find notarytool
xcrun --find stapler
security find-identity -v -p basic
productsign aerie-9.9.9.pkg aerie-9.9.9-signed.pkg
pkgutil --check-signature aerie-9.9.9-signed.pkg
notarytool submit aerie-9.9.9-signed.pkg
stapler staple aerie-9.9.9-signed.pkg
stapler validate aerie-9.9.9-signed.pkg
spctl aerie-9.9.9-signed.pkg
codesign sign Aerie.app
codesign verify Aerie.app
notarytool submit Aerie.app
stapler staple Aerie.app
stapler validate Aerie.app
spctl Aerie.app
ln
hdiutil aerie-desktop-9.9.9-signed.dmg
codesign sign aerie-desktop-9.9.9-signed.dmg
codesign verify aerie-desktop-9.9.9-signed.dmg
notarytool submit aerie-desktop-9.9.9-signed.dmg
stapler staple aerie-desktop-9.9.9-signed.dmg
stapler validate aerie-desktop-9.9.9-signed.dmg
spctl aerie-desktop-9.9.9-signed.dmg
shasum aerie-9.9.9-signed.pkg
shasum aerie-desktop-9.9.9-signed.dmg
shasum aerie-desktop
EOF
)"
if ! cmp -s "$repo/dist/macos/aerie-9.9.9.pkg" "$repo/dist/macos/aerie-9.9.9-signed.pkg"; then
  fail "the signed package was not published from the unsigned package"
fi
if [[ ! -f "$repo/dist/macos/aerie-desktop-9.9.9-signed.dmg" ]]; then
  fail "the signed disk image was not published"
fi
if ! grep -qx 'signed' "$repo/dist/macos/Aerie.app/Contents/MacOS/aerie-desktop"; then
  fail "the signed application bundle was not published"
fi
check_checksum "$repo/dist/macos/aerie-9.9.9-signed.pkg.sha256" "dist/macos/aerie-9.9.9-signed.pkg"
check_checksum "$repo/dist/macos/aerie-desktop-9.9.9-signed.dmg.sha256" "dist/macos/aerie-desktop-9.9.9-signed.dmg"
check_checksum "$repo/dist/macos/aerie-desktop-9.9.9-signed.binary.sha256" "dist/macos/Aerie.app/Contents/MacOS/aerie-desktop"
if [[ -e "$repo/dist/macos/aerie-desktop-9.9.9.binary.sha256" ]]; then
  fail "the pre-signing binary checksum was not removed"
fi
if ! grep -Fxq 'unsigned package checksum' "$repo/dist/macos/aerie-9.9.9.pkg.sha256"; then
  fail "the unsigned package checksum was changed"
fi
assert_no_work_dir

# 8. A rejected notarisation after partial work keeps the previous outputs,
#    changes no input, and removes the temporary directory.
set_valid_env
before="$(snapshot)"
fake_reject="Aerie.app"
: > "$log"
run_signing
expect_status 1
expect_output "the notary service did not accept"
after="$(snapshot)"
if [[ "$before" != "$after" ]]; then
  fail "a failed signing run changed published files"
fi
assert_no_work_dir

echo "macos-signing-test: the signing script refuses non-macOS hosts and bad arguments, fails closed on missing variables and keychain identities, leaves the tree unchanged on --check, runs the mock sign, notarise, staple, assess, and checksum sequence in order, and keeps earlier outputs on a failed run"
