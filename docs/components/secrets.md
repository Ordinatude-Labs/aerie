# Secrets

Status: draft.

The agent asks the owner for a secret when a job needs one. The injector writes the value into the child process. The model and the agent logic never see the plaintext.

Parent: [docs/README.md](../README.md).

Decision: [ADR 0016](../decisions/0016-secret-provider-interface.md) — one provider interface,
several backends, and a generic `secret://<provider>/<path>` reference.

## What is built

- Migration `0064` adds `secret_providers` and `secret_provider_health`.
- `crates/store/src/secrets.rs` holds the record, the closed kind set, the
  `secret://<provider>/<path>` parser, the allowlist rule (an entry matches the
  path or its first segment; an empty list denies), the health history, and an
  audit row for every provider change.
- `crates/hub/src/secrets.rs` is the one resolver. It checks the enabled flag, the
  allowlist, and a per-provider and per-path budget of `rate_limit_per_min` in the
  last minute, opens the sealed credential, and writes `secret.resolved` or
  `secret.refused` with the reference, the kind, and the size — never a value.
- Backends: **age file** (an x25519 identity in the sealed credential, decrypted in
  process), **`local_file`** (a `key=value` file), and **Vault/OpenBao KV v2**. `env`
  reads one variable.
- A Vault reference names the field as well, because KV v2 returns an object:
  `secret://<provider>/<mount>/<path>#<field>`. The mount is the first segment and is
  what the vault allowlist matches. The token travels in `X-Vault-Token`; a loopback
  host is reached in plaintext, a remote host over TLS with the public roots.
  `secret check` calls `/v1/sys/health` and treats active and standby as healthy.
- `aerie-hub secret add|list|enable|disable|check|resolve`. `resolve` prints the
  size and never the value; `list` shows the last health status.

## Not built

- The Bitwarden, 1Password, and cloud-manager backends. Each record can be created
  and each reference is refused with the reason `not built`, rather than failing as
  though the credential were wrong.
- The `request_secret` tool and the protocol path from an agent to the resolver.
  The injector exists; the wire between them does not.
- The setup form and the health display in the interface.

## Design source

- [7.21 Human-in-the-loop secret requests](../plan/implementation-plan.md#721-human-in-the-loop-secret-requests)
