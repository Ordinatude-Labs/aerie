# 0031: The mobile clients exist as code and build configuration, and no artefact has been produced or run

Status: accepted. Answers the question [ADR 0029](0029-mobile-track-dropped.md) left open when
[ADR 0030](0030-native-desktop-app.md) reopened it.

**Update 2026-12-21:** On `Ryans-Mac-mini.local` (macOS 27.3.1 arm64, Xcode 27.3, iOS 27.3
simulator runtime) the iOS simulator build was produced and run: the Rust `aarch64-apple-ios-sim`
static library built, XcodeGen generated the project, `xcodebuild` reported `BUILD SUCCEEDED`, and
the app installed and launched on an iPhone 18 Pro simulator with the compact layout fitting the
screen and safe areas. The mobile window is now wired as a remote client: Settings → Hub saves a
remote hub address and API key (iOS Keychain; `remote.json` keeps the address and optional CA PEM
at mode `0600`), checks `GET /v1/models`, and sends turns to `POST /v1/chat/completions` with the
bearer key (plain HTTP is refused outside loopback). The simulator build verified legacy key
migration into the Keychain, Keychain restore after relaunch, private-CA self-signed TLS 1.3, and
the local store's history/search/export/attachments/offline queue logic; LocalAuthentication
biometrics compiles but needs a physical-device check. This supersedes the "no `.app` or simulator
build was produced or run" sentence for the iOS simulator only: Android, signed device builds,
store packaging, Android Keystore, push, the seven `device.*` capabilities, and the other mobile
capabilities below remain as this record describes. ADR 0031's rule still applies: a client is not
done until it is built, run against a hub, and recorded.

**Update 2026-12-22:** On the macOS 27.3.1 arm64 test host (Rust 1.99.1 with targets
`aarch64-linux-android` and `x86_64-linux-android`, cargo-ndk 4.1.2, NDK 27.0.12077973, Temurin
JDK 17.0.21.1+2, SDK platform android-35, build-tools 35.0.0, Gradle 8.9, AGP 8.7.3) a debug APK of
`dev.aerie.client` was built. `cargo ndk -t arm64-v8a -t x86_64 -o android/app/src/main/jniLibs
build --release -p aerie-desktop --no-default-features` produced
`libaerie_desktop.so` for arm64-v8a and x86_64, and `gradle --no-daemon assembleDebug` reported
`BUILD SUCCESSFUL` and wrote `android/app/build/outputs/apk/debug/app-debug.apk` (80,637,472 bytes,
SHA-256 `e1a7c31080277b8c67529ea11583fcb842049d78f5c7abb4bd6100cff2ae7d2d`), debug-signed. The APK and
the native libraries are ignored by git and are not committed. The first `cargo ndk` command failed
at `i-slint-backend-android-activity-1.18.1/build.rs:34` with `No Android platforms found` because
cargo-ndk 4.1.2 exports `ANDROID_PLATFORM=21`; setting
`ANDROID_JAR=$ANDROID_HOME/platforms/android-35/android.jar` and `JAVA_HOME` made it succeed. This
supersedes the "no APK" sentence for the debug build only: the APK has not been installed or run on
a device or emulator, no hub connection was attempted from Android, and `assembleRelease`/R8,
release signing, store packaging, Android Keystore, push, the seven `device.*` capabilities, and the
other mobile capabilities below remain as this record describes. ADR 0031's rule still applies: a
client is not done until it is built, run against a hub, and recorded.

Parent: [docs/README.md](../README.md).

## Context

The owner requires a client for Windows, Linux (`.deb`, `.rpm`, AppImage), Android, and iPhone.
[ADR 0029](0029-mobile-track-dropped.md) dropped the mobile track because a mobile client then meant
a second application: a Capacitor shell over the Vue chat pages, with native plugins for push,
biometrics, and secure storage. No host here has the Android SDK or macOS, so that track could
never be built, and the record said so.

[ADR 0030](0030-native-desktop-app.md) changed the cost of the question. The desktop application is
one Slint source, and Slint targets Android and iOS from that same source. A mobile client is now a
packaging job over an interface that already exists, not an interface that has to be written twice.
So the record that dropped the track no longer describes the situation it was written for.

The toolchain situation has not changed. Checked on 2026-11-06, on Linux, in
`/home/rmarrs/code/aerie-wt/mobile`:

```
$ command -v sdkmanager adb ndk-build aapt2   -> nothing
$ command -v gradle javac                     -> nothing
$ command -v xcodebuild xcrun xcodegen        -> nothing
$ rustup target list --installed              -> x86_64-unknown-linux-gnu
$ uname -s                                    -> Linux
```

The Windows route was checked at the same time, because it is the third client this record's
reader will ask about:

```
$ command -v x86_64-w64-mingw32-gcc            -> nothing (binutils for the target is installed)
$ rustup target add x86_64-pc-windows-gnu      -> installed the standard library
$ cargo build --target x86_64-pc-windows-gnu   -> error: linker `x86_64-w64-mingw32-gcc` not found
$ RUSTFLAGS="-C linker=rust-lld -C link-self-contained=yes" \
    cargo build --target x86_64-pc-windows-gnu -> lld: unable to find library -lkernel32, -lmsvcrt,
                                                   -lmingwex, -lmingw32, -lgcc …
$ command -v makensis                          -> nothing
$ wine --version                               -> wine-9.0 (usable; there is no Windows binary to run)
$ docker info                                  -> permission denied on the socket
```

Rust ships only `crt2.o` and `dllcrt2.o` for the GNU Windows target. The import libraries and the
GCC runtime are in `gcc-mingw-w64-x86-64`, which is a system package, so this host cannot link a
Windows executable. The container route in `installer/windows/Dockerfile` is correct and needs the
Docker socket, which this account cannot open.

## Decision

**The mobile clients are in scope as code and build configuration, and they are unverified.** The
record says exactly what exists and what does not:

- `crates/desktop/ui/app.slint` draws both shapes from one source. Below 600 logical pixels the
  surface row becomes a bottom bar, the padding and the type shrink, and the hub address field
  appears. Every surface button is at least 48 pixels high, and no element carries a fixed width.
- `crates/desktop/src/lib.rs` exports `android_main` for Android and `aerie_ios_main` for iOS, and
  the same `run` that the desktop binary calls.
- `crates/desktop/Cargo.toml` names a Slint backend per target. Both mobile backends in Slint 1.18
  render with Skia, so the mobile targets select `renderer-skia` and not the software renderer.
- `android/` is a Gradle project whose activity is `android.app.NativeActivity` over
  `libaerie_desktop.so`. `ios/project.yml` is the XcodeGen description of the iOS application,
  with the bridging header, the `@main` Swift `main`, and the `UIApplicationSceneManifest` that
  names Slint's scene delegate.
- `installer/mobile/README.md` holds the toolchain each target needs, the commands, and the list of
  what has not happened.

**No APK, `.app`, or `.ipa` has been produced or run.** That is a fact about this host, not a
statement about the code. No store submission may claim otherwise.

**A phone is a remote client.** A phone cannot host a hub, so the mobile application needs the
address of one it can reach. The Status surface takes that address. This is why the address field
exists in the compact layout and not in the desktop one.

**A phone-width preview replaces a phone for the layout question.** `AERIE_UI_PREVIEW=phone` opens
the desktop binary at 400 by 840 logical pixels. That previews the layout. It does not test touch,
the platform backend, or Skia.

## Consequences

- **The shared UI is what makes this cheap, and it is also the limit of the claim.** One file and
  two packagings are a small amount of work. The claim stops at the toolchain, because neither
  packaging has been executed.
- **The workspace dependency set grows.** `crates/desktop` now names `slint` per target, so the
  lockfile carries the Android backend, the winit backend, and the Skia renderer. A Linux build
  resolves them and does not compile them. This is the cost of one manifest instead of three
  crates.
- **The iOS link is the least certain part.** Slint 1.18 has no iOS entry point of its own; the
  winit backend starts UIKit and renders with Skia. The framework list in `ios/project.yml` is a
  minimum that nothing has linked, and the simulator needs a second library path that the
  description does not have yet.
- **A verifier must do this before a store submission**, on a host with the SDKs:
  1. Build the APK and the iOS application, install each on a device or emulator, and open all
     five surfaces.
  2. Run each client against a hub on another machine over the network, and confirm that the
     address field is enough to connect.
  3. Run the phone layout at 320, 400, and 430 logical pixels wide, and confirm each touch target
     is at least 44 pixels.
  4. Sign both applications, write the privacy declarations each store requires, and check what the
     network security settings allow. The Android manifest currently permits cleartext.
  5. Record the result. Until then the status is "configured, not executed".
- **ADR 0029 stays in the record.** Its decision was right for the application it described. This
  record answers the question that decision deferred, and it does not rewrite it.

## Alternatives considered

- **Write a mobile interface separately, in the platform's own toolkit.** Rejected: it is the work
  ADR 0029 refused, and the shared Slint source makes it unnecessary for five surfaces of this
  size.
- **Keep the Capacitor plan from Phase 11.** Rejected for the reason ADR 0030 rejected a
  webview: it puts a browser engine in the trust boundary. It also needs a second UI source.
- **Claim the mobile builds work because the code compiles for the desktop.** Rejected: this is the
  mistake ADR 0024 made with a different platform. A target that was never built is unverified,
  whatever the source looks like.
- **Publish the APK from a container.** Rejected for now: the Docker socket is not readable by this
  account, and an Android build image would still need the NDK and the Skia build. It is a
  reasonable next attempt on a host that has them.

## References

- [ADR 0029](0029-mobile-track-dropped.md), reopened by [ADR 0030](0030-native-desktop-app.md)
- [ADR 0030](0030-native-desktop-app.md), the native desktop application and the shared UI
- `crates/desktop/ui/app.slint`, `crates/desktop/src/lib.rs`, `crates/desktop/Cargo.toml`
- `android/`, `ios/`, and `installer/mobile/README.md`
- Phase 11 in [phases.md](../plan/phases.md), and plan §7.49.214 for the story
