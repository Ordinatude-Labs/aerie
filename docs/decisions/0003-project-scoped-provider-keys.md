# 0003: Project-scoped provider keys and ordered binding

Status: draft.

Parent: [docs/README.md](../README.md).

## Context

The owner holds more than one key for the same provider, for example a work key and a personal key. A single global key sends work traffic to the wrong account, mixes billing, and can leak a work conversation into a personal project.

## Decision

Providers and keys are first-class objects. A project binds a key, and the binding resolves in a fixed order:

1. Tool call
2. Task
3. Conversation
4. Bot
5. API key
6. Schedule or trigger
7. Machine
8. Owner default

The most specific binding wins. A locked binding cannot be overridden by a lower level. A request that would use a key from another project is refused.

Fit detection asks the owner when a request does not match the binding. For example, a work bot asked to book a dinner reservation asks whether to keep the work key.

## Consequences

- Keys stay on the hub, encrypted at rest. A key never reaches an agent or a model.
- The hub logs the resolved binding for every model call.
- A model call cannot change policy, capability, or approval behaviour.
- Multiple keys per provider allow a key pool and a rotation path.

## Alternatives considered

- **One global key per provider.** Rejected: wrong-account risk and mixed billing.
- **Key selection by the model.** Rejected: the model cannot be trusted to choose the account that pays.

## References

- [7.4 Model provider crate](../plan/implementation-plan.md#74-model-provider-crate)
- [7.13 Cost-aware model routing](../plan/implementation-plan.md#713-cost-aware-model-routing)
