# 0069: The window that started this hub is the owner

Status: accepted. Supersedes [ADR 0032](0032-a-loopback-peer-is-the-owner-on-the-chat-route.md).
Amends the loopback-write rule of
[ADR 0037](0037-the-window-changes-the-installations-provider.md). Fixes
[#1524](https://github.com/Ordinatude-Labs/aerie/issues/1524) and
[#1525](https://github.com/Ordinatude-Labs/aerie/issues/1525).

Parent: [docs/README.md](../README.md).

## Context

ADR 0032 made a request from 127.0.0.1 with no bearer token the installation's owner on the chat
route, and later surfaces copied that rule: the provider page, the privilege card, packs, the
window's reads and writes, and `POST /rename` all trusted `peer.ip().is_loopback()` with no key.
The rule assumed a loopback peer is the person at this machine.

It is not. A web page in a browser on the same machine is also a loopback peer, and it can send a
cross-site form or a "simple" POST without a CORS preflight. The hub never checked the `Host`,
`Origin` or `Content-Type` of those requests, and `--allow-origin` only decided whether to add an
`Access-Control-Allow-Origin` response header: it did not gate the request. A forged page could
therefore change the provider (and then have the hub send its sealed key to a new base URL), answer
a privilege card, or read the approvals list, with a plain `curl` request that carried none of the
controls a browser would have applied to a script.

A local reverse proxy is a second way to be loopback. `tailscale serve`, nginx and an SSH forward
all connect to the hub from 127.0.0.1, so a remote tailnet client behind `tailscale serve` looked
exactly like the window. The CLI listener (`aerie-hub api`, or `serve --api-bind`) is the listener
operators are told to put behind Tailscale Serve, and it had no way to tell the window from a
forwarded request.

ADR 0032's own alternatives section rejected "a key minted at startup and never shown" because
"it is an API key that the store would accept from anywhere". That objection was about a stored,
bearer-shaped key. It does not apply to a secret that is not in the store, is not accepted as an
API key, works only from loopback, and dies with the process.

Returning to ADR 0032's text and trusting the peer address again would break the window: the
native window carries no API key and was built to submit a prompt without a key.

## Decision

**The owner is the window that started this hub.** A loopback peer is the owner only when it
proves it is that window.

- When the desktop application starts its embedded hub it generates a random 256-bit secret in
  memory with the operating system's CSPRNG, hands it to the hub through
  `Options::owner_secret`, and sends it on every request as `x-aerie-owner-secret`. It is never
  written to disk, logged, drawn in the UI, or placed on a command line. The comparison is
  constant-time, and duplicate secret headers are refused. The secret dies with the process.
- **Owner routes and keyless chat require loopback AND the secret.** So do the loopback-only
  request headers `x-aerie-bot`, `x-aerie-task`, `x-aerie-conversation` and `x-aerie-model`: a
  valid API key from a loopback proxy cannot use them either.
- **A default-deny gate runs before routing**, with four route classes: public (`/healthz`,
  `/setup` and the static UI), API key (`/v1/*` and `/admin/*`), signed (hooks, pings, federation,
  and the broadcast routes), and window. Every route whose handler used to check
  `peer.ip().is_loopback()` is in the window class; anything unclassified defaults to window unless
  it is a static read. A new route cannot silently inherit the old loopback trust.
- The hub rejects any unexpected `Host`: a window request must name the bound loopback authority
  (`127.0.0.1:<port>` or `localhost:<port>`). It rejects an unexpected `Origin`: the allowed
  origins are the hub's own loopback origin and the operator's `--allow-origin` entries. A
  state-changing window request also needs an `Origin` header and an `application/json`
  `Content-Type`.
- **No network-mode flag is needed.** `aerie-hub api`, `serve --api-bind`, and `Options::default`
  have no window secret, so arriving from 127.0.0.1 grants nothing: `/v1/chat/completions` needs
  an API key, and the owner routes are off. A local reverse proxy (Tailscale Serve, nginx, SSH
  forward) therefore gets no owner authority from the loopback hop. A browser preview served from
  `--ui-dir` is not given the secret: it can still read public assets, but an owner-only window
  route is reachable only from the desktop window (an API or admin key does not unlock it at the
  gate), so a browser preview loses those views.
- **The broadcast process is not the window.** `/window/broadcast/verify` and
  `/window/broadcast/rotate-claim` (the token in the body) and `/window/scene` (the
  `x-aerie-broadcast-token` header) are the explicit exception to the `/window/` prefix. They stay
  loopback-only and apply the bound loopback `Host` rule and refuse a foreign `Origin`; the
  broadcast token is checked against the stored token, so revoking or rotating it takes effect at
  once and it grants no owner authority. `/window/scene` also accepts the window secret from the
  desktop's optional `aerie-orbit` child, which is the window's own process and inherits the secret
  in its environment, never on its command line; that path gets the same `Host` and `Origin` rules
  as any window request.
- The first-run `/setup` flow is unchanged: `GET /setup` is public and `POST /setup` still needs
  the single-use setup token. A standalone listener without a window secret still serves it.

## Consequences

- The window keeps its keyless chat, provider editing, privilege cards and every other surface it
  drew, because it holds the secret for the life of the process that started the hub.
- A local script that used keyless loopback chat now needs an API key. That is the deliberate
  cost: keyless local access was the vulnerability.
- A page on the same machine can no longer change the provider, answer a card, or read owner data
  with forged headers; it does not know the secret, its foreign `Origin` is refused, and a foreign
  `Host` is refused.
- ADR 0032's chat trust is replaced, not widened. `authentication: "loopback"` now means "the
  window presented its per-launch secret".
- A process running as the same OS user is explicitly not defended against: it can already read
  the data directory and the hub's memory. The secret proves "this application launched the hub",
  not "this person is at the keyboard".
- R3 approval step-up (Touch ID or the system password) remains a separate open item; R2 stays
  one-click.

## Alternatives considered

- **Trust the peer address and add `Origin`/`Host` checks.** Better than before, but the standalone
  listener behind `tailscale serve` still sees loopback, and a page served from the hub's own
  origin could still forge the same-origin case. The secret makes the authority a capability the
  window holds rather than a property of the network address.
- **Reuse an API key minted at startup.** An API key is a stored bearer credential that works from
  any address and survives a restart; that is the trade ADR 0032 rejected. The window secret is
  not stored, works only from loopback, and is accepted on no `/v1` route as a key.
- **A network-mode flag to turn loopback trust on or off.** A flag is another thing to configure
  wrong. A hub that the window did not start has no secret, so the safe state is the default.
- **Give the broadcast process the window secret.** The broadcast is a separate, read-only
  process; it gets its own revocable token instead of the owner capability.

## References

- [#1524](https://github.com/Ordinatude-Labs/aerie/issues/1524): hub owner routes trusted any
  loopback caller and did not validate `Origin`, `Host` or `Content-Type`.
- [#1525](https://github.com/Ordinatude-Labs/aerie/issues/1525): Tailscale Serve loopback bypass.
- [ADR 0032](0032-a-loopback-peer-is-the-owner-on-the-chat-route.md): the decision this supersedes.
- [ADR 0037](0037-the-window-changes-the-installations-provider.md): the loopback write this amends.
- [ADR 0002](0002-outbound-websocket-transport.md): Tailscale Serve terminates TLS on the tailnet
  while the hub binds loopback.
- `crates/hub/src/api.rs` (`gate_request`, `route_class`, `loopback_owner`, `window_scene_route`),
  `crates/desktop/src/hub.rs` (`HubClient`, `Running::owner_secret`, `orbit_command`),
  `crates/broadcast/src/lib.rs`, `crates/orbit/src/main.rs`.
