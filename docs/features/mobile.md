# Mobile

Status: the shared iOS window builds and runs in the iOS simulator and is wired as a remote client
of another machine's hub; the Android debug APK is built on the macOS test host and has not been
installed or run. See
[`installer/mobile/README.md`](../../installer/mobile/README.md) for the build and simulator
evidence and the remaining work under
[ADR 0031](../decisions/0031-mobile-clients-are-unverified.md).

Android build evidence (2026-12-22, macOS 27.3.1 arm64 test host): Rust 1.99.1 with targets
`aarch64-linux-android` and `x86_64-linux-android`, cargo-ndk 4.1.2, NDK 27.0.12077973, Temurin
JDK 17.0.21.1+2, SDK platform android-35, build-tools 35.0.0, Gradle 8.9, and AGP 8.7.3 built
`libaerie_desktop.so` for arm64-v8a and x86_64 and a debug APK, `dev.aerie.client` version 0.0.0
(versionCode 1), at `android/app/build/outputs/apk/debug/app-debug.apk` (80,637,472 bytes, SHA-256
`e1a7c31080277b8c67529ea11583fcb842049d78f5c7abb4bd6100cff2ae7d2d`). The APK is debug-signed and is
not committed. The first `cargo ndk` command failed with `No Android platforms found` because
cargo-ndk 4.1.2 exported `ANDROID_PLATFORM=21`; setting `ANDROID_JAR` to the platform-35
`android.jar` and `JAVA_HOME` fixed it. Not executed: `adb install`, any device or emulator install
or launch, any hub connection from Android, `assembleRelease` with R8, release signing, and store
submission. A built APK is not a run.

The supported way to use Aerie from a phone is the hub's own web page in the phone browser. Open the
hub address, sign in with the hub API key, and use `/chat`. The hub serves the page, so the phone
needs no store, no install, and no second token. A phone performs no device action.

The native mobile client in `crates/desktop` is a remote client. A phone cannot host a hub, so
Settings → Hub takes the hub's address, an `aer_` API key, and an optional private-CA certificate
(PEM), checks them with `GET /v1/models`, and sends chat turns to `POST /v1/chat/completions` with
the bearer key. A remote address must use HTTPS; plain HTTP is allowed only on loopback for local
testing. On iOS the key is held in the Keychain (`kSecClassGenericPassword`, accessible when
unlocked on this device only); `remote.json` holds only the address and optional CA PEM, mode
`0600`. A legacy plaintext `api_key` in `remote.json` is migrated into the Keychain on load. Builds
without a Keychain bridge (Android until its Keystore bridge is built and run, and Linux tests) use
`remote.key` in the app data directory with mode `0600`.

On iOS, LocalAuthentication prompts for Face ID or Touch ID before a saved connection is used;
when the device or simulator has no enrolled biometric the client continues without a prompt. The
UI has no separate biometric toggle yet.

The phone keeps local conversations in `store.json` (mode `0600`): History lists them, Search
matches current and stored turns, Outline filters by user turn, Export writes Markdown under the
app's `exports` directory, and the composer attaches text files from the iOS document picker
(bounded to 8 files and 64 KiB each, folded as `<<<FILE name>>>` blocks). Clipboard copy uses
UIPasteboard on iOS. Prompt turns are queued in `store.json` when the hub is unreachable and are
sent in order after the next successful connection. The hub's OpenAI-compatible API is stateless
per request, so each turn is answered from its own user prompt; the local list is the phone's
history, not the hub's stored conversation list.

A private-CA or self-signed server certificate is trusted by pasting its PEM certificate in Settings
→ Hub. `aerie_hub::http::exchange_with_roots` adds those certificates beside the public roots for
that connection only; hostname and certificate validation still apply. Several certificates may
be pasted as a chain.

Push notifications and the seven `device.*` capabilities from the plan are not built: they need
APNs credentials and a signed device app, hub device-token registration and a push rule channel,
phone-as-machine enrollment, policy and consent UI, and native Android/iOS implementations. The
Apple host here has no signing identity or physical device.

What a phone does not get in this version:

- No push notification. Email, Slack, Teams, and webhook remain the network channels, and each is a
  per-rule destination with the fixed payload from
  [ADR 0017](../decisions/0017-notification-transports.md).
- No native device capability. The seven `device.*` names in the plan still do not exist in the
  tree.
- No screenshot protection, encrypted offline database, or store listing, and no logout wipe. The
  browser page holds no cache, so its key lives in memory for the page load and is gone when the
  tab closes. On iOS the native key lives in the Keychain; on Android the fallback key file still
  has mode `0600` until a Keystore bridge is built and run.
- No push notification, device capability, or consent screen. Biometrics gates connection use on
  iOS but has no setting to disable it, and has not been exercised on a physical device.
- No Android implementation yet of the iOS Keychain, LocalAuthentication, document picker, or
  clipboard bridges; those builds use the fallback/refusal paths.

Parent: [docs/README.md](../README.md).

## Design source

The design of the track stays in the plan for a host that reopens it:

- [7.31 Mobile apps (Android and iOS)](../plan/implementation-plan.md#731-mobile-apps-android-and-ios)
- [Phase 11: Mobile apps (optional track)](../plan/implementation-plan.md#phase-11-mobile-apps-optional-track)
