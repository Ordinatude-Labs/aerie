# Doctor

Status: implemented for the hub and the agent.

The doctor checks the host before and after a change. It reports a readable
finding and a suggested fix. It refuses an unsafe bind or a weak secret. It
changes nothing: no file, no key, no row.

Parent: [docs/README.md](../README.md).

## Design source

- [7.9 Guided installer and Tailscale onboarding](../plan/implementation-plan.md#79-guided-installer-and-tailscale-onboarding)

## Commands

```sh
aerie-hub doctor
aerie-hub doctor --json

aerie-agent doctor --config /etc/aerie/agent.json
aerie-agent doctor --config /etc/aerie/agent.json --json
```

The exit code is the contract:

| Code | Meaning |
| --- | --- |
| 0 | No check failed. A warning may be present. |
| 1 | At least one check failed. |

A warning does not fail a run, because a warning is a decision the operator may
already have made: a machine that is not yet enrolled, or a root list that is
empty on purpose.

## The report

The text report aligns the check name, the state, and the detail. A fix goes on
the line below, indented under the same column:

```text
data-directory       pass  /var/lib/aerie with mode 700
identity             warn  this machine is not enrolled
                           fix: run `aerie-agent enrol --hub <url> --token-stdin` with a token from the hub
egress               pass  a job in the namespace cannot reach the network

7 checks, 0 failed, 1 warned
```

`--json` prints the same findings as an array of `{"check": {"name", "state",
"detail"}, "fix"}`. A script reads the array; it must not parse the text.

## What the hub checks

| Check | Passes when |
| --- | --- |
| `schema` | The migrations applied to the database are current. |
| `owner` | The owner account exists. |
| `master-key` | The master key unwraps through the selected method. |
| `recovery-key` | The recovery envelope exists. |
| `audit-chain` | The hash chain verifies from the first row. |
| `policy-bundle` | The embedded bundle parses, and it prints the version and the hash. |
| `admin-channel` | The listener owns `admin.sock` at mode `0600`. A missing listener warns, and a socket that another user can open fails. |
| `machines` | It prints how many machines are enrolled and how many are revoked. |
| `tailscale` | The daemon runs, MagicDNS resolves, no Funnel mapping is active, and the HTTPS certificate is enabled. |

The doctor refuses a missing database with `NotFound`. It never creates one, so
a mistyped path cannot make an empty store that looks healthy.

## What the agent checks

| Check | Passes when |
| --- | --- |
| `config` | The config file parses. |
| `config-values` | The hub URL uses `wss://` or loopback, and no root is empty. |
| `data-directory` | The directory exists with mode `0700`. |
| `identity` | The identity file is present, mode `0600`, and it loads. An absent file warns. |
| `egress` | The probe cannot open a socket inside the job namespace. |
| `roots` | Every allowed root exists. |
| `policy-bundle` | The embedded bundle parses, and it prints the version and the hash. |

The egress check starts a real job namespace and tries a real TCP connect. It is
the only check with a side effect, and the side effect is a child process that
exits.

## Not implemented yet

These checks are in the design and not in the build. They are listed here so
that a reader does not trust a report that says all is well.

- The hub does not test the provider with a call, and it does not report that
  the OpenAI-compatible API is disabled.
- The agent does not complete a TLS handshake with the hub, and it does not
  read the tailnet status. Both need the Phase 3 transport work.
- The agent does not open a PTY to prove that the service user can.
- The agent does not compare its policy bundle to a version that the hub sends.
- The hub prints an ACL checklist instead of reading the tailnet ACL, because
  the API does not expose the applied policy.
- The backup check reports the last copy and whether a restore drill succeeded,
  but the drill is recorded by a restore, and `scripts/drill.sh` runs against a
  temporary store, so it does not record one for the live hub. An operator who
  never restores sees the warning, which is the honest answer: a copy nobody has
  restored is a copy nobody has tested.
- Nothing checks that the last backup succeeded. A backup that wrote its record
  succeeded at copying; whether the copy is usable is the drill's answer.

## Adding a check

Add a `Finding` to the report in `crates/hub/src/cli.rs` or
`crates/agent/src/doctor.rs`. A check that cannot give a useful fix passes an
empty string, and the fix line is then omitted. Do not add a check that needs a
write: the doctor must be safe to run against a live hub.
