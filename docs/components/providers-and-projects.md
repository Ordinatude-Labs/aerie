# Providers and projects

Status: draft.

The owner can register many OpenAI-compatible providers and many keys. A key binding is resolved in a fixed order, and a cross-project key use is refused. Fit detection asks the owner when a request does not match the binding.

Parent: [docs/README.md](../README.md).

## Design source

- [7.4 Model provider crate](../plan/implementation-plan.md#74-model-provider-crate)
- [7.13 Cost-aware model routing](../plan/implementation-plan.md#713-cost-aware-model-routing)

## Presets

The provider form and the first-run wizard offer these presets:

| Preset | Kind | Reasoning dialect | Base URL | Needs a key |
|---|---|---|---|---|
| OpenAI | OpenAI-compatible | `openai` | `https://api.openai.com/v1` | Yes |
| NeuralWatt | NeuralWatt | `openai` | `https://api.neuralwatt.com/v1` | Yes |
| OpenRouter | OpenAI-compatible | `openrouter` | `https://openrouter.ai/api/v1` | Yes |
| Nous Portal | OpenAI-compatible | `openai` | `https://inference-api.nousresearch.com/v1` | Yes |
| Ollama | Ollama | `openai` | `http://127.0.0.1:11434/v1` | No |
| vLLM | OpenAI-compatible | `openai` | `http://127.0.0.1:8000/v1` | No |
| Custom | OpenAI-compatible | `openai` | Your choice | No |

A preset fills the form and writes nothing. Every field stays editable.

## Reasoning dialect

A routine's reasoning effort is one level, but providers read it in different request shapes. A
provider row carries a reasoning dialect:

- `openai` writes the top-level `"reasoning_effort": <level>` key. OpenAI, NeuralWatt, Nous Portal,
  Ollama, vLLM, and Custom start here.
- `openrouter` writes OpenRouter's `"reasoning": {"effort": <level>}` object.
- `omitted` writes no reasoning key, for a strict OpenAI-compatible endpoint that rejects a field it
  does not know.

The dialect is editable on the provider form and on the first-run models step. A person may change
it when they point a row at a different service. The level itself is clamped to the levels the model
supports before the request leaves. The precedence is an operator row, then what the provider
discovered about itself, then the shipped catalog for a known family, then pass-through for a model
none of them names. The catalog is `crates/hub/data/model_reasoning.json`, matched by the longest
model-id prefix without case and checked against OpenAI's 2026 documentation. A level above the top
clamps down, a level below the bottom uses the lowest, a request for `none` on a mandatory model
uses the lowest, and a call that offers tools clamps within the model's tool levels. A model with no
levels omits the key. An empty level uses the record's default. `aerie-hub provider reasoning
set|list|clear` writes and reads an operator row, and `GET /providers` carries the rows a provider
holds. [ADR 0066](../decisions/0066-a-provider-reads-the-reasoning-effort-in-its-own-shape.md)
records the dialect, and
[ADR 0067](../decisions/0067-a-model-s-reasoning-level-is-clamped-from-data.md) records the clamp.

**Custom** accepts any OpenAI-compatible base URL. A provider that is not in this list still works
through Custom. **vLLM** is a loopback example: its default server runs on the same machine, so the
transport rule allows an empty key.

## Model discovery and prices

`Fetch models` asks the endpoint's `/models` route and keeps only models that can answer a chat
request. A row that names a different task in `metadata.capabilities.task`, produces no `text`
output in `architecture.output_modalities`, or reports zero `metadata.limits.max_output_tokens` is
left out. A row with no metadata is kept, because that is the ordinary OpenAI-compatible shape.

When the endpoint publishes `metadata.pricing` in USD and does not mark it to be determined, the
input and output rates become reported rows in `model_prices`. True words in
`metadata.capabilities` are stored as model traits when the model has no existing traits row. A
saved remote provider is refreshed from its own model list when the hub starts, so a row written
before filtering loses its decision models and gains prices. Loopback providers are skipped.

## Open items

- This document is a stub. Fill it from the design source at the phase gate that implements the area.
