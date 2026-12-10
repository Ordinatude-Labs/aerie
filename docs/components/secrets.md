# Secrets

Status: draft.

The agent asks the owner for a secret when a job needs one. The injector writes the value into the child process. The model and the agent logic never see the plaintext.

Parent: [docs/README.md](../README.md).

Decision: [ADR 0016](../decisions/0016-secret-provider-interface.md) — one provider interface,
several backends, and a generic `secret://<provider>/<path>` reference.
Decision for a KeePass write: [ADR 0026](../decisions/0026-keepass-write.md) — an explicit command,
an existing or named group, a lock, and a `secret.written` row. The write is not built.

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
  process), **`local_file`** (a `key=value` file), **Vault/OpenBao KV v2**, **Bitwarden
  Secrets Manager**, **1Password Connect**, **Azure Key Vault**, **AWS Secrets Manager**,
  **Google Cloud Secret Manager**, and **KeePass KDBX 4** (read only). `env` reads one
  variable. Every kind in the closed set has a backend, so the resolver's `match` names them
  all and a new kind does not compile until it has one.
- A Vault reference names the field as well, because KV v2 returns an object:
  `secret://<provider>/<mount>/<path>#<field>`. The mount is the first segment and is
  what the vault allowlist matches. The token travels in `X-Vault-Token`; a loopback
  host is reached in plaintext, a remote host over TLS with the public roots.
  `secret check` calls `/v1/sys/health` and treats active and standby as healthy.
- **Bitwarden Secrets Manager** (`secret://<provider>/<secret-id>`). A secret is one
  value, so the reference names no field; the identifier is checked as a lowercase UUID
  before a request is built. The access token travels in `Authorization: Bearer`, never
  in the URL (`crates/hub/src/bitwarden.rs`).
- **1Password Connect** (`secret://<provider>/<vault>/<item>#<field>`). The field is
  matched against a field identifier and then a label, because the two disagree between
  items. The access token travels in `Authorization: Bearer`
  (`crates/hub/src/onepassword.rs`).
- A Bitwarden or 1Password provider is checked as far as a record allows: a host and a
  credential make it `ok`, because neither service has an unauthenticated health endpoint
  and a request that guessed a path would read a secret to prove a token. The first
  resolve proves the token, and its refusal is recorded.
- **Azure Key Vault** (`secret://<provider>/<secret>[/<version>]#<field>`). The credential is
  one JSON object — `{"tenant": "...", "client_id": "...", "client_secret": "..."}` — and the
  host is the vault's host. The resolver asks the tenant for a client-credentials token for
  `https://vault.azure.net/.default`, then reads `GET https://<host>/secrets/<name>[/<version>]?api-version=7.4`
  with `Authorization: Bearer`. A secret without a field returns its value; a secret that holds
  a JSON object needs the field, and both spellings — `#name` and `#/name` — are accepted
  (`crates/hub/src/azure.rs`).
- **AWS Secrets Manager** (`secret://<provider>/<secret-id>[/...]#<field>`). The credential is
  `{"access_key_id", "secret_access_key", "region", "session_token"?, "host"?}`; the host defaults
  to `secretsmanager.<region>.amazonaws.com:443`, and a `host` is what a test points at. The
  request is SigV4 over `X-Amz-Target: secretsmanager.GetSecretValue`, signed by hand over
  `aerie_policy::hmac`, because the request is one signed POST and a client library would be a
  new dependency for one call (`crates/hub/src/aws.rs`).
- **Google Cloud Secret Manager** (`secret://<provider>/<secret>[/<version>]#<field>`). The
  credential is `{"client_email", "private_key_pem"}` — a service-account key, pasted as it comes
  from Google. The assertion is RS256, signed with `ring`, which every binary already links
  through rustls, so this backend added no crate and no advisory. Version `latest` is the default
  (`crates/hub/src/gcp.rs`).
- **KeePass KDBX 4** (`secret://<provider>/<group…>/<entry>#<field>`), read only, for both 4.0 and
  4.1: 4.1 signs the header with an HMAC that 4.0 does not, and the fixture for it was built by
  recomputing the hash and the HMAC in Python over the version-flipped 4.0 file, then checking that
  `pykeepass` opens the result. The path is the
  `#` field syntax of the format itself: everything before the last `#` is the entry's path in the
  database, and what follows it is the field, which may be a standard one (`Title`, `UserName`,
  `Password`, `URL`, `Notes`) or a custom string. The credential is the database password, or
  `{"password": "...", "key_file": "..."}` when the database also needs a key file; an empty
  credential is a database with no password, which KeePass allows. The group is what the allowlist
  matches, as the vault is for Bitwarden. The derivation — Argon2d, Argon2id, or AES-KDF, and now
  a second or more of work by design — runs on a blocking thread, so a resolve cannot stall
  another job's request (`crates/hub/src/keepass.rs`).
- A health check proves what it can afford, and says so. Vault has `/v1/sys/health`; Bitwarden,
  1Password, Azure, AWS, and Google Cloud have no endpoint that answers a credential without work
  the provider bills for and audits, so a check proves the record — a host and a credential that
  parses — and the first resolve proves the credential. KeePass is the one that can do better for
  free: a check reads the signature and the version, so a wrong path, a KDBX 3 file, and a file
  that is not a database are all refused without spending the derivation. It does not spend it,
  because in a 4.0 file the derivation cannot tell a wrong password from a careful forgery, and
  the payload HMAC says both in one sentence.
- `aerie-hub secret add|list|enable|disable|check|resolve`. `resolve` prints the
  size and never the value; `list` shows the last health status.

## Not built

- Writing to a KeePass database. The format is read, not written, and the crate set has no KDBX
  writer: a save would be a hand-written implementation of the encryption format, which
  [ADR 0026](../decisions/0026-keepass-write.md) does not authorize. The record decides the shape a
  write must take when it is built — an explicit command, the entry's existing group or a named one,
  a lock that refuses a concurrent write, an atomic `0600` replacement, and a `secret.written` row
  with the file hash before and after — and states why it is not built.
- An interface that answers a request. The page shows the providers and the queue, and the way to
  answer stays on the command line, because a tab that could allow a secret would put the ability
  into any tab somebody forgot to close.
- A setup token that outlives five minutes or names more than one provider.

## The tool a model calls

This hub is an OpenAI-compatible endpoint: it answers a proposal and the client executes it, so
`request_secret` is a route the client calls rather than a function this process runs. The tool
schema a client offers the model:

```json
{
  "type": "function",
  "function": {
    "name": "request_secret",
    "description": "Ask the owner for a secret that one job needs. Returns a lease and its state. Never returns the value; the job receives it when it runs.",
    "parameters": {
      "type": "object",
      "required": ["machine", "job", "purpose"],
      "properties": {
        "machine": { "type": "string", "description": "The machine whose job needs it." },
        "job": { "type": "string", "description": "The job that needs it." },
        "subtask": { "type": "string", "description": "The subtask whose process needs it, when the job carries one. The hub refuses a value that does not match the job." },
        "reference": { "type": "string", "description": "A secret:// reference, or empty when only the purpose is known." },
        "scope": { "type": "string", "enum": ["fd", "stdin", "file"], "description": "How the value reaches the child. fd is the default." },
        "field": { "type": "string", "description": "The variable that holds the descriptor number or the file path." },
        "purpose": { "type": "string", "description": "One line the owner reads before answering." }
      }
    }
  }
}
```

The client sends the call to `POST /v1/secrets/request` with an API key, and gets back `201` with
`{lease, state, machine, job, subtask, scope, field}`. `GET /v1/secrets/leases/<lease>` reports the state —
`pending`, `granted`, `denied`, `expired`, or `used` — and never the value. The tool's answer to
the model is "secret granted, lease <id>, injected as <scope>", which is the whole of what the plan
allows a model to know (§7.21).

A request for the same secret of the same job is the same lease: the agent asks when the job
reaches the machine, and `aerie_store::secret_leases::reusable` finds the lease the tool already
created, so the owner is asked once and the value delivered for that lease is the one the job
spends.

## The interface panel

`/admin/secrets` is a read: the providers with their kind, host or path, allowlist, and last
health, and the requests that are waiting for an answer with their purpose, machine, job, scope,
variable, and how long they have waited. The page in `ui/src/views/SecretsView.vue` shows both
and, for each waiting request, prints the command that answers it with the lease identifier
filled in.

It does not take a value, and that is a decision and not an omission. The admin routes are reads
because a browser tab is the easiest thing in this system to leave open; a field that accepted a
secret would put the value in a tab's memory and its history, and a button that answered a
request would put the ability to allow a secret into any tab somebody forgot to close. The
operator runs `aerie-hub secret lease allow <id> --value-stdin` instead, and the audit chain
names who allowed it.

The same reason is why the page does not answer a request: a button that allowed a secret would
put the ability to allow one into any tab somebody forgot to close.

Adding a provider is different, because it can be done without handing that ability to the tab. It
is the one write the surface accepts, and it requires a **setup token** issued where the operator
already is ([ADR 0021](../decisions/0021-provider-setup-token.md)):

1. `aerie-hub secret setup-token <name> --kind <kind>` prints one value, once, at the hub's
   terminal. The row holds its SHA-256 (migration `0082`), so a copy of the database is not a set of
   working tokens.
2. The token names the provider **and** the kind, is spent exactly once by a conditional `UPDATE`,
   and lives five minutes. Two tabs submitting at the same moment cannot both succeed, and a token
   for `vault` cannot add an `age` provider.
3. `POST /admin/providers` requires the admin key and the `X-Aerie-Setup-Token` header. The
   credential is sealed with this hub's master key before the row is written, and the answer carries
   the provider's public fields and never the credential.
4. `ProviderForm.vue` is behind an "Add a provider" button, cannot be sent without a token, and
   wipes its copy of the credential when the hub accepts.

So a tab on its own still adds nothing. What changed is that the operator no longer has to leave the
browser to type a long command; the decision ADR 0016 made is the same one.

## A secret that a job needs

A job declares what it needs and the owner answers, so no value is ever in a job row, a
queue, a log, or a model's context.

1. `aerie-hub run --machine <id> --secret '<reference>[:<scope>[:<field>]]' -- <argv>` stores
   the declaration on the job row. The reference is checked as a `secret://` reference and the
   scope is checked here, so a declaration this build cannot honour is refused before a machine
   is woken. The scopes are `stdin`, `fd`, and `file`.
2. When the job reaches the machine, the agent sends `secret.request` and **does not start the
   process**. The hub records a `pending` lease (migration `0079`) and answers `pending`.
3. `aerie-hub secret lease list` shows what is waiting; `secret lease allow <id>
   --value-stdin` seals a typed value with the master key, and `--reference <ref>` resolves a
   reference through the one resolver instead. `secret lease refuse <id> --reason` records a no.
4. The next dispatcher tick sends `secret.answer` with the value on the session the agent
   authenticated, once: the delivery is written to the row before the frame is sent.
5. The agent places the value, one of three ways:
   - `fd` — an inherited descriptor. The read end of a pipe is created **without** `CLOEXEC`, so
     it survives `exec`; the value is written and the write end closed before the spawn, and the
     descriptor's *number* travels in the variable the declaration names. The child reads
     `cat <&$AERIE_SECRET_FD`. This is plan 7.21's first preference and it needs no `unsafe`:
     the descriptor keeps the number the kernel gave it, and the child is told what that number
     is instead of being made to assume 3.
   - `stdin` — the child's standard input, a pipe that is written and closed.
   - `file` — a `0600` file under `<data-dir>/secret-files`, with its path in the variable the
     declaration names. The file is deleted when the job ends.
6. The agent sends `secret.used`, audits `secret.injected` with the reference, scope, and size,
   and the hub marks the lease `used` and drops its sealed copy.

A lease is single use: `used_at` is written once, a lease that was not delivered cannot be
spent, and one machine cannot spend another machine's lease. An owner who does not answer in
two minutes does not hold the machine: the job fails with that sentence.

## A secret that a subtask's job needs

A subtask that needs a secret runs as a job, so the same lease and the same injector apply. The
hub starts the subtask, queues one job on the parent turn's machine in the bot's container, and
attaches the job to the subtask row. The job declares the secret; the agent sends
`secret.request` with the subtask identifier the job carries, and the hub checks it against the
job before a lease exists. The card shows the subtask and its kind, and `GET /window/subtasks`
names the machine and job the subtask ran in.

The value reaches only that job's child. A refusal or an expiry settles the job as failed with the
owner's sentence, and the subtask records the failed process. The parent and the subtask have
different job identifiers, so they never share a lease. The subtask model sees the redacted process
output, never the value. [ADR 0063](../decisions/0063-a-subtask-that-needs-a-secret-runs-as-a-job.md).

Of the three, `fd` is the one to reach for: it leaves the child's standard input free, it puts
nothing on disk, and the value is the only thing on that descriptor.

## Redaction of the value

A child that prints its own input defeats every other rule, so the value is removed from the
job's output before anything sees it: `crates/agent/src/redact_value.rs` scans each chunk of
standard output and standard error before the chunk is stored or sent, and replaces the value
with `[REDACTED]`.

- The forms removed are the ones a program produces without trying: the raw bytes, hexadecimal
  in either case, base64 with and without padding, base64url, and percent-encoding in either
  case. A form nobody writes by accident — a custom alphabet, ROT13 — is not covered, and the
  module says so rather than implying a guarantee it cannot keep.
- A value can be split across two reads, so the redactor holds back the last `longest form - 1`
  bytes of each chunk and emits them once the next chunk shows what follows. This is the case a
  per-chunk scan misses, and it is the one that matters: a 64-byte key arriving as two 32-byte
  reads is exactly how a program emits it.
- The raw form is removed for any value of two bytes or more; the encoded forms are added from
  eight bytes, because a six-byte hex form of a three-byte value appears in unrelated text often
  enough that redacting it would destroy the output of a job that never printed anything.
- A form longer than 4 KiB is not used as a pattern: the tail of every chunk waits for the
  longest pattern, so a pattern is also a delay. A value that large belongs in the file scope.

A chunk that had something removed is marked `redacted` on the wire, so the hub and the
interface can say that the output is not the whole of what the child printed.

## Design source

- [7.21 Human-in-the-loop secret requests](../plan/implementation-plan.md#721-human-in-the-loop-secret-requests)
