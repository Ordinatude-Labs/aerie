# macOS package

Status: deferred to the next version. There is no Mac to test on, so the scripts in `installer/macos/` are written and have never run, and nothing in this version claims they work. The `macOS package` workflow is the first test, and it needs a machine with `pkgbuild` to mean anything. Until then this directory is source that has never been compiled into a package.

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

## Sign and notarise it

An unsigned `.pkg` on macOS 10.15 or later is refused by Gatekeeper for a normal
user, and an unnotarised one that is downloaded is quarantined.

```bash
productsign --sign "Developer ID Installer: <name> (<team>)" \
  dist/macos/aerie-<version>.pkg dist/macos/aerie-<version>-signed.pkg
xcrun notarytool submit dist/macos/aerie-<version>-signed.pkg \
  --keychain-profile aerie --wait
xcrun stapler staple dist/macos/aerie-<version>-signed.pkg
```

The certificate, the notary profile, and the stapling step belong to the release
pipeline in Phase 10. They are not in this repository, and they should not be.

## Open items

- The scripts have never run. The first dispatched workflow will find the
  mistakes, and the plan says so rather than calling this done.
- No universal binary.
- No signature, no notarisation, no stapling.
- The service user is created with `dscl` and `PrimaryGroupID 20` (`staff`). A
  dedicated group would be tidier; `dscl` group creation adds a second failure
  mode for no security gain here.
- No upgrade or uninstall test. `pkgutil --forget com.ordinatude.aerie` is the
  only removal path for the receipts, and the data directory stays.
