# 0032: A loopback peer is the owner on the chat route

Status: superseded by [ADR 0069](0069-the-window-that-started-this-hub-is-the-owner.md). The text
below stays in the record; 0069 replaces the loopback-peer rule with a per-launch window secret and
validates `Host`, `Origin` and `Content-Type`.

Parent: [docs/README.md](../README.md).

## Context

The desktop window starts its own hub on loopback, and reaches it over HTTP rather than through a
privileged in-process call, so an embedded hub is the same API a remote client uses
([ADR 0030](0030-native-desktop-app.md), `crates/desktop/src/hub.rs`).

That is what made the chat surface impossible without a decision. `POST /v1/chat/completions`
authenticates with a bearer key, and a key is `api_keys::verify` — a row, a hash, a model scope, a
project, and a rate limit. The window had none, and no path that issues one. The first run mints a
setup token, and that token is single use and purpose-bound ([ADR 0022](0022-first-run-setup.md));
it is not an API key and cannot be spent as one.

Three ways out were considered, and the third is the one taken.

## Decision

**A request from a loopback peer with no bearer token is the installation's owner, on the chat
route and nowhere else.**

- `authenticate` is unchanged. Every other route — approvals, secrets, embeddings, the admin
  surface, model listing — still needs a key, whatever the peer is.
- The chat route tries the key first. When no `Authorization` header is present and the peer address
  is loopback, the route attributes the request to the single owner account, which it reads from
  the same row `setup::status` reads.
- A token that is present but wrong is a refusal for a loopback peer too: a person who pasted a key
  should be told the key is wrong, not silently given the owner's authority.
- A hub with no owner has nothing to attribute to, so the loopback path is a `401` and a
  `api.refused` row.
- The audit row for a chat request carries `authentication`: `"key"` or `"loopback"`. A local
  request is legible in the chain as a local request, rather than indistinguishable from an
  unauthenticated one that was let through.
- The rate limiter counts the loopback caller under a synthetic bucket keyed by the user id, so a
  runaway window cannot spend the installation's whole request budget in a way the operator cannot
  see. It holds no key row, so no project and no model scope apply: a local window is the owner
  at a terminal, and a terminal was never limited to a model list.

## Consequences

- The security boundary on the chat route is "can this process open the loopback port", not "does
  it hold a key". On a single-user machine that is the same boundary `POST /rename` already draws
  (`RENAME_PATH` refuses a non-loopback peer and asks for no key). On a machine with other local
  accounts, any account that can reach `127.0.0.1:<port>` can spend the owner's tokens.
- That is a real cost, and it is the cost the window was asked to pay: a person who double-clicks
  an icon must be able to type a prompt without first finding an API key command. The mitigation is
  that the hub binds loopback only when the window starts it; a hub started for a network keeps its
  existing key requirement for every request, including one that arrives on loopback.
- No new privilege is created. The chat route already accepted the owner's authority when the owner
  presented a key; this only removes the step where the owner has to find one.
- Anything that needs a key for a *specific* scope — a project budget, a model allowlist, an
  approval — is not reachable this way, because those decisions read the key row and the loopback
  caller has none. Chat is the only route with the fallback, and chat is the only route the window
  needs to speak.
- A future multi-user window needs this revisited: the fallback names the owner, and a second
  account on the same hub has no way to be that owner. Recorded here rather than solved.

## Alternatives considered

- **Issue an owner API key on first run and store it beside `master.key`.** Rejected for the same
  reason a key file was rejected in [ADR 0022](0022-first-run-setup.md): a second secret on disk
  needs its own mode, its own rotation, and its own story for what happens when it is missing, and
  it buys a scope that chat does not use.
- **Let the person paste an API key into the window.** Rejected: it is the terminal step the
  desktop application exists to delete, and the key would then sit in a text field.
- **Trust loopback on every route.** Rejected: approvals and secrets are the two routes where the
  authority must be a person's and not a process's, and a local process is not a person.
- **A key minted at startup and never shown.** Rejected: it is an API key that the store would
  accept from anywhere, so it is strictly weaker than checking the peer address.

## References

- [ADR 0022](0022-first-run-setup.md), [ADR 0030](0030-native-desktop-app.md)
- `crates/hub/src/api.rs` (`authenticate`, `chat`, `caller_for_loopback`),
  `crates/desktop/src/hub.rs`, `crates/desktop/ui/app.slint`
