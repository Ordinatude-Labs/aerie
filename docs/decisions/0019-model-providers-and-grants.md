# 0019: A model provider is a per-user record, and sharing is a grant

Status: draft, not built.

Parent: [docs/README.md](../README.md).

## Context

Today the hub talks to one model provider, and its address, model, and key come from the
environment (`AERIE_BASE_URL`, `AERIE_MODEL`, and a key). That is right for one person and wrong
for a team in two ways.

The first is ownership. §7.45.7 says every member brings their own keys, and sharing means
granting use and never copying a secret. An environment variable is not owned by anybody, so a
call made with it cannot be attributed, capped, or revoked per person.

The second is that a grant needs something to point at. §7.45.7 says a provider grant names a
*provider instance*, an allowed model list, a purpose, a token or cost cap, and an expiry. That
requires a row for the instance, and there is none.

## Decision

A **model provider** is a row owned by one user: a name, a kind (`openai-compatible`, `ollama`,
`neuralwatt`), a base URL, a sealed credential, and the models it may serve. A credential belongs
to one user and one provider; it is encrypted with the master key under its own class and it is
released only to the broker, never to a model and never to another user's job.

A **provider grant** is a row from a grantor to a grantee (a team or one member), naming one
provider, an allowed model list, an allowed purpose list, a daily and a monthly token cap, a
monthly cost cap, and an expiry. A grant can be narrow: one instance, one model, one purpose.

The router evaluates, in this order: project policy, then the grant, then the call. A model that
is not in a grant is unavailable to that user even when the provider lists it. Caps are hard: at
100 percent the call is refused and the refusal names who to ask for more.

The environment variables stay, and they mean *the installation's own provider*: a provider row
with no owner, used by the owner account and by anything that runs before accounts exist. That
keeps a single-account installation working with no migration of its settings, and it gives the
grant table a row to point at when the operator is the only grantor.

## Consequences

- A call is attributable before it is made, because the payer is the credential's owner and not
  the hub.
- Cost attribution does not need a shared secret: `cross_user_calls` records the paying member,
  the model, the tokens, and the estimated cost, and the grant totals reconcile against the
  provider's usage report where one exists.
- Revoking a grant stops new calls immediately. A running call is not killed unless the grant
  says so, which is a field rather than an assumption.
- The router never substitutes a grantee's expensive model for a cheaper granted one without
  recording why, because a silent substitution is a spend the grantor did not approve.
- Two new tables and one new broker path, and the environment provider becomes a row so there is
  one code path rather than two.
- A grant with no cap or no expiry is refused, for the same reason a standing approval is: an
  unbounded grant is a decision nobody revisits.

## Alternatives considered

**One shared installation key with per-user accounting.** Simpler, and it fails the rule that
matters: the key would be usable by everybody, so a member could spend another member's budget
and the audit would show a call without an owner.

**Per-request client keys, as in ADR 0013.** That record chose the opposite for the pass-through
API and for a good reason: a client key selects nothing. A team member is not a client, and their
credential has an owner, a purpose, and a cap.

**Copying the credential into the grantee's row.** It reads as sharing and it is copying: two
rows hold the secret, two rows can leak, and revoking one leaves the other.

## References

- Plan §7.45.7 (per-user provider credentials and grants) and §7.45.8 (access requests).
- ADR 0005 (federated teams), ADR 0007 (envelope encryption and key classes).
- ADR 0013 (a pass-through request goes to the configured provider).
