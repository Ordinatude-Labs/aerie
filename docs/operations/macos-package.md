# macOS package

Status: built, installed, and started on macOS 27.3.1 arm64 (`Ryans-Mac-mini.local`) on 2026-12-21.
The package is unsigned. Issue [#18](https://github.com/Ordinatude-Labs/aerie/issues/18) tracks the
close-out.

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
unnotarised one that is downloaded is quarantined. The scripts here produce unsigned or ad-hoc
builds because no certificate or Apple credentials are kept in this repository. Signing needs an
Apple Developer Program membership and two Developer ID certificates in the signing machine's login
keychain:

- **Developer ID Installer** signs and notarises `aerie-<version>.pkg`.
- **Developer ID Application** signs and notarises `Aerie.app` and the disk image that carries it.

Check what the machine has:

```bash
security find-identity -v -p basic | grep "Developer ID"
```

Create a notary profile once (an app-specific Apple ID password, or an App Store Connect API key
with `--key`, `--key-id`, and `--issuer`):

```bash
xcrun notarytool store-credentials aerie \
  --apple-id "<apple-id>" --team-id "<TEAMID>" --password "<app-specific-password>"
```

### The `.pkg`

```bash
version=0.0.0
productsign --sign "Developer ID Installer: <name> (<TEAMID>)" \
  "dist/macos/aerie-${version}.pkg" "dist/macos/aerie-${version}-signed.pkg"
pkgutil --check-signature "dist/macos/aerie-${version}-signed.pkg"
xcrun notarytool submit "dist/macos/aerie-${version}-signed.pkg" \
  --keychain-profile aerie --wait
xcrun stapler staple "dist/macos/aerie-${version}-signed.pkg"
xcrun stapler validate "dist/macos/aerie-${version}-signed.pkg"
spctl -a -vv --type install "dist/macos/aerie-${version}-signed.pkg"
```

### `Aerie.app` and its `.dmg`

Sign the app before putting it in the disk image. `--options runtime` enables the hardened runtime
that notarisation requires; `--timestamp` lets Apple verify the signature after the certificate
expires.

```bash
codesign --force --deep --options runtime --timestamp \
  --sign "Developer ID Application: <name> (<TEAMID>)" dist/macos/Aerie.app
codesign --verify --deep --strict --verbose=2 dist/macos/Aerie.app
spctl -a -vv --type execute dist/macos/Aerie.app

# Rebuild the disk image around the signed app (the same staging as build-app.sh).
staging="$(mktemp -d)"
cp -R dist/macos/Aerie.app "$staging/Aerie.app"
ln -s /Applications "$staging/Applications"
hdiutil create -volname "Aerie" -srcfolder "$staging" -ov -format UDZO \
  "dist/macos/aerie-desktop-${version}-signed.dmg"
rm -rf "$staging"
codesign --force --options runtime --timestamp \
  --sign "Developer ID Application: <name> (<TEAMID>)" \
  "dist/macos/aerie-desktop-${version}-signed.dmg"
xcrun notarytool submit "dist/macos/aerie-desktop-${version}-signed.dmg" \
  --keychain-profile aerie --wait
xcrun stapler staple "dist/macos/aerie-desktop-${version}-signed.dmg"
xcrun stapler validate "dist/macos/aerie-desktop-${version}-signed.dmg"
spctl --assess --type open --context context:primary-signature -v \
  "dist/macos/aerie-desktop-${version}-signed.dmg"
shasum -a 256 "dist/macos/aerie-desktop-${version}-signed.dmg" > \
  "dist/macos/aerie-desktop-${version}-signed.dmg.sha256"
```

The certificate, the notary profile, and the stapling step belong to the release pipeline in Phase
10. They are not in this repository, and they should not be. Neither path has been executed on the
Mac host because it has no Developer ID certificate; a verifier with the credentials must run and
record it before a release claims Gatekeeper acceptance.

## Open items

- No universal binary; the package and application bundle are built for the host architecture.
- No signature, no notarisation, no stapling. The package is unsigned, the application bundle is
  ad-hoc signed at best, and the checksum files are unsigned too.
- No upgrade or uninstall test. `pkgutil --forget com.ordinatude.aerie` is the
  only removal path for the receipts, and the data directory stays.
- The macOS desktop window has no native tray or notification integration yet; both remain
  Linux-only.
