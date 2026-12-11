# 0066: A provider reads the reasoning effort in its own request shape

Status: draft. Built in §7.49.347.

Parent: [docs/README.md](../README.md).

## Context

A routine may ask its provider for a reasoning effort (§7.49.346). The level is a word such as
`low` or `high`, and a provider clamps or refuses a level its models do not support. The request's
shape is not the same everywhere: OpenAI and most compatible servers read a top-level
`"reasoning_effort": <level>`, OpenRouter documents a unified
`"reasoning": {"effort": <level>}` object, and a strict OpenAI-compatible endpoint may reject a
field it does not know. Sending one shape to every endpoint makes a working provider refuse a
request that names a level, and omitting the field everywhere would lose the feature on the
providers that support it.

## Decision

**The shape is per provider, and the level is passed through.** A stored provider carries a
`reasoning` dialect with one of three values:

- `openai`: write `"reasoning_effort": <level>` at the top level.
- `openrouter`: write `"reasoning": {"effort": <level>}`.
- `omitted`: write no reasoning key at all.

The parser is closed. A value outside those three is refused rather than mapped to a default, and a
row written before migration `0170` reads as `openai`, which is the shape every earlier request sent.
An empty level omits the key in every dialect, so a routine that asks for nothing produces the
request it produced before the field existed.

**A preset fills the dialect and a person may override it.** OpenRouter's preset selects
`openrouter`; OpenAI, NeuralWatt, Nous Portal, Ollama, vLLM, and Custom select `openai`. Every field
stays editable, and `POST /providers` and `aerie-hub provider add --reasoning-dialect` write the
chosen value. The dialect is not a new channel and not a new provider `Kind`: it changes the key in
one request body and nothing about who may use a provider or what it costs.

**Aerie does not guess a model's ladder.** The level is opaque. A provider clamps a level it does not
support, and a provider that refuses one says so in its own error. Aerie does not map `high` to a
model-specific number, because a second ladder in Aerie would disagree with the provider's and the
disagreement would be silent.

## Consequences

- A routine's reasoning effort reaches OpenRouter in the shape OpenRouter documents, and a strict
  compatible endpoint that names `omitted` gets no key.
- A person who changes an endpoint from one service to another can change the dialect in the same
  form, and a preset starts them with the right one.
- A typo in the dialect is a sentence in the form, not a request that fails later.
- Migration `0170` changes no existing request: an old row reads as `openai`.
- The dialect is stored per provider, so two providers on one installation can read the effort
  differently.

## Alternatives considered

- **Send the top-level key everywhere.** Rejected: OpenRouter's documented unified shape is an
  object, and a strict compatible endpoint may reject the top-level field.
- **Send both shapes.** Rejected: a provider that does not know one of them may reject the request,
  and a request that says one level twice is a second source of truth.
- **Infer the dialect from the base URL.** Rejected: a proxy or a renamed endpoint makes the URL a
  guess, and a person already knows which service they configured.
- **Add a provider `Kind` per service.** Rejected: the kind decides the client and the credential
  rules, and this is one key in one request body.
- **Map the level to a model's supported ladder.** Rejected: Aerie would need a second, stale table,
  and the provider is the authority on what it accepts.

## References

- [ADR 0019: one provider row per endpoint](0019-model-providers-and-grants.md)
- `crates/store/src/providers.rs` (`ReasoningDialect`, `PRESETS`)
- `crates/llm/src/client.rs` (`Config::reasoning_dialect`, `prepare`)
- `crates/store/migrations/0170_provider_reasoning.sql`
