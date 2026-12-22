# Mobile

Status: the shared iOS window builds and runs in the iOS simulator; the native mobile client is not
connected to a hub yet, and Android is still not built. See
[`installer/mobile/README.md`](../../installer/mobile/README.md) for the simulator evidence and the
remaining work under [ADR 0031](../decisions/0031-mobile-clients-are-unverified.md).

The supported way to use Aerie from a phone is the hub's own web page in the phone browser. Open the
hub address, sign in with the hub API key, and use `/chat`. The hub serves the page, so the phone
needs no store, no install, and no second token. A phone performs no device action. The native
mobile clients remain unbuilt beyond the shared window: no remote-hub connection, cryptographic
token storage, push, biometrics, or device capability exists.

What a phone does not get in this version:

- No push notification. Email, Slack, Teams, and webhook remain the network channels, and each is a
  per-rule destination with the fixed payload from
  [ADR 0017](../decisions/0017-notification-transports.md).
- No native device capability. The seven `device.*` names in the plan do not exist in the tree.
- No biometric unlock, no screenshot protection, no encrypted offline cache, and no store listing.
- No logout wipe, because the browser page holds no cache. The hub API key lives in memory for the
  page load and is gone when the tab closes.

Parent: [docs/README.md](../README.md).

## Design source

The design of the track stays in the plan for a host that reopens it:

- [7.31 Mobile apps (Android and iOS)](../plan/implementation-plan.md#731-mobile-apps-android-and-ios)
- [Phase 11: Mobile apps (optional track)](../plan/implementation-plan.md#phase-11-mobile-apps-optional-track)
