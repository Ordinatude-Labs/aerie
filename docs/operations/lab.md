# The lab

Status: **partly built** (§7.49.288). The inventory, the labels, the owner, the access path, the
recorded snapshot baseline, the config hash, the status, and an exclusive lock with a TTL and an owner
are built. **Snapshot records and a baseline pointer are built; taking, restoring, or deleting a VM
or a snapshot is not.** Every resource also reports an explicit **gateway status**: this build
configures no gateway adapter, so a snapshot, restore, or delete through one is refused with
`no gateway adapter configured`. No hypervisor is called from this build, and the section that says
so is not a footnote.

The lab is the fifth slice of the resumed Phase 7 track
([ADR 0047](../decisions/0047-phase-7-is-resumed.md)): the machines, appliances, and directories a
squad's work needs, and who is using each one.

Parent: [docs/README.md](../README.md).

## Each bullet, and whether it is built

| §7.15 bullet | Built? | Where |
|---|---|---|
| Inventory lab resources: build servers, test VMs, appliances, network units, shared directories | **built** | `lab_resources` (migration `0121`); `aerie-hub lab add`, `lab list`; `GET /lab` |
| Each resource has labels, an owner, an access path, a snapshot baseline, a config hash, and a status | **built** | the same row; labels are normalised and sorted, the baseline is **recorded** and not restorable, the config hash is a value a person typed |
| Exclusive resources use a lock with a TTL and an owner. No bot runs on a locked resource | **built, with one limit named below** | the lock is a lease row (`leases`, migration `0037`) named `lab:<id>`; the dispatcher and the job queue refuse work for a locked resource that is a machine |
| Snapshot and restore are `R3`. Deleting a VM, a snapshot, or another user's files is denied by default | **the records are built; the hypervisor half is not** | `lab_snapshots` (migration `0154`) stores a label, a hash, an operator, and a time; `lab restore --label` marks one record as the current baseline. No tool takes, restores, or deletes a VM, a snapshot, or another user's files, because there is no such tool to call |
| Access to lab networks goes through the agent on a gateway machine, with the same policy and approvals. Do not store lab credentials in chat or workspace files | **the credential half and the status are built; no adapter executes** | a resource holds the **name** of a vault entry (`secret_ref`) and the store refuses anything that looks like a value; lab work runs through the ordinary agent, gate, and approvals. `GET /lab` and `lab status` report `gateway.configured: false` with `no gateway adapter configured`, and a snapshot/restore/delete through a gateway is refused (see below) |
| Test evidence is stored as an artifact with provenance: machine, time, command, and operator | **built** | `lab_evidence` references a `verified_artefacts` row; `aerie-hub` has no separate artefact store for it |

**The one limit, stated plainly.** A lock refuses work only where the dispatcher can look, and the
dispatcher's rule is that a target is a **connected machine**. So a resource that is a machine —
`build_server`, `test_vm`, `appliance` — carries the identifier of its enrolled machine, and a live
lock on it refuses every task and job queued for that machine. A `network_unit` or a
`shared_directory` is **not** a machine, cannot carry one, and a lock on it is a visible reservation
that refuses no job. The lock's answer says `enforced: false` in that case, and `lab lock` prints the
same sentence. A reservation that refuses nothing is still worth recording; a reservation that only
looked as if it refused would not be.

## The data

Migration `0121` adds two tables, and migration `0154` adds the snapshot records.

| Table | What it holds |
|---|---|
| `lab_resources` | one row per resource: kind, name, labels, owner, access path, recorded snapshot baseline, config hash, status, the machine it is, and the name of a vault entry |
| `lab_evidence` | one row per piece of test evidence: the resource, machine, command, operator, time, and the **path of the verified artefact** that holds the output |
| `lab_snapshots` (migration `0154`) | one row per snapshot **record**: the resource, a label unique within it, the hash the operator wrote down, who recorded it, when, and when it was marked the current baseline (`0` for a record that is not) |

**The lock is not a table here.** "A lock with a TTL and an owner" is the row `leases` already holds:
`name`, `holder`, `expires_at`, with one statement that takes a lease that has expired or is the
caller's own. A `lab_locks` table would be a second way to hold work back, and the second one is the
one a caller forgets. A resource's lock is the lease named `lab:<resource id>`; `crates/store/src/lab.rs`
names it once, so the lock cannot be taken under one spelling and released under another.

**The fleet hold is a different thing, and stays one.** A fleet hold is an operator's stop: no end,
no owner, and an emergency stop cancels the jobs already running. A lab lock is a booking: it ends by
itself, it names the person who made it, and it **cancels nothing** — a job that is already running is
not stopped by somebody else's later reservation. The two are asked in the same gate, so there is one
answer to "why was this refused" and not two rules that could disagree.

**A lock that outlived its holder is stale, not silently free.** `lab status` and `GET /lab` draw it
as `stale`, with the holder and the time it ended. It refuses no work, and anybody may release it: a
stale row that could not be cleared would be a reminder nobody can put down. Before it ends, only its
holder releases it, and the refusal says so by name.

**Status is readiness, not use.** The status is `ready`, `maintenance`, or `retired`. There is no
`busy`: who is using a resource and until when is the lock, and a second place to say "in use" is a
second answer that drifts. A resource that is `maintenance` or `retired` is not booked.

**A resource leaves the lab by being retired.** `aerie-hub lab retire <name>`, the panel's retire
button, or `POST /lab {"action":"retire"}` sets the status; the row and its evidence stay, and the
lock refuses nothing more. A live lock must be released first, because a resource somebody is using
is not one a second person can take out from under them. `lab restore` returns it to `ready`. This
is a status change on the inventory row: it never deletes the machine or its files.

## The snapshot honesty

§7.15 says "Snapshot and restore are `R3`". This build has no hypervisor, no VM API, and no snapshot
store, so:

- `snapshot_baseline` is a **recorded value** — a commit id, an image digest, a config hash a person
  typed. It is there so two people compare the same starting point. **Nothing in Aerie restores it.**
- `aerie-hub lab snapshot <resource> --label <label> --hash <hash>` writes a **record**: the label,
  the hash, the operator, and the time, in `lab_snapshots`. It does not take a snapshot, read the
  machine, or call its access path.
- `aerie-hub lab restore <resource> --label <label>` **restores nothing on the machine**. It marks
  that record as the resource's current baseline (one record per resource), clears the mark on the
  others, writes the record's hash into `snapshot_baseline`, and audits the decision. The word
  "restore" names the decision a person recorded; it is not a hypervisor call.
- only a resource that is a machine (`build_server`, `test_vm`, `appliance`) and has an access path
  may hold either a record or a baseline mark. A network unit, a shared directory, or a row with no
  access path is refused by name.
- no tool in this build **deletes a VM, a snapshot, or another user's files**. The default is not
  "denied by policy"; it is "there is no such tool to call". Retiring a lab resource is a status on
  the inventory row, not a delete: the hypervisor, if there is one, still holds the machine.
- R3 is where a real snapshot or restore tool would sit when one exists: a tool that can destroy a
  machine's state is exactly the class that needs a card, an approval, and a hash the person saw.
  When such a tool exists it belongs beside the installer tools and behind the same gate, and this
  page will say what it does.

The record is worth having without the hypervisor because it makes two people compare the same
starting point and one decision visible in the audit log. What it must not do is pretend: the answer
from `lab restore --label` says "no hypervisor was called and nothing on the machine changed", and
`aerie-hub lab status` still prints the baseline with "(recorded; nothing restores it)" beside it.

`lab restore <resource>` **without** `--label` keeps its older meaning: it returns a retired or
maintenance resource to `ready`. That is a status change on the inventory row, not a snapshot
restore. Use `--label` for the baseline pointer.

## The rules

| Rule | Where | What a refusal says |
|---|---|---|
| A name is unique and is the handle | `lab::add` | `the lab already has a resource named <name>; its identifier is <id>` |
| A kind is one of the five | `lab::parse_kind` | `<kind> is not a lab resource kind; the kinds are …` |
| A status is `ready`, `maintenance`, or `retired` | `lab::parse_status` | `<status> is not a lab resource status; the statuses are …` |
| Only a machine is a machine | `lab::add` | `a shared_directory is not a machine, so it carries no machine; …` |
| A machine is enrolled before it is named | `lab::add` | `machine <id>: … this hub has no machine by that name; enrol it first` |
| A lock has an owner and an end | `lab::lock` | `a lock needs a positive lifetime in seconds; a lock with no end is a fleet hold` |
| A live lock has one holder | `lab::lock` | `resource <name> is held by <owner> until <time>; …` |
| Only the holder releases a live lock | `lab::unlock` | `resource <name> is held by <owner> until <time>; only <owner> releases it before then` |
| No credentials in a resource row | `lab::looks_like_secret`, `lab::validate_secret_ref` | `the access path looks like a credential (it embeds a password in a URL); store the value in the vault and name it with --secret` |
| A config hash is a hash | `lab::validate_config_hash` | `a config hash is sha256:<hex>, sha1:<hex>, git:<commit>, or a bare hex hash …` |
| Evidence references a verified artefact | `lab::record_evidence` | `artefact <path>: test evidence references a file this hub verified, and it has no record of that one` |
| Evidence names its provenance | `lab::record_evidence` | `a lab resource needs evidence machine` (and command, operator) |
| A snapshot is a machine's record | `lab::require_snapshot_target` | `resource <name> is a <kind>, not a machine; a snapshot records the state of a machine` |
| A snapshot has a reachable access path | `lab::require_snapshot_target` | `resource <name> has no access path, so a snapshot record would name nothing reachable` |
| A snapshot hash is a hash, and not empty | `lab::validate_snapshot_hash` | `a snapshot records a hash of what was there; an empty hash is not a record` |
| A snapshot label is unique on its resource | `lab::record_snapshot` | `resource <name> already has a snapshot labelled <label>; restore it, or record this one under another label` |
| Restore names a record that exists | `lab::restore_snapshot` | `snapshot <label> on resource <name>: record it first with …` |
| A gateway operation needs an adapter | `lab::refuse_gateway_operation` | `no gateway adapter configured: resource <name> has no gateway adapter, because this build declares no adapter protocol and has no hypervisor; <operation> was not attempted and nothing on the machine changed` |
| A gateway operation is one of three | `lab::GATEWAY_OPERATIONS` | `<operation> is not a gateway operation; the operations are snapshot, restore, delete` |

## Credentials

§7.15: "Do not store lab credentials in chat or workspace files." The product already has a secret
broker: a value lives in `vault_entries` (migration `0100`), and a bot asks for it by name and purpose.

A resource holds **`secret_ref`, the name of a vault entry**, never a value. Two things keep that true:

- the grammar of a reference is letters, digits, `-`, `_`, `.`, `/`, and `:` — no `=`, no space, no
  `+` — so an encoded value, a URL with a password, and a `name=value` pair are refused before
  anything else is asked;
- `looks_like_secret` refuses a PEM block, a credential prefix (`ghp_`, `sk-`, `AKIA` …), a
  `name=value` pair, a password embedded in a URL, and a long opaque token. It is applied to the
  access path, the labels, the baseline, the owner, the evidence command, and the reference itself.

This is a **shape** test: a secret is not recognised by its meaning, only by the forms a person
types. It is the reason a row cannot quietly carry one, not a proof that it never could. The value
goes in the vault; the row says which entry.

## Access through the gateway

§7.15 wants lab networks reached through the agent on a gateway machine, with the same policy and
approvals. That is the **existing** boundary, not a new one: a lab machine is an enrolled machine with
an agent, and a command on it is a job that passes the gate, the risk classes, the approvals, and the
container rule. Nothing in this slice adds a path around them, and a resource row does not grant one:
it records where a machine is, not what may be done on it.

What this slice adds to that sentence is the inventory and the reservation, so the person who would
otherwise "just use the build server" can see that somebody else has it.

### The gateway gap, stated

**This build records no gateway adapter and executes nothing through one.** That is a decision, not
an omission. A safe adapter needs one of two things, and neither exists here:

- a hypervisor or VM API that defines what a snapshot, a restore, and a delete do and answers with a
  result the hub can check; or
- a **declared adapter protocol** — an address, a credential, an operation vocabulary, a response
  shape, a timeout, and the policy and approval class each operation takes.

An address plus a credential plus "run this command" is not an adapter. It would be a new host-write
surface with no risk class, no card, and no sandbox question answered, invented to make the word
"snapshot" true. The product already refuses that shape in [ADR 0056](../decisions/0056-a-lab-restore-moves-a-recorded-baseline-pointer.md),
and this section keeps the refusal for the gateway half. **No command runner is added.**

A `lab_gateways` row is not written either, for the same reason: an address, an adapter kind, and a
sealed credential with no consumer would be a secret stored for an execution path that does not
exist. When a declared protocol exists, the row and the adapter belong together, and the adapter
belongs at R3 beside the installer tools and behind the same gate and approval card.

Until then, every resource reports the same status:

```json
"gateway": {
  "configured": false,
  "adapter": "none",
  "detail": "no gateway adapter configured"
}
```

`aerie-hub lab status` prints `gateway    none (no gateway adapter configured)` for each resource.
The three machine operations are refused **by name and without side effects**:

- `aerie-hub lab snapshot <name> --label <label> --hash <hash> --execute` and
  `POST /lab {"action":"snapshot","execute":true,…}` refuse with
  `no gateway adapter configured`; without `--execute`, a snapshot is the record described above.
- `aerie-hub lab restore <name> --label <label> --execute` and
  `POST /lab {"action":"restore","execute":true,…}` refuse the same way; without `--execute`, a
  restore is the recorded baseline pointer.
- `aerie-hub lab delete <name>` and `POST /lab {"action":"delete","name":…}` refuse the same way.
  `lab retire` is how a resource leaves the inventory; it deletes nothing on the machine.

The refusal says the operation was not attempted and nothing on the machine changed. That is the
whole gateway surface in this build: a status a person can read, and a refusal a caller cannot
mistake for an execution. What would unblock it is written down rather than guessed: a declared
protocol with a risk class and an approval, or a hypervisor whose API the hub can call and verify.

## The surfaces

- `aerie-hub lab add <name> --kind <kind> --owner <person> --access <path> [--label …] [--snapshot …]
  [--config-hash …] [--status …] [--machine <id>] [--secret <entry>]` prints the identifier.
- `aerie-hub lab list [--json]` prints one line per resource: name, kind, status, lock state, lock
  holder, machine.
- `aerie-hub lab lock <name> --owner <person> [--ttl-secs N]` takes the lock; one hour by default, at
  most a week. It prints the holder and the end, and says so when the resource is not a machine.
- `aerie-hub lab unlock <name> --owner <person>` releases it.
- `aerie-hub lab snapshot <name> --label <label> --hash <hash> [--operator <person>]` records a
  snapshot value. It prints the record's identifier and says that no hypervisor was called. The
  operator defaults to the installation's owner. `--execute` asks for the machine operation instead
  and is refused with `no gateway adapter configured`.
- `aerie-hub lab restore <name> --label <label> [--operator <person>]` marks that record as the
  current baseline and prints the label, hash, and time. It restores nothing on the machine.
  `lab restore <name>` without `--label` still returns a resource to `ready`. `--execute` asks for
  the machine operation instead and is refused with `no gateway adapter configured`.
- `aerie-hub lab delete <name>` asks to delete through a gateway adapter and is refused with
  `no gateway adapter configured`; `lab retire` is how a resource leaves the inventory.
- `aerie-hub lab status [<name>] [--json]` prints a resource with its baseline, hash, machine, secret
  **name**, gateway status, and lock — including
  `STALE: <owner> took it and it ended at <time>` and
  `gateway    none (no gateway adapter configured)`.
- `GET /lab[?resource=<name>]` answers the inventory, each resource's lock, gateway status, the
  evidence of the named resource, and its snapshot records (`snapshots`, with `baseline` set on the
  current one). Every resource carries
  `gateway: {configured, adapter, detail}`. `POST /lab` takes `add`, `lock`, `unlock`, `retire`,
  `restore`, `snapshot`, `delete`, or `evidence`. `restore` with a `label` moves the baseline
  pointer; without one it sets the status to `ready`. `snapshot` or `restore` with
  `execute: true`, and `delete`, are refused with `no gateway adapter configured`.
- The window gains a LAB panel beside the board, drawing the same rows: name, kind, status, the lock,
  the gateway status ("no gateway adapter"), and the buttons a person uses. Its `snapshots` button
  asks `GET /lab?resource=<name>` and draws each recorded snapshot's label, hash, operator, and time,
  with `baseline` on the record `restore` last pointed at. The panel carries the line "Restore moves
  the recorded baseline pointer; no VM was restored." An answer that omits the `snapshots` array
  says so, rather than drawing "none recorded". The panel is a Slint binding and has **no automated
  test**; what is proved is the `GET` it is painted from and the `POST` its buttons send, through the
  window's own client in `crates/desktop/tests/lab.rs`.
- The Vue web preview draws a **Gateway** column with the same `gateway` answer, so a person reading
  the page cannot mistake an access path for an adapter. The native Slint desktop remains the primary
  client.

**The profile's `lab` toggle bounds all of it.** With it off a read answers no resources and the
sentence "The usage profile hides the lab; Settings → How you work turns it back on. Nothing was
deleted.", and a write is refused in the same words. The toggle hides and deletes nothing: the rows
stay, and turning it back on brings them back.

## The evidence

Store (`crates/store/src/lab.rs`): `an_inventory_row_carries_the_six_things_the_plan_names`,
`a_name_the_lab_already_has_is_refused_and_the_row_is_named`,
`a_resource_cannot_carry_a_value_that_looks_like_a_secret`,
`a_config_hash_is_a_hash_and_a_password_is_not_one`, `a_shared_directory_cannot_claim_a_machine`,
`a_resource_that_names_no_enrolled_machine_is_refused`,
`a_lock_has_an_owner_and_an_end_and_refuses_a_second_holder`,
`a_lock_that_outlived_its_holder_is_stale_and_does_not_refuse_work`,
`a_live_lock_is_released_only_by_its_holder_and_a_stale_one_by_anyone`,
`the_refusal_names_the_resource_the_holder_and_the_end`,
`a_lock_on_a_resource_that_is_not_a_machine_says_it_refuses_nothing`,
`a_machine_resource_without_an_enrolled_machine_is_not_booked`, `a_retired_resource_is_not_booked`,
`evidence_records_machine_time_command_and_operator`,
`evidence_for_an_unverified_artefact_is_refused`,
`evidence_whose_command_looks_like_a_credential_is_refused`,
`a_snapshot_records_a_label_a_hash_a_time_and_an_operator`,
`a_snapshot_needs_a_hash_a_label_and_a_machine`,
`a_snapshot_of_a_resource_with_no_access_path_is_refused`,
`restore_marks_a_recorded_snapshot_as_the_baseline_and_restores_no_machine`,
`a_resource_has_no_gateway_adapter_and_gateway_operations_are_refused`.

Hub: `the_read_names_the_gateway_and_gateway_actions_are_refused`,
`a_task_for_a_machine_that_is_a_locked_lab_resource_is_refused_and_stays_pending`,
`a_stale_lock_does_not_refuse_a_task`. Window client:
`the_lab_route_reads_the_inventory_and_the_lock_the_window_draws`,
`a_snapshot_is_recorded_and_restore_only_moves_the_baseline_pointer` (which also proves the gateway
snapshot/restore/delete refusals end to end), and the hidden-lab and non-machine-lock tests above.
