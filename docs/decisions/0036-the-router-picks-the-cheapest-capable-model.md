# 0036: The router picks the cheapest capable model, and an unpriced model is never the cheapest

Status: accepted. Closes the cost-aware routing package of Phase 3.

Parent: [docs/README.md](../README.md).

## Context

Phase 3 asks for cost-aware routing: a call goes to the cheapest model that can do the work, the
reason is recorded, and a cheaper model never buys more capability or fewer approvals. The pieces
existed and did not meet. `grants::permits` answers "may this account use this model, for this
purpose, today", `prices` answers "what does a call cost", and nothing joined them: an operator
could price every model and the hub still had no way to say which one a call would use.

Two failure directions had to be decided rather than discovered.

- A model with **no price row**. Reading the absence as zero makes the cheapest route the one
  nobody has priced, which is a missing row quietly becoming a spending decision. §7.49.133 settled
  the same question for the audit row.
- A cap that **the estimate would pass**. Choosing a model and refusing at the charge is a route
  the operator cannot see coming, and it spends the call before the refusal.

The order of the checks also matters: a route that considered price before permission would let a
cheaper model widen what an account may reach.

## Decision

**The choice is a pure function over admitted candidates; the gate is asked, not copied.**

- `routing::admitted(pool, user, purpose, day)` enumerates every provider row, and asks
  `grants::permits` for each model. The gate is `permits` — expiry, revocation, team membership,
  purposes, caps, and the owner's own rows are answered there and nowhere else. A model the gate
  refuses is kept as a sentence (`provider/model: why`), because "no model can answer" is not
  something an operator can act on.
- `routing::remaining_micros` is the new read: what a grant has left of its monthly cost cap, or
  `None` when it has no cost cap. `None` is not zero, and a caller that reads it as zero refuses a
  call the grant allows.
- The headroom belongs to the **candidate**, not to the request. Two candidates are paid for by two
  grants, and one budget for the whole list would exclude a call against somebody else's headroom.
- `routing::choose(candidates, limits, disabled)` is pure and orders the rules: a disabled provider
  by identifier is out; an estimate over the candidate's own headroom is out; then cheapest wins.
- **An unpriced remote model sorts after every priced one.** It is chosen only when nothing priced
  can answer, and then the reason is `unpriced` rather than `cheapest`.
- **A local provider costs zero, and that zero is a fact.** Loopback is `Some(0)`, so it wins on the
  same comparison rather than by a special case, and the reason does not confuse it with missing
  data. The check is lexical and does not resolve a hostname: a guess is not a fact about cost.
- Ties are broken by provider then model, so the same installation makes the same choice twice.
- `aerie-hub provider route --purpose --tokens-in --tokens-out` prints the provider, the model, the
  estimate (or `unpriced`), and the reason, puts each refusal on standard error, and records
  `routing.decided` in the audit chain. A route is a decision about money, so it is recorded.
- **A chat request routes when it asks to.** The `model` field stays the hub's configuration
  (ADR 0013) with one exception: `auto` asks the hub to choose. The chosen provider's own sealed
  credential is opened and spent, so a call is made with the key of the account that pays for it,
  and the reply reports the model that answered rather than the one the hub is configured with. A
  hub with no environment provider can route, because its providers are rows; a hub with no master
  key cannot, and says so rather than calling with an empty key.
- **The estimate of an unrouted call is stated.** A route needs both sides of a call and only the
  prompt exists: input is a quarter of a byte per character and the reply is assumed to be 1 024
  tokens (`ASSUMED_REPLY_TOKENS`). For linear prices a larger assumed reply moves cost but only
  reorders two models whose output price differs more than their input price does.

## Consequences

- An operator can answer "which model would this call use, and why" before the call, and the audit
  chain answers it afterwards.
- The route does not spend: it reads grants, prices, and usage, and writes only the audit row.
- Nothing may widen a grant to find a cheaper model. A refusal names every candidate and its reason,
  which is the difference between an operator acting and an operator guessing.
- Every provider row is read, not only the caller's own. That is the consequence of the grant being
  the permission (ADR 0019): a member's models are reachable precisely because they are not theirs.
- The decision is a function of rows, so it is testable without a hub, without a provider, and
  without a key. Nine tests cover the rules and one covers the query against a real store.
- A key's model scope still applies before the route: an API key limited to a list of models must
  name `auto` to use it, which is a change an operator makes deliberately rather than one a key
  inherits.
- A **pass-through** listener routes too, and only for `auto`. The chosen provider's own credential is
  used and the chosen model is written into the body, because `auto` is an instruction and not a
  model name. Every other body is forwarded as the client sent it: the provider is the authority on
  its own model names. The desktop window sends `auto`, because it is the one caller that cannot know
  which model an installation serves.
- A routed turn is charged to the grant that admitted it, and the `routing.decided` row is written
  after the reply. Proving it took a member, a team grant, and a real HTTP provider: the member's
  call was answered by the owner's provider, spent the owner's credential, and left one
  `grant_usage` row of 17 tokens on the grant.

## Alternatives considered

- **Treat an unpriced model as free.** Rejected: it makes the least understood model the preferred
  one, and the operator learns about it on the invoice.
- **Choose first and enforce the cap at `charge`.** Rejected: the refusal arrives after the call,
  and a cap becomes something the operator discovers rather than something the route respects.
- **Copy the grant rules into the router.** Rejected: a second copy of "who may use this" is a
  second place for it to be wrong, and the copy that drifts permissive is the one that costs.
- **One budget for the request.** Rejected: the caps are per grant, so a request-level number is
  either too strict for the rich grant or too loose for the spent one.
- **Resolve the base URL to decide whether it is local.** Rejected: DNS can answer differently on
  the next call, and a cost of zero that depends on a lookup is not a number a person can audit.

## References

- [ADR 0019](0019-model-providers-and-grants.md) — a provider is a per-user record, and sharing is a grant
- Plan [§7.49.227](../plan/implementation-plan.md#749227-the-cheapest-model-that-may-answer)
- `crates/store/src/routing.rs`, `crates/store/src/grants.rs`, `crates/store/src/providers.rs`
- `crates/hub/src/route.rs` — the chosen identifier becomes an endpoint, a model, and that
  provider's own opened credential
- `crates/hub/src/api.rs` — `model: "auto"` on `POST /v1/chat/completions`
- `crates/hub/src/cli.rs` — `aerie-hub provider route`
