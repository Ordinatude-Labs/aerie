# Mobile

Status: the shared iOS window builds and runs in the iOS simulator and is wired as a remote client
of another machine's hub; Android is still not built. See
[`installer/mobile/README.md`](../../installer/mobile/README.md) for the simulator evidence and the
remaining work under [ADR 0031](../decisions/0031-mobile-clients-are-unverified.md).

The supported way to use Aerie from a phone is the hub's own web page in the phone browser. Open the
hub address, sign in with the hub API key, and use `/chat`. The hub serves the page, so the phone
needs no store, no install, and no second token. A phone performs no device action.

The native mobile client in `crates/desktop` is a remote client. A phone cannot host a hub, so
Settings → Hub takes the hub's address and an `aer_` API key, checks them with `GET /v1/models`,
and sends chat turns to `POST /v1/chat/completions` with the bearer key. A remote address must use
HTTPS; plain HTTP is allowed only on loopback for local testing. The conversation stays in memory
on the phone, and the hub's API answers each turn from the latest user message. The address and key
are saved in the app's data directory (`remote.json`, mode `0600`), not yet in Keychain or Keystore.

What a phone does not get in this version:

- No push notification. Email, Slack, Teams, and webhook remain the network channels, and each is a
  per-rule destination with the fixed payload from
  [ADR 0017](../decisions/0017-notification-transports.md).
- No native device capability. The seven `device.*` names in the plan do not exist in the tree.
- No biometric unlock, no screenshot protection, no encrypted offline cache, and no store listing.
- No Keychain/Keystore storage for the native client's key and no logout wipe. The browser page
  holds no cache, so its key lives in memory for the page load and is gone when the tab closes. The
  native client's address and key sit in its app data directory with mode `0600`.
- No stored conversation list, conversation search, Markdown export, attachments, push, or device
  capability on the native client.
- No private-CA or self-signed certificate support: HTTPS uses the bundled public roots.

Parent: [docs/README.md](../README.md).

## Design source

The design of the track stays in the plan for a host that reopens it:

- [7.31 Mobile apps (Android and iOS)](../plan/implementation-plan.md#731-mobile-apps-android-and-ios)
- [Phase 11: Mobile apps (optional track)](../plan/implementation-plan.md#phase-11-mobile-apps-optional-track)
