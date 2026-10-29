# 0013: A pass-through request goes to the provider the hub is configured with

Status: accepted, built 2026-10-29.

Parent: [docs/README.md](../README.md).

## Context

The API has one mode: the hub's own planner path, where a model reply may become a tool call
that the hub gates. A pass-through mode would forward a client's request to a model and return
the answer unchanged, so a client that brings its own prompts and tools talks to the model
through the hub.

That raises the question the plan left open: **which provider key sees a request that an API
key sent?** There are two answers and they are not compatible.

1. The hub's provider key, from its own settings. The client's key authenticates the client to
   the hub and nothing else.
2. The client's own provider key, presented per request. The hub becomes a router.

## Decision

The first. A request that a hub API key sends reaches the provider the hub is configured with,
under the hub's provider key. The client's key never selects a provider, a base URL, or a model
that the hub has not been configured for.

## Consequences

- The provider keys stay in one place, sealed in the hub's store, and an API key leak spends
  the hub's budget and not someone else's.
- The model scope on a key still applies, and so does the model a request names: a model the
  hub is not configured for is refused, exactly as it is now.
- A pass-through request carries the client's `tools` array unchanged, so the hub stops being
  in the loop for that request. It also stops gating the tool calls, because the calls go to
  the client and not through the policy engine. That is why the mode is a flag an owner turns
  on for a listener and not a per-request option a client chooses.
- Streaming: a client that asks for `stream: true` receives the provider's bytes as they
  arrive. The hub waits for the provider's status, then writes each read to the client with
  chunked framing, so the first token reaches the client when the provider made it. The
  provider's own chunk sizes are removed and the hub's are used, and a client that stops
  reading ends the request.

## Alternatives considered

- **A client-supplied provider key per request.** Rejected: it makes the hub a router for
  credentials it does not own, and it moves the question of where a key is stored to every
  client.
- **A per-request flag to choose the provider.** Rejected: a client that can pick a provider
  can pick one the owner never configured, and the allowlist becomes a request field.

## References

- [7.44 The OpenAI-compatible surface](../plan/implementation-plan.md)
- [docs/operations/connecting-a-client.md](../operations/connecting-a-client.md)
- [docs/security/egress-and-sandbox.md](../security/egress-and-sandbox.md)
