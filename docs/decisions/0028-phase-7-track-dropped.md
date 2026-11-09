# 0028: The Phase 7 optional track is dropped for this version

Status: accepted, and **superseded in part** by [ADR 0047](0047-phase-7-is-resumed.md) on
2026-11-09: the owner resumed the track. The refusals in this record — no squad page for a solo
user, no second way to write a bot row, no change to the container or the gate, no mobile track —
still stand, and the text below is unchanged. This record closes a track and carries no code.

Parent: [docs/README.md](../README.md).

## Context

Phase 7 is the optional track "Bot squads, routines, shared workspace, and integrations". It holds
fourteen work packages: usage profiles and feature toggles, the squad and bot model, agent
messaging, the supervisor loop and task board, the shared workspace, memory, handoff and timeline,
routines, the secret broker and `request_secret`, the secret providers, the lab and exclusive
resource locks, the connector interface and the integrator role, standing rules and domain packs,
and the pages for all of it. The track exists because one bot is not enough for a week of parallel
work. Release 1.0 can ship without it because the product defaults to Solo: one bot with tools, one
conversation, and one task at a time. The gates in §12 apply only when a person enables the track.

The phase table had no status section for Phase 7, so issue #7 read the omission as "nothing of this
track is built". That premise is stale in part. The audit in
[phases.md](../plan/phases.md#phase-7-status) checks each package against the tree:

- **Two packages are delivered under other phases.** The secret broker with short-lived leases and
  `request_secret` is Phase 4 work under plan §7.21. The secret providers and the injector are Phase
  4 work under the same section and [ADR 0016](0016-secret-provider-interface.md).
- **Three packages are partly delivered.** The schedule engine of the routines package is Phase 9
  work under plan §7.27. The inbound half of the connector interface is the trigger poll in the same
  phase. The plugin manifest reserves two domain-pack kinds, from the Phase 10 registry.
- **Nine packages are absent.** There is no bot, squad, squad role, message thread, supervisor, task
  board, versioned workspace, memory store, handoff record, lab inventory, resource lock, outbound
  connector, integrator queue, or standing-rules engine, and no page for any of them.

A package list where nine of fourteen are absent is not a phase that waits for a window. It is a
decision that nobody had written down.

## Decision

**The Phase 7 track is dropped for this version.** The row is a decision and not a deferral: nothing
of the nine absent packages is scheduled, and no later version is promised.

The two delivered packages stay. They are not Phase 7 work in effect, because their phases built
them and their rows own them:

1. **The secret lease broker.** `crates/hub/src/secret_leases.rs` and
   `crates/store/src/secret_leases.rs` hold a lease with a lifetime of at most one hour (five
   minutes by default), one delivery, one use, and a sealed value that the hub drops when the job
   reports it used. The `request_secret` route and `SecretsView.vue` are part of the same path.
2. **The secret providers and the injector.** Eleven provider kinds behind one interface, an allowlist, a
   minute budget, and the `fd`, `stdin`, and `file` scopes. The KeePass write stays out by
   [ADR 0026](0026-keepass-write.md).

The three partly built packages stay as they are. The schedule engine keeps its cron rules in an
IANA zone, its idempotent firing, its pause and resume, and its failure auto-pause. The trigger poll
keeps its cursor, its sealed credential, and its refresh. The plugin registry keeps its two reserved
pack kinds. This record does not expand any of them, and it does not claim a routine object, a
connector that writes, or a domain pack that a person can enable.

## Consequences

- A user does not get a squad, a squad role, a second bot, a task board, a shared workspace, memory
  with citations, a handoff timeline, a routine that carries a prompt and a budget cap, a lab
  inventory, an exclusive resource lock, an outbound connector, an integrator queue, a standing
  rule, a domain pack, or a page for any of them. The interface is the six pages that exist — home,
  chat, security, teams, secrets, and the desktop session — plus first-run setup.
- The only profile is Solo. There is no switch to hide.
- Nothing is lost from this version. The secret path, the scheduler, the triggers, the plugin
  registry, the policy engine, and the approval path keep their own rows and tests. No migration,
  table, or history is removed, because none of the absent packages ever wrote one.
- The optional track no longer blocks Phase 12. The summary table said "when the optional Phase 7 or
  Phase 11 tracks are enabled, they must also be complete"; Phase 11 keeps that condition, and Phase
  7 no longer has one.
- Long-term memory is also a work package in the Phase 3 section, and Phase 3's status table has no
  row for it. This record does not close that gap: memory is not in 1.0, and a later record that
  builds it starts from the Phase 3 package and the rules in §7.35.
- Issues #7 and #29 close. Issue #7 says the plan may record the track as dropped with a reason,
  and this record is that reason.

## Alternatives considered

- **Build the whole track against its §12 gates.** Rejected. It is fourteen packages, a new runtime,
  a new store schema, an outbound write path, and a set of pages, and its own gate needs a squad, a
  lab machine, an equipment connector, and an approval refusal that a person watches. This version
  is at the release phases, and the plan calls the track optional.
- **Build the squad and board packages only.** Rejected. The board, the messaging, the workspace,
  the handoff, and the supervisor all read the bot and role model, which is the largest absent
  package. A board without roles is the task queue that `crates/store/src/tasks.rs` already holds.
- **Build the lab and connector packages only.** Rejected. A lab lock is useful only to a bot that
  competes for it, and an outbound connector with no integrator role and no standing rule is the
  external writer that §7.15 exists to gate.
- **Keep the track as a deferral.** Rejected. "Deferred" claims a later version will build it.
  Nothing has shown a host, a user, or a requirement that needs it, and a decision states the state
  as it is.
- **Absorb every package into an existing phase.** Accepted as the effect for the two delivered
  packages and the three partial ones, because each already sits in a phase row. Rejected for the
  rest, because each of them needs the role model that no phase owns.
- **Delete the design.** Rejected. The §12 section and §7.15, §7.19, §7.27, and §7.30 are the input
  a later record needs, and a dropped track keeps its design.

## References

- Plan [§12 Phase 7](../plan/implementation-plan.md#phase-7-bot-squads-routines-shared-workspace-and-integrations-optional-track),
  and §7.15, §7.19, §7.21, §7.27, and §7.30
- [Phases.md, Phase 7 status](../plan/phases.md#phase-7-status), and the Phase 4 and Phase 9 status
  tables
- [ADR 0016](0016-secret-provider-interface.md) and [ADR 0026](0026-keepass-write.md), which own the
  secret path this record keeps
- [ADR 0024](0024-desktop-app-out-of-scope.md), which is the same shape of record for another
  optional item
- Issues #7 and #29
- Row 236 of plan §7.49.2, and §7.49.208
