# 0016: Secret providers are one interface with several backends

Status: accepted (Phase 4). The age file, the plain local file, and Vault/OpenBao
KV v2 are built; the other network backends are not.

Parent: [docs/README.md](../README.md).

## Context

The plan names several secret sources in §7.21 — `1password`, `vault`, the three cloud
managers, `local_file`, and `env` — but Phase 4 scheduled only 1Password. The owner wants
several password providers, and the free and open-source ones first, so a single-owner
install is not asked to buy a SaaS subscription before it can store a credential.

Every extra backend multiplies the surface that has to be reviewed: a second place to put a
token, a second way to reach the network, a second parser for a reference. The design
answer is one interface and one set of controls, with the backends as data.

## Decision

One `SecretProvider` interface, and every backend implements it:

- `kind()` names the backend.
- `verify()` checks the stored credential and returns the vaults or namespaces it can reach.
- `resolve(reference)` returns one value, or a typed refusal.
- `health()` reports reachability without resolving a value.

The controls are shared and live above the interface, so a backend cannot bypass them:

- The provider record holds an encrypted credential (`secret_providers.config_encrypted`),
  never sent to an agent and never shown again.
- A vault and item allowlist is checked before `resolve` is called.
- A per-provider and per-item rate limit applies.
- A resolution is audited with the reference, the lease, the job, and the result — never the
  value.
- The value goes to the injector, not to the model or the agent logic.

Reference form, as the owner chose: **`secret://<provider>/<path>`**, where `<provider>` is the
name of a configured provider record, not the backend kind. Two Vault servers can therefore
coexist, and the kind is a property of the record. The path is parsed by that backend. An
unknown provider name, an empty path, or a path the backend cannot parse is refused before any
network call.

Reachability, as the owner chose: the hub dials the backend **directly over HTTPS**, with a
per-provider host allowlist, certificate verification, no redirects, a connect and read
timeout, and a response-size cap. A local backend (age file, KeePass) is a file read inside
the hub's data directory and opens no socket.

Backends, in shipping order:

| Order | Kind | Why here |
|---|---|---|
| 1 | `local_age` | No network and no server; proves the allowlist, lease, and injector path |
| 2 | `keepass` | Read-only KDBX 4 in process; same trust boundary as the age file |
| 3 | `vault` | HashiCorp Vault and OpenBao KV v2; HTTP and JSON, testable against a fake server |
| 4 | `bitwarden` | Bitwarden Secrets Manager API; the same fake-server harness |
| 5 | `onepassword` | Service account or Connect; needs the SDK or a Connect server |
| — | `manual`, `local_file`, `env` | The non-network kinds the plan already describes |

No backend shells out to a vendor CLI (`op`, `bw`, `keepassxc-cli`). A value in an argument
vector or a child environment is the failure this feature exists to prevent.

## Consequences

- The store gains `secret_providers` and `secret_provider_health` as §7.21 describes, and a
  migration for both.
- A backend is a module that implements four methods; the policy, audit, and injector code is
  written once.
- Bitwarden support means the **Secrets Manager** API. Vaultwarden is a Bitwarden-compatible
  server for the password manager and does not implement Secrets Manager, so a Vaultwarden
  install is not a free path to this backend. Vault/OpenBao and the file backends are the
  self-hosted free path; this page says so rather than promising a compatibility that would
  fail at setup.
- The 1.0 scope is larger than one provider. The order above lets the feature be usable after
  the first two, and each later backend is additive.

## Alternatives considered

- **1Password only.** Rejected by the owner: it makes a paid service mandatory for a
  secret-storage feature.
- **Per-backend policy and injector paths.** Rejected: every backend would be a separate
  review, and the weakest one would set the standard.
- **Shelling out to vendor CLIs.** Rejected: the value appears in a process environment or an
  argument list.
- **A proxy or connector process.** Rejected by the owner: a second process is a second
  network identity to secure; the hub already holds the credential.

## References

- [Plan 7.21 Human-in-the-loop secret requests](../plan/implementation-plan.md#721-human-in-the-loop-secret-requests)
- [Secrets and injection](../operations/secrets-and-injection.md)
- [Decision 0007](0007-envelope-encryption-and-key-classes.md)
