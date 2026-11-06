# 0029: The mobile track is dropped for this version because no host here can build a client

Status: reopened by [ADR 0030](0030-native-desktop-app.md). The shared-UI option it did not have now exists; whether the artefacts can be built from this host is a separate question.

Parent: [docs/README.md](../README.md).

## Context

Phase 11 is an optional track. It names a Capacitor app over the existing Vue chat components, with
native plugins for device actions, push, biometrics, and secure storage; Android 10+ and iOS 16+
packaging, signing, and store metadata; certificate pinning with a signed rotation window; a session
token in Keystore or Keychain; seven `device.*` capabilities with a consent UI; a troubleshooting
flow; push with an event id and a deep link only; an offline queue and reconnect; screenshot
protection; an encrypted cache and a logout wipe; rooted or jailbroken detection; and a single-column
accessible UI.

Its done-when has two arms: build the track against its §12 gates, or record in the plan that it is
dropped and why. This record takes the second arm and checks it against the tree.

On 2026-11-06 the worktree answered as follows.

- **There is no mobile dependency.** `grep -inE 'capacitor|cordova' ui/package.json` prints nothing
  and exits 1, and the same command on `ui/pnpm-lock.yaml` exits 1. Before this record, the word
  `capacitor` appeared in one file in the tree: `docs/plan/implementation-plan.md`.
- **There is no mobile project.** `find . -maxdepth 3 \( -name android -o -name ios -o -name
  'capacitor.config.*' -o -name mobile \)` prints nothing. There is no `android/`, no `ios/`, no
  `capacitor.config.*`, and no `crates/mobile`.
- **The Android toolchain does not exist.** `command -v sdkmanager`, `adb`, `gradle`, and `javac`
  each print nothing. `java` exists at `/usr/bin/java`, but a JDK needs `javac`. No `ANDROID_HOME`,
  `ANDROID_SDK_ROOT`, or `JAVA_HOME` variable is set, and `~/Android`, `/usr/lib/android-sdk`, and
  `/opt/android*` do not exist.
- **The iOS toolchain does not exist.** `command -v xcodebuild`, `xcrun`, and `pod` each print
  nothing. This host is Linux, so no iOS build can run here at all.
- **The Rust targets do not exist either.** `rustup target list --installed` prints one line,
  `x86_64-unknown-linux-gnu`. Neither `aarch64-linux-android` nor any Apple target is installed.
- **The device capabilities do not exist.** `grep -rn '"device\.' crates/` exits 1, and
  `grep -rn 'device\.info' --include=*.rs crates/` exits 1. Before this record, the seven names
  occurred only in plan §7.31 and §12. `crates/policy/src/capability.rs` holds the capability set,
  and its 20 names include `ui.screenshot` and `ui.audio_capture`, and no device capability.
- **There is no push transport.** `crates/store/src/notification_channels.rs` refuses `push` by name
  with "a push channel needs a device, which is Phase 11", and it refuses `desktop` with the reason
  from [ADR 0024](0024-desktop-app-out-of-scope.md). There is no device-token table, no push sender,
  and no APNs or FCM credential.
- **A web page already exists and the hub serves it.** `crates/hub/src/api.rs` serves the built UI
  when `--ui-dir` is set and falls back to `index.html` for a client route. `ui/index.html` declares
  `width=device-width, initial-scale=1`. Every view is one `VContainer` column, and
  `ui/src/views/ChatView.vue` is a message list with a prompt field that holds the hub API key in
  memory for the page load. A phone browser can open that page today.
- **The page claims no more than it is.** `grep -rn '@media\|safe-area\|manifest.webmanifest\|
  serviceWorker' ui/src ui/index.html` exits 1. There is no media query, no safe-area inset, no web
  app manifest, and no service worker. The one browser test sets a viewport of 1280 by 1024, so no
  test opens the page at phone width.

Phase 10 closed the desktop app on the same ground ([ADR 0024](0024-desktop-app-out-of-scope.md)),
and Phase 11 depends on Phase 10. The two tracks would each add a native surface that loads or
duplicates the page the hub already serves.

## Decision

**The mobile track is dropped for 1.0.** The row is a decision and not a deferral: nothing is
scheduled for it, and no later version is promised.

**The hub UI is a responsive web page and is the supported way to use Aerie from a phone.** A person
opens the hub address in the phone browser, signs in with the hub API key, and uses the chat view
over the same TLS listener as every other client.

Two facts support the decision.

1. **No host here can build it.** The track needs an Android SDK, a JDK with `javac`, and a Gradle
   toolchain, or a macOS host with Xcode. This host has none of them, and this project does not
   install packages system-wide.
2. **It adds a second surface, not a feature.** The seven `device.*` capabilities, the Keystore or
   Keychain token, the pinned certificate, and the push token each need their own gate, test, and
   audit rule. The chat part of the track already works in a browser against the hub's own page.

The web page is not a PWA and this record does not call it one. It declares a device-width viewport
and lays every view out in one column. It has no offline cache, no install step, and no phone-width
test.

A host that carries the Android SDK and a JDK, or a Mac with Xcode, and a release pipeline for the
store it targets can reopen this row with a new ADR. The Phase 11 gate stays as written for that
host.

## Consequences

- **Phase 11 ships nothing.** Every package in the track is `not built`, and the Phase 11 status
  section in [phases.md](../plan/phases.md) says so with the evidence for each one.
- **There is no push.** `push` stays refused by name, and the reason is this record: no mobile client
  will register a device. The documentation gives that reason. The refusal string in
  `crates/store/src/notification_channels.rs` still says "which is Phase 11", and that stale
  pointer and its test are the subject of row 237.
- **There are no native device capabilities.** No `device.info`, `device.diagnostics`,
  `device.open_setting`, `device.change_setting`, `device.share`, `device.screenshot`, or
  `device.network_test` exists, and no consent UI exists for one.
- **There is no store presence.** No Android or iOS artefact, signing key, privacy manifest, or
  store listing exists.
- **A phone user gets the hub page.** It needs no install and holds no second token. The browser
  tab must stay open for an in-app notice, and the browser tab has no screenshot protection, no
  biometric unlock, and no encrypted cache to wipe on logout.
- **A notification reaches a phone by a network channel.** Email, Slack, Teams, and webhook remain,
  and each is a per-rule destination with the fixed payload from
  [ADR 0017](0017-notification-transports.md).
- **The workspace gains no dependency.** `ui/package.json` and `ui/pnpm-lock.yaml` stay free of
  Capacitor and every native plugin, and no platform target is added to the workspace.
- **The plan keeps the design and loses the schedule.** §7.31 and §12 Phase 11 stay as the design
  source for a host that reopens the row.
- **If a host appears**, the evidence changes and the design does not. That host needs the SDKs, the
  signing keys, and a device or emulator for each platform. That work is a new record that
  supersedes this one.

## Alternatives considered

- **Build the track.** Rejected: no Android SDK, no `javac`, no Gradle, and no Xcode, so no device or
  emulator can be run and none of the gate can be tested.
- **Build the PWA part only.** Rejected for this version: the page already opens in a phone browser,
  and the useful part of a PWA is small and separate — a phone-width test, safe-area insets, and an
  install manifest. That is UI work with its own row if the owner wants it. It is not the mobile
  track, and it would not supply push, a device capability, or a store presence.
- **Keep the row deferred.** Rejected: "deferred" claims a later version will build it, and no host
  here can. A decision states the state as it is.
- **Wrap the hub page in a Capacitor shell.** Rejected: the shell would need the same SDKs to build,
  and it would add a webview with a second token store. The track's gate refuses that shape: it
  requires pinning, Keystore or Keychain, and consent for each device action.
- **Use the web UI on a phone.** Accepted as the effect of the decision, not as an alternative: the
  hub page is what the version ships, and it is the same answer ADR 0024 gave for the desktop.

## References

- Phase 11 in [phases.md](../plan/phases.md) and §7.31 and §12 of the
  [implementation plan](../plan/implementation-plan.md)
- [ADR 0024](0024-desktop-app-out-of-scope.md), which closed the desktop app on the same ground
- [ADR 0017](0017-notification-transports.md), whose push half waited for a device, and no device
  arrives in this version
- Issues #13 and #33
- `crates/store/src/notification_channels.rs`, `crates/hub/src/api.rs`, `ui/index.html`, and
  `ui/src/views/ChatView.vue`
- Row 237 of §7.49.2 and §7.49.209
