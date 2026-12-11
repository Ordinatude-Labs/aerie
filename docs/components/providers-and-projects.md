# Providers and projects

Status: draft.

The owner can register many OpenAI-compatible providers and many keys. A key binding is resolved in a fixed order, and a cross-project key use is refused. Fit detection asks the owner when a request does not match the binding.

Parent: [docs/README.md](../README.md).

## Design source

- [7.4 Model provider crate](../plan/implementation-plan.md#74-model-provider-crate)
- [7.13 Cost-aware model routing](../plan/implementation-plan.md#713-cost-aware-model-routing)

## Presets

The provider form and the first-run wizard offer these presets:

| Preset | Kind | Base URL | Needs a key |
|---|---|---|---|
| OpenAI | OpenAI-compatible | `https://api.openai.com/v1` | Yes |
| NeuralWatt | NeuralWatt | `https://api.neuralwatt.com/v1` | Yes |
| OpenRouter | OpenAI-compatible | `https://openrouter.ai/api/v1` | Yes |
| Nous Portal | OpenAI-compatible | `https://inference-api.nousresearch.com/v1` | Yes |
| Ollama | Ollama | `http://127.0.0.1:11434/v1` | No |
| vLLM | OpenAI-compatible | `http://127.0.0.1:8000/v1` | No |
| Custom | OpenAI-compatible | Your choice | No |

A preset fills the form and writes nothing. Every field stays editable.

**Custom** accepts any OpenAI-compatible base URL. A provider that is not in this list still works
through Custom. **vLLM** is a loopback example: its default server runs on the same machine, so the
transport rule allows an empty key.

## Open items

- This document is a stub. Fill it from the design source at the phase gate that implements the area.
