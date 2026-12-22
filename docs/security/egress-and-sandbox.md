# Egress and sandbox

Status: current as of 2026-12-22, internal review only; no external review yet.

A job has no network by default. The network policy is enforced outside the command, not by reading the command text.

Parent: [docs/README.md](../README.md).
Design source: [7.10 Capabilities, destructive actions, and anti-rogue controls](../plan/implementation-plan.md#710-capabilities-destructive-actions-and-anti-rogue-controls), [7.16 Configurable sandbox rules](../plan/implementation-plan.md#716-configurable-sandbox-rules).

## Implemented baseline (Phase 1)

Every job runs inside a fresh network namespace that holds only a loopback
interface. The wrapper is `unshare --net --map-root-user --` for a normal user and
`unshare --net --` for root. The user-namespace form maps root inside to the
calling user outside, so file permissions are unchanged and no privilege is
gained.

Three rules make it a control:

- The classifier sees the real argument vector. The wrapper is added after the
  decision, so a job cannot hide behind `unshare`.
- The agent probes once per start: it re-execs its own binary inside the
  namespace and tries a TCP connect. A connect that fails is what isolation
  looks like.
- When the probe fails and the mode is `netns`, the job is refused. A machine
  without user namespaces runs nothing rather than running with egress.

`egress: "off"` exists for development and is logged at start. The code is in
`crates/agent/src/egress.rs`.

The nftables rule set inside the namespace and the allowlist policy that opens one address and port pair are built: `crates/agent/src/nft.rs` and `network_allowlist` in the agent config. The `hub` policy is refused until it is implemented.

## Network policy

| Value | Meaning | Approval |
|---|---|---|
| `none` | Loopback only. DNS is blocked. This is the default. | None |
| `hub` | The hub address and port only. | None, for the control channel |
| `allowlist` | Named hosts and ports, with an expiry. | R2 per action |

The type is `aerie_policy::NetworkPolicy`. It is part of the action hash, so a change to the policy invalidates an approval.

## Enforcement

| Platform | Mechanism | Level in v1 |
|---|---|---|
| Linux | Network namespace plus nftables, or a cgroup with nftables | Required (built: network namespace and nftables allowlist) |
| Windows | Windows Filtering Platform for the job token or AppContainer | Planned, not built: `egress::run_probe` reports `isolated: false` on non-Linux, so `wrap_policy` refuses a `netns` job there |
| macOS | Sandbox profile with network deny, or pf rules | Planned, not built: `egress::run_probe` reports `isolated: false` on non-Linux, so `wrap_policy` refuses a `netns` job there |
| FreeBSD | None. The platform is not supported in this version ([ADR 0027](../decisions/0027-freebsd-is-not-a-supported-platform.md)), so a job is refused rather than run with no control | Not supported |

Only Linux has an enforcement mechanism in this build. On Windows and macOS `egress::run_probe` returns `isolated: false` and `wrap_policy` refuses a `netns` job; the mechanisms above are planned. The UI and the doctor show the level that the machine reports. A machine that cannot enforce `none` shows a warning and refuses a job that needs the default level.

## Anti-exfiltration rules

- The control channel and a job use separate network identities.
- The agent records connection attempts, DNS queries, and byte counts.
- The agent redacts secrets from output before the hub stores anything.
- A job has a read volume limit.
- A large read or a large upload raises an alert.
- A protected path is denied before the read starts.

## Sandbox rules

The design in plan §7.16 describes a sandbox rule as data with these fields: identifier, group, title, description, floor flag, default state, platform list, backend list, risk note, and a test fixture. An owner toggles a rule like an editor lint rule, and the design requires an admin step-up and an R3 approval to disable a floor rule. Neither the per-rule catalogue nor the admin step-up and R3 approval for a floor change is built (see [approvals.md](approvals.md#gaps-for-later-phases)).

The built sandbox rules are the agent-config `Rules` in `crates/agent/src/sandbox.rs`: `no_new_privs`, CPU, memory, open-file and process limits, and read-only paths. `validate` refuses an unsafe value, `enforcement()` reports what the host enforces, and the doctor prints that report. The per-rule sandbox catalogue and its assignment table are not built.

## Tests today

- `classifier::tests::unknown_binary_is_r2` proves that an uncertain command does not run as a read.
- `paths::tests::protected_paths_match` proves that a credential path is recognized.
- `paths::tests::persistence_paths_match` proves that a persistence path is recognized.
