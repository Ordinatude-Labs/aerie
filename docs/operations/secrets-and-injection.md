# Handing a secret to a program

Status: built and tested.

A program that exchanges a secret for something — a provider token, a signed URL — needs the
secret. Every obvious channel is wrong: an argument is visible in `ps`, an environment variable
is visible in `/proc/<pid>/environ` and inherited by every grandchild, and a file outlives the
process.

So the secret goes down a pipe and the program reads it from a descriptor it inherits.

Parent: [docs/README.md](../README.md).
Decision: [docs/security/threat-model.md, Decisions](../security/threat-model.md#decisions).

## Use it

```bash
# The program reads the secret from file descriptor $AERIE_SECRET_FD.
printf '%s\n' "$OP_TOKEN" | aerie-hub --data-dir /var/lib/aerie inject \
  --provider api.provider.example:443 --allow api.provider.example:443 \
  --secret-stdin -- op read op://private/provider/key
```

| Argument | Meaning |
|---|---|
| `--provider host:port` | What the secret is for. Checked against the allowlist |
| `--allow host:port` | One allowed provider. Repeat for several |
| `--secret-stdin` | Read the secret from standard input. Required |
| `-- <program> [args]` | What to run |

The command prints the program's standard output, writes one `inject.run` audit row naming the
provider, the program, the exit code, and the output size, and exits non-zero when the child
fails.

## The allowlist

The comparison is exact: `api.example.com:443` in the list allows `api.example.com:443` and
refuses `api.example.com:8443`, `api.example.com`, and `api.example.com.evil.test:443`. There is
no suffix match and no wildcard, because a rule that allows a host must not allow a host that
ends with it.

## What the program sees

| Channel | The secret? |
|---|---|
| Argument list | No |
| Environment | No — only the descriptor's number is in `AERIE_SECRET_FD` |
| A file | No |
| A pipe it inherits | Yes, and the pipe closes when the parent has written it |

The test proves all four: the child prints what it reads from the descriptor, counts the
occurrences of the secret in `/proc/self/environ`, and counts them in `/proc/self/cmdline`. The
first is the secret and the other two are zero.

## Resolving from a provider

A provider is a record that turns a reference into a value, so a caller does not hold the
secret. The reference is `secret://<provider>/<path>`; the provider name is the record, and the
path is parsed by that backend.

```bash
# Add a plain file provider that may read the DB vault only.
aerie-hub --data-dir /var/lib/aerie secret add team-file \
  --kind local_file --path /etc/aerie/secrets.env --allow-vault DB

# Add an age file. The identity is the credential and it is read from standard input.
cat /etc/aerie/age-identity | aerie-hub --data-dir /var/lib/aerie secret add team-age \
  --kind age --path /etc/aerie/secrets.age --allow-vault DB --credential-stdin

aerie-hub --data-dir /var/lib/aerie secret list
aerie-hub --data-dir /var/lib/aerie secret check team-age
aerie-hub --data-dir /var/lib/aerie secret resolve secret://team-age/DB/password

# A Vault or OpenBao KV v2 secret. The token is the credential, and the field is
# part of the reference because KV v2 returns an object.
printf '%s\n' "$VAULT_TOKEN" | aerie-hub --data-dir /var/lib/aerie secret add team-vault \
  --kind vault --host vault.internal:8200 --allow-vault DB --credential-stdin
aerie-hub --data-dir /var/lib/aerie secret resolve 'secret://team-vault/DB/app#password'
```

`resolve` prints the provider, the path, and the number of bytes. It never prints the value, so
a resolution is proved without a terminal becoming a copy of the secret.

| Rule | Meaning |
|---|---|
| Allowlist | An entry matches the path exactly or its first segment. Both lists empty resolves nothing |
| Budget | `--rate-limit` resolutions a minute per provider and path, counted in this process |
| Credential | Sealed with the master key, opened only to the backend, never part of a record |
| Audit | `secret.resolved` holds the provider, the kind, the path, and the size; `secret.refused` adds the reason. Neither holds a value |
| Transport | A loopback host is plaintext; a remote host is TLS with the public roots. A remote plaintext target cannot be configured |

A backend that is not built refuses with that reason. The record is still stored, so the record
does not have to be recreated when the backend lands.

The Vault path is `<mount>/<path>#<field>`: the mount is the first segment and the field is
what KV v2 returns inside its object. A Vault check calls `/v1/sys/health` and treats active and
standby as healthy.

The budget is per process, like an API key's bucket: a restart refills it, and two hubs on one
store count separately.

## A subtask that needs a secret

A subtask that needs a secret runs as a job, because a lease delivers to a job's child process. The
hub starts the subtask row, queues one job on the parent turn's machine in the bot's container, and
attaches the job to the row. The job declares the secret; the agent holds it until the owner answers
the same card. The card names the subtask and its kind, and the request carries the subtask
identifier, which the hub checks against the job before a lease exists.

The value reaches only that job's child. Refusal and expiry settle the job as failed with the
owner's sentence, and the subtask row records the failed process. The job's output is redacted
before it leaves the machine, so the subtask model sees the result and never the value. A parent
job and a subtask job never share a lease: the store keys a reusable lease on the job identifier.
[ADR 0063](../decisions/0063-a-subtask-that-needs-a-secret-runs-as-a-job.md).

## What this does not do

- It does not prompt, unlock, or store anything. The caller reads the secret; this hands it
  over.
- It does not restrict what the program does with the secret once it has it. The control is
  that the secret is not in the places a process list, a log, or another process can read.
- It does not refresh anything. A provider that rotates a token needs a caller that runs again.
