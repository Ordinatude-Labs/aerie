# The Aerie mobile clients

Status: **iOS simulator built, run, and wired to a remote hub; Android debug APK built, not run.**
On 2026-12-21 on the macOS test host (macOS 27.3.1 arm64) with Xcode 27.3, XcodeGen 2.49.1, and the
iOS 27.3 simulator runtime, the iOS simulator build produced `Aerie.app` and launched it on an
iPhone 18 Pro simulator. The window's Settings → Hub card and remote chat path are wired to the
hub's OpenAI-compatible API. On 2026-12-22 on the same macOS test host, the Android debug build
produced `app-debug.apk` for arm64-v8a and x86_64; the APK was not installed or run. No signed
device `.app`/`.ipa`, release APK, or store submission exists yet.

The original Linux host had no Android SDK and no macOS. The checks that led to ADR 0031 were:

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
the phone window. Below 1024 logical pixels the bot and context columns fold away; below 600 the
toolbar sheds desktop-only controls and the action buttons become icon-only, and safe-area insets
keep the window clear of the phone's system UI. Every surface button is at least 44 pixels high.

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
- The address in the **Hub address** field of Settings → Hub, for example
  `https://hub.example.lan:8443`.
- An API key for that hub, issued with `aerie-hub apikey new`, pasted into the **API key** field.
- For a hub signed by a private CA or a self-signed certificate, its PEM certificate in **Private
  CA certificate (PEM, optional)**.

The mobile entry point (`crates/desktop/src/mobile.rs`) wires the shared window's callbacks to
`crates/desktop/src/remote.rs`, `crates/desktop/src/secret.rs`, and `crates/desktop/src/mobile_store.rs`.
It checks the connection with `GET /v1/models`, sends each chat turn to
`POST /v1/chat/completions` with the bearer key, and keeps the address and optional CA certificate in
`remote.json` (mode `0600`). On iOS the API key is stored in the Keychain as a generic password item
accessible only when unlocked on this device; a legacy plaintext `remote.json` key is migrated on
load. Builds without the Keychain bridge (Android until a Keystore bridge is built and run, and host
tests) use `remote.key` in the app data directory with mode `0600`.

The address parser accepts `https://host[:port]` or a bare host (HTTPS by default); plain `http://`
is accepted only for `localhost`, loopback IPs, and `[::1]` so a key does not cross the network in
the clear. `aerie_hub::http::exchange_with_roots` adds pasted private CA certificates beside the
public roots for that connection only; hostname and certificate checks still apply.

The phone keeps local conversations in `store.json` (mode `0600`): History lists them, Search
matches current and stored turns, Outline filters by user turn, and Export writes Markdown under
the app's `exports` directory. Text attachments come from the iOS document picker (up to 8 files,
64 KiB each) and are folded into the prompt as `<<<FILE name>>>` blocks; copy uses UIPasteboard.
Unsent prompts are queued in `store.json` when the hub is unreachable and sent in order after the
next successful connection. On iOS, LocalAuthentication prompts for Face ID or Touch ID before a
saved connection is used; a simulator or device without an enrolled biometric continues without a
prompt. The hub's OpenAI-compatible API is stateless per request, so each turn answers its own
user prompt.

Push notifications, the seven `device.*` capabilities, Android Keystore/biometric/picker bridges,
and store signing/listing remain open under ADR 0031.

The Android manifest sets `usesCleartextTraffic="true"` because a self-hosted hub on a local
network may speak HTTP. An operator who runs the hub with TLS should set it to `false`.

## Android

Code and configuration: `android/`, with `crates/desktop` for the native library.

### Toolchain

- Android SDK, platform 35 and build-tools 35.0.0. Set `ANDROID_HOME`.
- Android NDK, r27 or newer (27.0.12077973 was used). Set `ANDROID_NDK_ROOT`.
- JDK 17 (Temurin 17.0.21.1+2 was used). Set `JAVA_HOME`.
- Gradle 8.9 or newer, or the Gradle wrapper from Android Studio. AGP 8.7.3 requires Gradle 8.9
  or newer; Gradle 8.7 does not work.
- `cargo-ndk` 3.5 or newer (4.1.2 was used).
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
# cargo-ndk 4.1.2 exports ANDROID_PLATFORM=21, and the Slint Android backend refuses to configure
# when it finds no android-21 platform. Point it at the platform 35 android.jar instead.
export ANDROID_JAR="${ANDROID_HOME}/platforms/android-35/android.jar"
export ANDROID_BUILD_TOOLS_VERSION=35.0.0

# The cdylib for both ABIs, written where Gradle finds it.
#
# `--no-default-features` drops the `keystore` feature, which is on by default for the desktop and
# links D-Bus for the platform credential store. Android has no D-Bus, and the client has no hub
# whose master key it would unlock (ADR 0033).
cargo ndk -t arm64-v8a -t x86_64 \
  -o android/app/src/main/jniLibs \
  build --release -p aerie-desktop --no-default-features

cd android
gradle --no-daemon assembleDebug

adb install -r app/build/outputs/apk/debug/app-debug.apk
```

On a host with only platform 35, `cargo ndk` fails at
`i-slint-backend-android-activity-1.18.1/build.rs:34` with `No Android platforms found` unless
`ANDROID_JAR` names `platforms/android-35/android.jar` and `JAVA_HOME` is set.

`android/local.properties` is not committed. Gradle or Android Studio writes the SDK path there.

`cargo apk` is an alternative for the debug loop. It builds and installs in one command, and it
needs the same SDK, NDK, and targets.

### Verified debug APK build (2026-12-22)

On the macOS 27.3.1 arm64 test host with Rust 1.99.1 (targets `aarch64-linux-android` and
`x86_64-linux-android`), cargo-ndk 4.1.2, NDK 27.0.12077973, Temurin JDK 17.0.21.1+2, SDK platform
android-35, build-tools 35.0.0, Gradle 8.9, and AGP 8.7.3, with the toolchain under
`~/android-toolchain`:

- `cargo ndk -t arm64-v8a -t x86_64 -o android/app/src/main/jniLibs build --release -p
  aerie-desktop --no-default-features` first failed at
  `i-slint-backend-android-activity-1.18.1/build.rs:34` with `No Android platforms found` because
  cargo-ndk 4.1.2 exports `ANDROID_PLATFORM=21`. With
  `ANDROID_JAR=$ANDROID_HOME/platforms/android-35/android.jar`, `JAVA_HOME`, and
  `ANDROID_BUILD_TOOLS_VERSION=35.0.0`, it wrote
  `android/app/src/main/jniLibs/arm64-v8a/libaerie_desktop.so` (62,716,616 bytes, ELF aarch64) and
  `android/app/src/main/jniLibs/x86_64/libaerie_desktop.so` (61,022,392 bytes, ELF x86-64), with
  one dead-code warning for `Biometric::Ok` and `Biometric::Failed` in `crates/desktop/src/mobile.rs`.
- `gradle --no-daemon assembleDebug` reported `BUILD SUCCESSFUL` and wrote
  `android/app/build/outputs/apk/debug/app-debug.apk` (80,637,472 bytes, SHA-256
  `e1a7c31080277b8c67529ea11583fcb842049d78f5c7abb4bd6100cff2ae7d2d`). The APK is debug-signed
  (`CN=Android Debug`, signer certificate SHA-256
  `df502fe2a488e7deaf1bacb230a0a91867de40f59a3631f77dd1b4cc19e59468`), package `dev.aerie.client`,
  versionCode 1, versionName `0.0.0`, minSdk 26, targetSdk 35, `android.app.NativeActivity`,
  INTERNET permission, debuggable. The APK zip contains `lib/arm64-v8a/libaerie_desktop.so`
  (39,000,568 bytes), `lib/x86_64/libaerie_desktop.so` (41,603,560 bytes), `classes.dex` (1,068
  bytes), and the manifest (2,732 bytes).
- Not executed: `adb install`, any device or emulator install or launch, any hub connection,
  `assembleRelease`/R8, and release signing. The APK and native libraries are gitignored
  (`/android/app/build/`, `/android/app/src/main/jniLibs/`) and are not committed.

## iPhone

Code and configuration: `ios/`, with `crates/desktop` for the static library.

### Toolchain

- macOS 14 or newer, and Xcode 16 or newer with the iOS 17 SDK or newer (verified with Xcode 27.3
  and the iOS 27.3 SDK/simulator runtime on macOS 27.3.1).
- `xcodegen` (2.49.1 was used), to turn `ios/project.yml` into `ios/Aerie.xcodeproj`.
- Rust targets `aarch64-apple-ios` (device), `aarch64-apple-ios-sim`, and `x86_64-apple-ios`.
- The `slint` crate builds with `backend-winit` and `renderer-skia` on this target. Slint 1.18 has
  no iOS entry point of its own: the winit backend starts UIKit, and it renders with Skia. The
  software renderer is not available on iOS in this version.
- The Skia build needs its own tools. `skia-bindings` uses a prebuilt binary when one matches, and
  otherwise builds Skia with clang, python3, and ninja.
- A fresh Xcode needs the license accepted (`sudo xcodebuild -license accept`) and simulator
  runtime installed (`sudo xcodebuild -downloadPlatform iOS`) before `xcodebuild` and `simctl`
  have a device to target.

### Commands

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
# rust-toolchain.toml pins 1.99.1; run xcodegen/cargo inside the repository so that toolchain is
# used, and install the iOS targets on it as well when needed:
rustup target add --toolchain 1.99.1-aarch64-apple-darwin aarch64-apple-ios aarch64-apple-ios-sim

# `--no-default-features` drops the desktop's `keystore` feature: it links D-Bus for the platform
# credential store, which iOS does not have (ADR 0033).
cargo build --release --target aarch64-apple-ios -p aerie-desktop --no-default-features

cd ios
xcodegen generate
xcodebuild -project Aerie.xcodeproj -scheme Aerie \
  -sdk iphoneos -configuration Release \
  -derivedDataPath build

# The simulator links the simulator library on the host architecture.
cargo build --release --target aarch64-apple-ios-sim -p aerie-desktop --no-default-features
xcodebuild -project Aerie.xcodeproj -scheme Aerie \
  -configuration Release \
  -destination 'platform=iOS Simulator,name=iPhone 18 Pro' \
  -derivedDataPath build CODE_SIGNING_ALLOWED=YES build
xcrun simctl boot 'iPhone 18 Pro'
xcrun simctl install booted build/Build/Products/Release-iphonesimulator/Aerie.app
xcrun simctl launch booted dev.aerie.client
```

`project.yml` names the device path `target/aarch64-apple-ios/release`, and the simulator paths
`target/aarch64-apple-ios-sim/release` and `target/x86_64-apple-ios/release`, which is where Cargo
writes `libaerie_desktop.a` for each target. `ONLY_ACTIVE_ARCH` is true so the simulator build uses
the single host-architecture library the command above produces. `PRODUCT_NAME`,
`MARKETING_VERSION`, and `CURRENT_PROJECT_VERSION` feed the values in `Aerie/Info.plist`.
`Aerie/Aerie.entitlements` carries the Keychain access group; the simulator build signs ad-hoc
with it (`CODE_SIGN_IDENTITY[sdk=iphonesimulator*]: "-"`), while a device build needs a team's
signing identity and provisioning profile.

`ios/Aerie/Info.plist` names `SlintWindowSceneDelegate` in `UIApplicationSceneManifest`. UIKit
reads the manifest before any code runs. A delegate installed later is too late, and iOS 27 aborts
an application that connects a scene without adopting the scene lifecycle.

`ios/Aerie/App.swift` calls `aerie_ios_main()` from a `@main` `main()`. The call must come before
UIKit starts, because the window's event loop calls `UIApplicationMain` itself.

The simulator link succeeded on Xcode 27.3 with these flags. A device build using the `iphoneos`
SDK and `target/aarch64-apple-ios/release/libaerie_desktop.a` has not been attempted.

### Verified on the simulator (2026-12-21)

On `Ryans-Mac-mini.local` (macOS 27.3.1 arm64, Xcode 27.3, iOS 27.3 Simulator runtime 24C64,
Rust 1.99.1 pinned by `rust-toolchain.toml`):

- `rustc` and `cargo` built `target/aarch64-apple-ios-sim/release/libaerie_desktop.a` (151 MB,
  arm64 archive) with `cargo build --release --target aarch64-apple-ios-sim -p aerie-desktop
  --no-default-features`. The first attempt failed because 175 desktop-only items in
  `crates/desktop/src/lib.rs` lacked the mobile `cfg` gate; all are gated now.
- `xcodegen generate` produced `ios/Aerie.xcodeproj`. `xcodebuild -project Aerie.xcodeproj
  -scheme Aerie -configuration Release -destination 'platform=iOS Simulator,name=iPhone 18 Pro'
  -derivedDataPath build CODE_SIGNING_ALLOWED=NO build` succeeded and produced
  `ios/build/Build/Products/Release-iphonesimulator/Aerie.app` (Mach-O arm64).
- The app installed and launched as `dev.aerie.client` on iPhone 18 Pro simulator
  `8D476F1B-6D86-4236-9E19-FAB81AD9FFC9`; `launchctl list` showed the running process and no crash
  appeared in the simulator log. Vision OCR of the simulator screenshot showed the compact header,
  search/outline row, empty-state card, composer (`Auto`, `Ask`, send), and footer all inside the
  phone safe area with no clipped text.
- The fixes found by the run: mobile compile gating in `lib.rs`; `PRODUCT_NAME`, version settings,
  and `ONLY_ACTIVE_ARCH` in `project.yml`; a mobile timer that follows the platform window's
  logical size; compact toolbar/composer widths; and safe-area padding in `app.slint`.

### Remote hub wiring verified (2026-12-21)

On commit `35baab4` the simulator library and `Aerie.app` rebuilt with the same commands and
installed on the booted iPhone 18 Pro simulator.

- With no saved `remote.json`, OCR of the simulator screenshot showed the Hub settings card:
  `Hub`, `Remote hub`, `Hub address`, `API key`, `Save and connect`, and the status `No hub
  configured`.
- With `remote.json` holding `{"address":"http://127.0.0.1:18888","api_key":"test-key"}` (mode
  `0600`) and a loopback HTTP mock hub, relaunching restored the connection: OCR showed
  `Connected to a remote hub`, `Remote hub • http://127.0.0.1:18888`, and `Connected •
  http://127.0.0.1:18888`. The mock logged `GET /v1/models` with `Authorization: Bearer test-key`.
  The mock was stopped and the test `remote.json` removed afterwards.
- This run exercised the saved-connection restore and the models check. Sending a chat turn through
  the simulator UI was not automated; the `POST /v1/chat/completions` path is covered by the
  loopback mock test in `crates/desktop/src/remote.rs`.
- Commit `e379073` (retry and copy wording changes) rebuilt the simulator library and `Aerie.app`
  again and relaunched it on the simulator with no `remote.json`; the Hub settings card was still
  shown with `No hub configured`.

### Keychain, private-CA TLS, and local store verified (2026-12-22)

On commit `4809c05` on the same Mac and iPhone 18 Pro simulator:

- `xcodegen generate` and `xcodebuild ... CODE_SIGNING_ALLOWED=YES build` signed the simulator app
  ad-hoc with the `keychain-access-groups` entitlement from `ios/Aerie/Aerie.entitlements`
  (simulated values `application-identifier = FAKETEAMID.dev.aerie.client` and the same keychain
  access group). Without the entitlement, `SecItemAdd` failed with status `-34018`.
- `nm -gU` on `Aerie.app/Aerie` showed exported Swift symbols `_aerie_ios_biometric_unlock`,
  `_aerie_ios_copy_text`, and `_aerie_ios_pick_file` for the runtime lookup bridge.
- A legacy `remote.json` holding `{"address":"http://127.0.0.1:18888","api_key":"test-key"}` was
  read at launch; the mock logged `GET /v1/models` with `Authorization: Bearer test-key`, and the
  file was rewritten without `api_key` leaving only `remote.json` (mode `0600`) and no `remote.key`
  in the data directory. A terminate/relaunch logged a second `GET /v1/models` with the same key
  from the Keychain. The connected screenshot showed `Connected to a remote hub` and `Remote hub ·
  http://127.0.0.1:18888`.
- A self-signed certificate for `127.0.0.1` was pasted into `ca_pem` with
  `{"address":"https://127.0.0.1:18889"}` and **no** `api_key`. On launch the app used the
  Keychain key to connect over TLS 1.3 to the self-signed mock (`GET /v1/models` with `Authorization:
  Bearer test-key`), and the screenshot showed `Connected · https://127.0.0.1:18889`.
- The Hub settings screenshot on the previous runtime pass showed the Private CA certificate field,
  Reconnect button, and Connection text mentioning Keychain. The simulator has no enrolled
  biometric, so Face ID/Touch ID and the document picker interaction still need a physical-device
  check; the biometric/picker/clipboard code compiles and its symbols are exported.
- Host tests cover the local store, search, export, attachments, offline queue, Keychain-adjacent
  config migration, and `exchange_with_roots` against a real loopback TLS server (3 hub HTTP tests
  passed, including a `rcgen` self-signed handshake; 13 remote/store/secret tests passed).

## What has not happened

- The debug APK was built on the macOS test host, but it was not installed or run. No release APK,
  `assembleRelease`/R8 run, or release signing exists.
- No signed device `.app` or `.ipa` was built; the simulator `.app` was built and run. No signing
  identity or provisioning profile exists.
- The remote-hub wiring is built in both mobile entry points, but it has been exercised in the iOS
  simulator only; Android has no device or emulator run, and no real device has run against a hub.
  Android's key is still the mode-`0600` fallback file, not Android Keystore.
- No store submission exists, and the mobile capabilities in ADR 0031 are not built: certificate
  pinning, Android Keystore tokens, device capabilities, consent screens, push, and
  rooted/jailbroken-device policy. Biometrics and the document picker compile in the simulator but
  need a real device check for Face ID/Touch ID and a picker run.

Do not call either client done until a host builds the device artefact, runs it against a hub, and
records the result. ADR 0031 holds the decision and the reason.

## A phone-width preview without a phone

The layout chooses its shape from the window width, so the desktop build can show the phone shape
at 400 by 840 logical pixels:

```sh
AERIE_UI_PREVIEW=phone cargo run -p aerie-desktop
```

This was run on a Linux host with X11, and the window measured 800 by 1680 physical pixels at a
scale factor of 2. That is the phone layout in a window. It is not a phone.
