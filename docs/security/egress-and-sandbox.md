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
| Linux | Network namespace plus nftables, or a cgroup with nftables | Required |
| Windows | Windows Filtering Platform for the job token or AppContainer | Strongest available |
| macOS | Sandbox profile with network deny, or pf rules | Strongest available |
| FreeBSD | None. The platform is not supported in this version ([ADR 0027](../decisions/0027-freebsd-is-not-a-supported-platform.md)), so a job is refused rather than run with no control | Not supported |

The UI and the doctor show the level that the machine reports. A machine that cannot enforce `none` shows a warning and refuses a job that needs the default level.

## Anti-exfiltration rules

- The control channel and a job use separate network identities.
- The agent records connection attempts, DNS queries, and byte counts.
- The agent redacts secrets from output before the hub stores anything.
- A job has a read volume limit.
- A large read or a large upload raises an alert.
- A protected path is denied before the read starts.

## Sandbox rules

A sandbox rule is data with these fields: identifier, group, title, description, floor flag, default state, platform list, backend list, risk note, and a test fixture. An owner toggles a rule like an editor lint rule.

The floor cannot be disabled without an admin step-up, an R3 approval, and an audit row.

The sandbox rules are built: `crates/agent/src/sandbox.rs` holds `Rules` and `validate`, `enforcement()` reports what the host enforces, and the doctor prints that report. The per-rule sandbox catalogue of plan §7.16 (identifier, group, title, description, floor flag, default state, platform list, backend list, risk note, test fixture) and its assignment table are not built; the built rule fields live in the agent configuration.

## Tests today

- `classifier::tests::unknown_binary_is_r2` proves that an uncertain command does not run as a read.
- `paths::tests::protected_paths_match` proves that a credential path is recognized.
- `paths::tests::persistence_paths_match` proves that a persistence path is recognized.
