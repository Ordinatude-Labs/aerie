# 0021: Adding a provider from the interface needs a token issued at the hub's terminal

Status: accepted (Phase 4), built in §7.49.176. It revises the "the setup form is not built"
paragraph of [ADR 0016](0016-secret-provider-interface.md) and keeps its reason.

Parent: [docs/README.md](../README.md).

## Context

[ADR 0016](0016-secret-provider-interface.md) decided that a provider is a record with a backend,
and that the interface shows providers and pending requests without taking a value. The admin routes
are reads, and the reason is not laziness: a browser tab is the easiest thing in this system to
leave open, and the two writes that matter are *handing over a value* and *deciding where a value
may come from*. Adding a provider is the second kind — a tab that could add one could point every
later request at somebody else's host and never be seen doing it.

Phase 4's row stayed `partial` for exactly that: every backend was built and a provider could only
be added from the hub's command line.

## Decision

**The form exists, and a tab on its own still cannot add a provider.**

- `aerie-hub secret setup-token <name> --kind <kind>` prints one value, once, at the hub's own
  terminal. It is not stored: the row holds its SHA-256 (`secret_setup_tokens`, migration `0082`).
- The token names the **provider** and the **kind** it may create, so a token for `vault` cannot add
  an `age` provider.
- It is spent exactly once. The spend is a single conditional `UPDATE`
  (`… WHERE token_hash = $1 AND provider = $2 AND kind = $3 AND used_at IS NULL AND expires_at > $4`),
  so two tabs submitting at the same moment cannot both succeed.
- It lives five minutes. Long enough to paste, short enough that a token left in a shell history is
  worth nothing by the time anybody finds it.
- `POST /admin/providers` is the one write on the HTTP admin surface. It requires the admin key
  **and** the `X-Aerie-Setup-Token` header.
- The credential in the body is sealed with this hub's master key before the row is written, and the
  answer carries the provider's public fields and never the credential. The page wipes its copy of
  the credential when the hub accepts.

## Consequences

- The decision ADR 0016 made — a tab alone cannot decide where a value comes from — is unchanged.
  What changed is that the operator no longer has to leave the browser to type a long command: they
  run one short one, on the machine they are already at, and paste six words.
- A hub with no master key refuses the write rather than creating one. A hub that lost its key and
  quietly started a new one would orphan every sealed credential it holds.
- The token is a second factor and not a password. It does not authenticate a person; the admin key
  does that. It authorises **one** decision, once, for five minutes.
- A leaked token is worth one provider of one kind, and the provider it creates is visible on the
  page that listed it before.
- The command line remains the only way to add a provider when there is no browser, and it is
  unchanged.

## Alternatives considered

- **Make `/admin/providers` an ordinary authenticated write.** Rejected: it is the decision ADR
  0016 exists to prevent, and an admin key is a long-lived value in a tab.
- **A confirmation dialog.** Rejected: a dialog is answered by the same tab that asks.
- **A token in the URL.** Rejected: a URL is in the history, in the referrer, and in every proxy log.
- **A token bound only to the kind.** Rejected: a token for "some provider" would let a mistyped
  form overwrite a name that already exists.
- **Keeping the command line only.** Rejected on the grounds of the row: the feature was asked for,
  and the reason it was refused can be answered without weakening it.

## References

- [ADR 0016](0016-secret-provider-interface.md)
- [Secrets](../components/secrets.md)
- Plan [§7.49.118](../plan/implementation-plan.md#749118-secret-providers),
  [§7.49.176](../plan/implementation-plan.md#749176-the-form-that-needed-a-token-from-elsewhere)
- `crates/store/src/secret_setup_tokens.rs`, `crates/hub/src/admin_api.rs`, `ui/src/components/ProviderForm.vue`
