# 0067: A model's reasoning level is clamped from data in the provider

Status: draft. Built in §7.49.348.

Parent: [docs/README.md](../README.md).

## Context

§7.49.347 made the request shape per provider and passed the level through. A model that does not
support a level then refuses the whole request: OpenAI answers a 400 for an unsupported
`reasoning_effort`, and the call fails. A routine that asks for `high` on a model whose top level is
`medium` loses the answer to a fact the installation could have known.

The provider is the authority on its own models. Some endpoints say which levels a model supports
in the model list. Others say nothing, and a person still knows the family. Aerie needs that fact
before it writes the request, and it must come from data rather than a match in the request builder,
because the families change faster than the code.

## Decision

**One record per model per provider.** Migration `0171` adds `provider_model_reasoning` with
`provider_id`, `model`, an ordered `levels_json` (cheapest first), `default_level`, `mandatory`,
nullable `tool_levels_json`, `source` (`discovered` or `operator`), and `updated_at`, unique on
`(provider_id, model)`. `aerie_store::provider_model_reasoning` owns the add, get, list, and remove
path and a closed parser for `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, and `max`, in that
ascending order. An unknown word or a list that is not strictly ascending is refused.

**Three sources, in this order: operator, discovered, catalog.** An operator row outranks a
discovery, and a discovery outranks the shipped catalog. A discovery can replace an earlier
discovery but never an operator row. A model that none of the three names passes through unchanged,
because the provider is still the authority on a model Aerie does not know.

**The shipped catalog is versioned data.** `crates/hub/data/model_reasoning.json` is included with
`include_str!` and parsed with `serde_json`. It matches the longest case-insensitive model-id prefix.
It stays conservative: an unsupported level left in the catalog is a 400, while a missing level only
clamps lower. The note at the top of the file names the date and the source. `max` is left out of the
OpenAI families because it is Responses-only there, and the gpt-5.6 family records
`tool_levels: ["none"]` because its Chat Completions tool calls refuse `low`, `medium`, `high`, and
`xhigh`.

**The clamp.** A supported level passes. A level above the top uses the highest supported level
below it. A level below the bottom uses the lowest supported level. A model with no levels omits the
key. A request for `none` on a mandatory model uses the lowest supported level. A call that offers
function tools clamps within `tool_levels` when the record holds one. A request that names a level is
never silently turned off by omitting the key unless the model has no reasoning control at all. An
empty request omits the key, so the provider's own default applies; an unknown word uses the
record's default level.

**Every path that builds a client resolves the level with whether that call offers tools.** The
router, the chat path, the routine runner, the subtask runner, the forwarded call, the pass-through
body, the CLI chat, and the desktop's installation provider all ask the resolver. ADR 0066's dialect
is unchanged: the resolver picks the level, and the dialect decides the key it is written in.

**An operator sets the row with a command.** `aerie-hub provider reasoning set <provider> <model>
--levels none,low,high [--default low] [--mandatory] [--tool-levels none]` writes an operator row
and appends an audit row. `provider reasoning list` and `provider reasoning clear` read and remove
it. `GET /providers` carries the rows a provider holds. A small form field is optional and does not
block this slice.

## Consequences

- A model whose ladder is known receives a level it accepts, so a routine no longer fails on a
  level the provider would refuse.
- An unknown model keeps the level the caller asked for, so the installation does not narrow a
  provider it has no data about.
- A catalog that is wrong in the permissive direction is a provider 400. The note and the review of
  that file are the control, and a missing family clamps lower instead of failing.
- A discovery writes nothing when the endpoint sends no metadata, so the catalog and a person's row
  still decide.
- An operator row is audited and survives a later discovery.

## Alternatives considered

- **Clamp in `prepare` with a match on the model id.** Rejected: the level and the shape would live
  in two places, and a new family would be a code change and a release.
- **Trust the provider to clamp.** Rejected: OpenAI refuses an unsupported level with a 400, and the
  call fails rather than answering at a lower level.
- **Discover only.** Rejected: an endpoint that sends no metadata would keep failing, and a person
  who knows the family could not correct it.
- **Store the ladder on the provider row.** Rejected: one provider serves several models, and a
  record per model is the lookup the resolver makes.
- **Turn the key off when the request is unsupported.** Rejected: a caller that asked for reasoning
  would silently get none. The clamp sends a supported level instead.

## References

- [ADR 0066: a provider reads the reasoning effort in its own shape](0066-a-provider-reads-the-reasoning-effort-in-its-own-shape.md)
- `crates/store/src/provider_model_reasoning.rs`
- `crates/store/migrations/0171_provider_model_reasoning.sql`
- `crates/hub/src/reasoning.rs`
- `crates/hub/data/model_reasoning.json`
