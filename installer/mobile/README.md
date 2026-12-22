# The Aerie mobile clients

Status: **configured, not executed.** This page describes two build configurations. No APK and no
`.app` or `.ipa` exists, and neither application has been run.

The reason is the host. It has Linux, no Android SDK, and no macOS. The checks that follow were run
on the host that wrote this page:

```
$ command -v sdkmanager adb ndk-build aapt2   -> nothing
$ command -v gradle javac                     -> nothing
$ command -v xcodebuild xcrun xcodegen        -> nothing
$ rustup target list --installed              -> x86_64-unknown-linux-gnu
$ uname -s                                    -> Linux
```

A configuration that no one can execute is a claim. This page keeps the claim small: it says what
each target needs, what to run, and what has not happened.

## One interface, two packagings

The five surfaces live in `crates/desktop/ui/app.slint`. The same file draws the desktop window and
the phone window. Below 600 logical pixels the header's row of surfaces becomes a bottom bar, the
padding and the type shrink, and a hub address field appears. Every surface button is at least
48 pixels high, and no element has a fixed width.

`crates/desktop/src/lib.rs` holds the window and the entry points:

| Platform | Symbol | How the platform finds it |
|---|---|---|
| Desktop | `main` | the `aerie-desktop` binary |
| Android | `android_main` | `android.app.NativeActivity` loads `libaerie_desktop.so`; the `android-activity` crate looks the symbol up by name |
| iOS | `aerie_ios_main` | the Swift `main` calls it through the bridging header |

## What a phone needs at run time

A phone cannot host the hub. The desktop application starts a hub on loopback, and a phone has no
loopback that reaches another machine. So the mobile client is a **remote client**, and it needs a
hub address that a person types into the window:

- A hub on another machine, with a listener the phone can reach. The hub refuses a non-loopback
  bind without an explicit flag and without TLS, so an operator must start it that way.
- The address in the field on the Status surface, for example `https://hub.example.lan:8443`.
- An API key for that hub, once the client stores one.

The Android manifest sets `usesCleartextTraffic="true"` because a self-hosted hub on a local
network may speak HTTP. An operator who runs the hub with TLS should set it to `false`.

## Android

Code and configuration: `android/`, with `crates/desktop` for the native library.

### Toolchain

- Android SDK, platform 35 and build tools. Set `ANDROID_HOME`.
- Android NDK, r27 or newer. Set `ANDROID_NDK_ROOT`.
- JDK 17. Set `JAVA_HOME`.
- Gradle 8.7 or newer, or the Gradle wrapper from Android Studio.
- `cargo-ndk` 3.5 or newer.
- Rust targets `aarch64-linux-android` and `x86_64-linux-android`.
- The `slint` crate builds with `backend-android-activity-06`. That backend renders with Skia, so
  the Skia build runs during the first compile and it is slow.

### Commands

```sh
rustup target add aarch64-linux-android x86_64-linux-android
cargo install cargo-ndk

export ANDROID_HOME="${HOME}/Android/Sdk"
export ANDROID_NDK_ROOT="${ANDROID_HOME}/ndk/27.0.12077973"
export JAVA_HOME=/usr/lib/jvm/java-17-openjdk-amd64

# The cdylib for both ABIs, written where Gradle finds it.
#
# `--no-default-features` drops the `keystore` feature, which is on by default for the desktop and
# links D-Bus for the platform credential store. Android has no D-Bus, and the client has no hub
# whose master key it would unlock (ADR 0033).
cargo ndk -t arm64-v8a -t x86_64 \
  -o android/app/src/main/jniLibs \
  build --release -p aerie-desktop --no-default-features

cd android
gradle assembleDebug

adb install -r app/build/outputs/apk/debug/app-debug.apk
```

`android/local.properties` is not committed. Gradle or Android Studio writes the SDK path there.

`cargo apk` is an alternative for the debug loop. It builds and installs in one command, and it
needs the same SDK, NDK, and targets.

## iPhone

Code and configuration: `ios/`, with `crates/desktop` for the static library.

### Toolchain

- macOS 14 or newer, and Xcode 16 or newer with the iOS 17 SDK or newer.
- `xcodegen`, to turn `ios/project.yml` into `ios/Aerie.xcodeproj`.
- Rust targets `aarch64-apple-ios` (device) and `aarch64-apple-ios-sim` (simulator).
- The `slint` crate builds with `backend-winit` and `renderer-skia` on this target. Slint 1.18 has
  no iOS entry point of its own: the winit backend starts UIKit, and it renders with Skia. The
  software renderer is not available on iOS in this version.
- The Skia build needs its own tools. `skia-bindings` uses a prebuilt binary when one matches, and
  otherwise builds Skia with clang, python3, and ninja.

### Commands

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim

# `--no-default-features` drops the desktop's `keystore` feature: it links D-Bus for the platform
# credential store, which iOS does not have (ADR 0033).
cargo build --release --target aarch64-apple-ios -p aerie-desktop --no-default-features

cd ios
xcodegen generate
xcodebuild -project Aerie.xcodeproj -scheme Aerie \
  -sdk iphoneos -configuration Release \
  -derivedDataPath build

# The simulator, which links the simulator library instead.
cargo build --release --target aarch64-apple-ios-sim -p aerie-desktop --no-default-features
xcodebuild -project Aerie.xcodeproj -scheme Aerie \
  -sdk iphonesimulator -configuration Release
```

`project.yml` names the device path `target/aarch64-apple-ios/release`, and the simulator paths
`target/aarch64-apple-ios-sim/release` and `target/x86_64-apple-ios/release`, which is where Cargo
writes `libaerie_desktop.a` for each target. Both libraries still need to be built before Xcode
links an application.

`ios/Aerie/Info.plist` names `SlintWindowSceneDelegate` in `UIApplicationSceneManifest`. UIKit
reads the manifest before any code runs. A delegate installed later is too late, and iOS 27 aborts
an application that connects a scene without adopting the scene lifecycle.

`ios/Aerie/App.swift` calls `aerie_ios_main()` from a `@main` `main()`. The call must come before
UIKit starts, because the window's event loop calls `UIApplicationMain` itself.

The link flags in `project.yml` are a minimum. Nothing has linked them, and the Skia build may name
more frameworks.

## What has not happened

- No APK was built, signed, installed, or run.
- No `.app`, `.ipa`, or simulator build was produced.
- The Gradle files, the Xcode project description, the manifest, and the plist have never been
  read by their tools.
- No store submission, no signing identity, and no provisioning profile exists.

Do not call either client done until a host with the toolchain builds the artefact, runs it against
a hub, and records the result. ADR 0031 holds the decision and the reason.

## A phone-width preview without a phone

The layout chooses its shape from the window width, so the desktop build can show the phone shape
at 400 by 840 logical pixels:

```sh
AERIE_UI_PREVIEW=phone cargo run -p aerie-desktop
```

This was run on a Linux host with X11, and the window measured 800 by 1680 physical pixels at a
scale factor of 2. That is the phone layout in a window. It is not a phone.
