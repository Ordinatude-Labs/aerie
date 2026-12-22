# macOS package

Status: built, installed, and started on macOS 27.3.1 arm64 on the macOS test host on 2026-12-21.
The package is unsigned. `installer/macos/sign-and-notarize.sh` adds automated signing,
notarisation, and stapling, but it has not yet run against signed artefacts because no Developer ID
certificate or notary credentials are present. Issue
[#18](https://github.com/Ordinatude-Labs/aerie/issues/18) tracks the close-out.

Parent: [docs/README.md](../README.md).
Design source: [Phase 2](../plan/implementation-plan.md#phase-2-guided-installer-tailscale-onboarding-and-hardened-mode).

## `.pkg`, not `.dmg`

A `.dmg` is a disk image. It exists so a person can drag an application into
`/Applications`, and it carries no install logic, no service registration, and no
permissions.

Aerie on macOS is two background daemons, a service user, two launch daemons, and
a state directory with a fixed mode. That needs a `.pkg`:

- it runs `preinstall` and `postinstall`,
- it installs files outside the application bundle, into `/usr/local`,
- it can create a user and register launch daemons.

A `.dmg` becomes relevant when the desktop app exists, because a Tauri or an Xcode
build produces an `.app` bundle that a person expects to drag. Phase 10 adds that
and can wrap the `.pkg` and the `.app` in one `.dmg` if that is the shape we want.

## The desktop application bundle

The desktop window is a separate application from the launchd package. It starts its own hub on
loopback and keeps its data in `~/.local/share/aerie`, so it can sit beside the `.pkg` without
sharing `/usr/local/var/aerie`. On a macOS host:

```bash
./installer/macos/build-app.sh
# writes dist/macos/Aerie.app, dist/macos/aerie-desktop-<version>.dmg, and their SHA-256 files
```

The script builds `aerie-desktop` for the host architecture, assembles the bundle with the version
from `Cargo.toml`, turns `crates/desktop/ui/aerie.svg` into the Finder icon when `qlmanage`,
`sips`, and `iconutil` are available, and signs the bundle ad-hoc (`codesign --sign -`). The disk
image holds `Aerie.app` and an `Applications` link. Neither the bundle nor the image is signed with
a Developer ID, notarised, or stapled; a downloaded copy is still refused by Gatekeeper.

### Verification on the Mac

Checked on 2026-12-21 on `Ryans-Mac-mini.local` (macOS 27.3.1 arm64) on commit `e379073`:

- `./installer/macos/build-app.sh` succeeded and wrote `dist/macos/Aerie.app` and
  `dist/macos/aerie-desktop-0.0.0.dmg` (29 MB). The bundle holds the 76 MB arm64 `aerie-desktop`
  executable and a 248 KB `Aerie.icns` generated from `crates/desktop/ui/aerie.svg`.
- `plutil -lint` accepted `Contents/Info.plist`. `codesign -dv` reports identifier
  `dev.aerie.desktop`, Mach-O thin `arm64`, an ad-hoc signature, and no team identifier.
- `hdiutil verify` reported `VALID`; the read-only mounted image held `Aerie.app` and
  `Applications -> /Applications`, and detached cleanly.
- A smoke launch of the bundle executable with a throwaway `HOME` opened an onscreen 1180x800
  `Aerie` window, created `admin.sock`, `hub.db`, and `master.key` under
  `~/.local/share/aerie`, and logged the loopback API listener and admin channel. The process was
  stopped and the throwaway directory removed.

## What the package installs

| Path | What |
|---|---|
| `/usr/local/bin/aerie-hub`, `aerie-agent`, `aerie-install` | The binaries. |
| `/Library/LaunchDaemons/com.ordinatude.aerie.hub.plist` | The hub on `127.0.0.1:8787` as `_aerie`. |
| `/Library/LaunchDaemons/com.ordinatude.aerie.agent.plist` | The agent as `_aerie`. |
| `/usr/local/var/aerie`, `/usr/local/var/aerie-agent` | State, mode `0700`. |
| `/usr/local/etc/aerie` | Configuration, mode `0750`, `root:_aerie`. |

The daemons are **registered and not started**, for the same reason as on Linux:
the hub needs `store init` and the agent needs enrolment.

## Build it

On a macOS host, or from the `macOS package` workflow, which runs on
`macos-latest` and is dispatched by hand:

```bash
./installer/macos/build-pkg.sh
# writes dist/macos/aerie-<version>.pkg and its SHA-256
```

The script builds for the host architecture (`aarch64-apple-darwin` or
`x86_64-apple-darwin`), assembles a package root, and calls `pkgbuild`. A
universal build needs both targets and `lipo`, and it is not part of this script.

### Verification on the Mac

Checked on 2026-12-21 on `Ryans-Mac-mini.local` (macOS 27.3.1, arm64):

- `./installer/macos/build-pkg.sh` built `dist/macos/aerie-0.0.0.pkg` (26,787,905 bytes,
  SHA-256 `3bf127b02f3ea174d77c705fbb1106c6f1078e65aadf073484d3057bb057378c`) and its
  checksum file. `pkgutil --check-signature` reports `no signature`.
- The macOS build exposed two Rust portability faults that the Linux host could not see:
  `rustix::pipe::pipe_with`/`PipeFlags` and `OpenptFlags::CLOEXEC` are not available on Apple.
  The code now uses `rustix::pipe::pipe()` and sets `FD_CLOEXEC` on the pty master with
  `fcntl_setfd`.
- `sudo installer -pkg dist/macos/aerie-0.0.0.pkg -target /` succeeded and recorded receipt
  `com.ordinatude.aerie` version `0.0.0`.
- The package created the `_aerie` group (gid 703) and user (PrimaryGroupID 703), rather than
  pointing the user at `staff` while the launchd plists named `_aerie`.
- `/usr/local/bin/aerie-hub`, `aerie-agent`, and `aerie-install` were installed, as were both
  launch daemons and the `/usr/local/var/aerie`, `/usr/local/var/aerie-agent`, and
  `/usr/local/etc/aerie` directories with the documented owners and modes.
- `aerie-hub --data-dir /usr/local/var/aerie store init --password-stdin` created the owner and
  master key. `launchctl bootstrap system /Library/LaunchDaemons/com.ordinatude.aerie.hub.plist`
  started the hub as `_aerie:_aerie`, holding the lease and listening on `127.0.0.1:8787`; the
  daemon was then stopped with `launchctl bootout` and the test store was cleared so a person can
  initialise it normally.

## Sign, notarise, and staple

An unsigned `.pkg` on macOS 10.15 or later is refused by Gatekeeper for a normal user, and an
unnotarised one that is downloaded is quarantined. The build scripts produce unsigned or ad-hoc
builds because no certificate or Apple credentials are kept in this repository. Signing needs an
Apple Developer Program membership, two Developer ID certificates, and notary credentials.

`installer/macos/sign-and-notarize.sh` automates the full sequence on a macOS host: sign, verify,
notarise, staple, assess, and write SHA-256 checksum files. It reads no secret from the command
line. It uses the keychain for certificates and a `notarytool` keychain profile for notarisation.

### One-time setup on the macOS test host

Install two Developer ID certificates in the login keychain:

- **Developer ID Installer** signs `aerie-<version>.pkg`.
- **Developer ID Application** signs `Aerie.app` and the disk image that carries it.

Check what the host has:

```bash
security find-identity -v -p basic | grep "Developer ID"
```

Create a notary profile once. Use an app-specific Apple ID password, or an App Store Connect API
key with `--key`, `--key-id`, and `--issuer`:

```bash
xcrun notarytool store-credentials aerie \
  --apple-id "<apple-id>" --team-id "<TEAMID>" --password "<app-specific-password>"
```

### Run the signing script

Build the unsigned artefacts first, then sign them:

```bash
./installer/macos/build-pkg.sh
./installer/macos/build-app.sh

export AERIE_MACOS_INSTALLER_IDENTITY="Developer ID Installer: <name> (<TEAMID>)"
export AERIE_MACOS_APP_IDENTITY="Developer ID Application: <name> (<TEAMID>)"
export AERIE_NOTARY_PROFILE="aerie"
# Optional: a keychain other than the login keychain.
# export AERIE_MACOS_KEYCHAIN="$HOME/Library/Keychains/aerie.keychain-db"

./installer/macos/sign-and-notarize.sh --check
./installer/macos/sign-and-notarize.sh
```

The script fails closed when a required variable is missing or has a wrong identity prefix. It also
fails when a certificate is not in the keychain, when a required Apple tool is missing, when a
build input is absent, or on a host that is not macOS. `--check` runs the host, tool, variable, and
keychain identity checks and then exits. It does not contact Apple and does not check the notary
profile.

| Variable | Required | Meaning |
|---|---|---|
| `AERIE_MACOS_INSTALLER_IDENTITY` | yes | Developer ID Installer identity for the `.pkg`. |
| `AERIE_MACOS_APP_IDENTITY` | yes | Developer ID Application identity for `Aerie.app` and the `.dmg`. |
| `AERIE_NOTARY_PROFILE` | yes | `notarytool` keychain profile name. |
| `AERIE_MACOS_KEYCHAIN` | no | Keychain path for the certificates. The default is the login keychain. |

The script writes:

| Path | Content |
|---|---|
| `dist/macos/aerie-<version>-signed.pkg` | Signed, notarised, and stapled installer package. |
| `dist/macos/aerie-<version>-signed.pkg.sha256` | SHA-256 checksum of the signed package. |
| `dist/macos/Aerie.app` | The bundle, re-signed in place with the Developer ID Application identity. |
| `dist/macos/aerie-desktop-<version>-signed.dmg` | Signed, notarised, and stapled disk image around the signed app. |
| `dist/macos/aerie-desktop-<version>-signed.dmg.sha256` | SHA-256 checksum of the signed disk image. |
| `dist/macos/aerie-desktop-<version>-signed.binary.sha256` | SHA-256 checksum of the signed `aerie-desktop` executable. |

The script removes earlier signed outputs and their checksum files before it starts, so a failed run
does not leave stale files with those names. The unsigned outputs and checksum files from the build
scripts stay in place.

### The steps the script runs

The `.pkg`:

```bash
version=0.0.0
productsign --sign "$AERIE_MACOS_INSTALLER_IDENTITY" \
  "dist/macos/aerie-${version}.pkg" "dist/macos/aerie-${version}-signed.pkg"
pkgutil --check-signature "dist/macos/aerie-${version}-signed.pkg"
xcrun notarytool submit "dist/macos/aerie-${version}-signed.pkg" \
  --keychain-profile "$AERIE_NOTARY_PROFILE" --wait
xcrun stapler staple "dist/macos/aerie-${version}-signed.pkg"
xcrun stapler validate "dist/macos/aerie-${version}-signed.pkg"
spctl -a -vv --type install "dist/macos/aerie-${version}-signed.pkg"
shasum -a 256 "dist/macos/aerie-${version}-signed.pkg" > \
  "dist/macos/aerie-${version}-signed.pkg.sha256"
```

The script requires the `pkgutil --check-signature` output to name the configured identity. It also
requires the `notarytool` output to report `status: Accepted` in addition to a zero exit status.

`Aerie.app` and its `.dmg`: `codesign --force --options runtime --timestamp` signs the app with
`--options runtime` for the hardened runtime that notarisation requires, and `--timestamp` lets
Apple verify the signature after the certificate expires. The signature is verified with
`codesign --verify --deep --strict --verbose=2`. The script rebuilds the disk image around the
signed app with the same staging as `build-app.sh` (`Aerie.app` and an `/Applications` link), signs
the image with the same identity and options, and verifies it with `codesign --verify`.

Then the script submits the signed disk image with `xcrun notarytool submit ... --keychain-profile
"$AERIE_NOTARY_PROFILE" --wait`, checks the result, runs `xcrun stapler staple` and `xcrun stapler
validate`, and assesses it with:

```bash
spctl --assess --type open --context context:primary-signature -v \
  "dist/macos/aerie-desktop-${version}-signed.dmg"
```

Finally it writes the signed `.dmg` checksum and the signed binary checksum.

### Not yet verified

The script has not run against real signed artefacts on the macOS test host. No Developer ID
certificate and no notary profile exist yet. The checks so far are a bash syntax check (`bash -n`),
a refusal check on a non-macOS host, fail-closed checks for missing variables and missing tools, and
a run with mock Apple tools in a temporary directory. A verifier with the certificates and
credentials must run the script on the macOS test host and record the output
(`pkgutil --check-signature`, `codesign --verify`, `xcrun stapler validate`, and `spctl`) before a
release claims Gatekeeper acceptance.

## Open items

- No universal binary; the package and application bundle are built for the host architecture.
- No signature, notarisation, or stapling on a real artefact yet. The package is still unsigned and
  the application bundle is ad-hoc signed until the signing script runs with Developer ID
  certificates and a notary profile on the macOS test host. The checksum files are unsigned too.
- The `macOS package` workflow still builds unsigned artefacts. It has no signing step because a
  hosted runner has no Developer ID certificate or notary profile.
- No upgrade or uninstall test. `pkgutil --forget com.ordinatude.aerie` is the
  only removal path for the receipts, and the data directory stays.
- The macOS desktop window has no native tray or notification integration yet; both remain
  Linux-only.
