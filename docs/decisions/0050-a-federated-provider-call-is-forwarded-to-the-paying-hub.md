# 0050: A federated provider call is forwarded by the paying hub, under a grant token

Status: draft (Version 2, not in release 1.0).

Parent: [docs/README.md](../README.md).

## Context

ADR [0005](0005-federated-teams-v2.md) makes teams federated by default: every person keeps their
own hub, their own provider credentials, and their own budget. A cross-user model call needs an
approval from the person who pays, and §7.45.7 says sharing a provider is granting use, never
copying a key.

The repository now has most of the local half of that: a provider grant with models, purposes,
caps, and an expiry; an access request that a target answers with one of six decisions; and a
provider allowance that becomes a bounded grant the router checks. What is still missing is
physical: the request names a provider **on the paying hub**, and only that hub can open the key and
call the provider. A request and a decision alone cannot make a model call happen.

Two existing rules bound the answer:

- **ADR 0023:** a peer may act on nothing in 1.0. That was true when federation had no operation a
  peer could invoke. Version 2 needs exactly one: a paid model call, under an approval the paying
  person gave.
- **§7.45.9:** cross-hub messages are signed, addressed, and replay-protected. That is a transport
  for small statements, not a shape for a conversation's bytes on every call.

The decision this ADR records is where the model call is made, and how the paying hub knows a
caller is the member a grant admits.

## Decision

**The paying hub makes the call. The requesting hub calls the paying hub.**

1. **A remote grantee exists.** A provider grant can name a peer as its grantee: the peer hub's
   identifier and signing-key fingerprint, and the member name that peer asserts. This is additive
   to the local team/member columns; a grant still names exactly one grantee.
2. **The request and the decision use the signed channel.** A new message kind, `access.request`,
   carries the same fields as a local request (kind, scope, provider, models, purposes, summary,
   reason, task) and is stored on the paying hub as an access request whose requester is the peer.
   The target's answer returns `access.decision` on the same channel.
3. **The permission travels as a grant token, once.** When a provider request is allowed, the
   paying hub creates the grant and mints one opaque token bound to it: peer fingerprint, grant id,
   provider, allowed models, purposes, caps, and expiry. The plaintext goes back in the
   `access.decision` message exactly once; the paying hub stores only its hash, like an API key.
   The requesting hub seals it with its own master key, like a provider credential.
4. **The call is forwarded with that token.** The requesting hub routes a matching call to the
   paying hub's `/federation/provider` endpoint with `Authorization: Bearer <grant token>`. The
   paying hub:
   - verifies the token and that the peer is still paired,
   - asks `grants::permits` for the peer identity, provider, model, and purpose,
   - reserves a provider key, calls the provider with **its own** credential,
   - charges the call through `grants::charge`, and
   - returns the completion and the provider-reported usage.

   No provider credential, key name, or sealed value crosses the boundary in either direction.
5. **Caps and revocation are enforced only where the money is.** The requester's router applies its
   own policy first and the paying hub's grant after; the intersection is the permission. Revoking
   the grant, removing the peer, or turning the broadcast of the provider off makes the next call
   `403` immediately; a call already in flight is not killed.
6. **The endpoint is narrow.** `POST /federation/provider` is the one peer operation ADR 0023 did
   not allow. It accepts a single OpenAI-shaped completion request with no tools, no streaming, and
   a bounded body and response; it returns no provider error body, only a code and a sentence. The
   endpoint is TLS, or loopback plaintext, on the same rule as every other peer endpoint.
7. **Both hubs audit the call.** The paying hub records the requester's peer identity, the grant,
   the model, and the cost, against the paying user. The requesting hub records the same call as
   external, with the peer's usage, and never the token.

## Consequences

- **Schema:** the first slice adds a sibling `peer_grants` table and its `peer_grant_usage`
  rather than columns on `provider_grants`: SQLite cannot relax the local-grantee check that a
  sibling table does not need. `access_requests` still gains remote-requester columns (peer id and
  fingerprint), and the peer message kinds grow by two.
- **The router's gate:** `grants::permits` accepts either a local user id or a peer identity; the
  call path at the paying hub charges the grant as it already charges a local member's.
- **Cost attribution:** the paying user's grant and usage row carry the call; the requesting hub's
  ledger carries the peer's own report, so neither hub computes a second price.
- **Streaming is not in this slice.** A forwarded call is one request and one reply. The window
  still gets its step-level events locally; a slow remote call shows as a running turn.
- **No tool execution on the paying hub.** Tools stay with the requester's bot, because they are
  the requester's machine and policy. A remote model may propose a tool call, and the requester's
  hub decides whether to run it as it does today.
- **This widens ADR 0023 by exactly one operation**, and the test that refuses every other peer
  operation stays.
- **A token is a bearer credential for one provider.** It is scoped, bounded, expiring, and
  revocable, but a copy of it can spend the grant until it is revoked. That is the same trade an
  API key makes, and it is why the token never appears in a log, a message, or an audit row.

## Alternatives considered

- **Share the provider key with the peer.** Rejected by ADR 0005 and §7.45.7: a copied secret is no
  longer a grant, and revocation would mean rotating the key for everyone.
- **Sign every model call instead of a token.** The signed channel already authenticates the peer;
  signing each call would add a signature and a replay cache to every message, and would not make
  revocation any faster than the grant check this design already does. The token is the smaller
  mechanism with the same enforcement point.
- **A central relay that holds the key.** Rejected: it concentrates every credential and every
  budget in one operator, which is the shared-hub failure ADR 0005 avoids.
- **No cross-hub provider use in version 2.** Rejected: it removes the reason the provider grant and
  the access request exist, and leaves the collaboration surface able to approve something it
  cannot deliver.
- **Forward the whole conversation to the paying hub for streaming.** Deferred: it makes the paying
  hub handle a conversation it cannot see the rest of, and streaming belongs with the requester's
  turn loop.

## References

- [0005: Federated teams for version 2](0005-federated-teams-v2.md)
- [0019: A model provider is a per-user record, and sharing is a grant](0019-model-providers-and-grants.md)
- [0023: A peer may act on nothing in 1.0](0023-no-peer-actions.md)
- [7.45.7 Per-user provider credentials and grants](../plan/implementation-plan.md#7457-per-user-provider-credentials-and-grants)
- [7.45.8 Access requests and approvals](../plan/implementation-plan.md#7458-access-requests-and-approvals)
- [Features: teams v2](../features/teams-v2.md)
