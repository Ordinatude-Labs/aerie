# 0056: A lab "restore" moves a recorded baseline pointer and restores nothing

Status: accepted. Built in §7.49.333.

Parent: [docs/README.md](../README.md).

## Context

§7.15 inventories lab resources — build servers, test VMs, appliances, network units, shared
directories — with a snapshot baseline, a config hash, and a status. It also puts snapshot and
restore at **R3**. This build has no hypervisor, no VM API, and no snapshot engine. A tool that said
it restored a VM would be a sentence the machine cannot keep.

The build had a typed `snapshot_baseline` and no record of a snapshot, so a person could not name one,
compare two, or say when a baseline was chosen. The guide said restore did not exist, which was true
of a VM restore and also hid the fact that a person can record and choose a baseline.

## Decision

**A snapshot is a record.** `lab_snapshots` (migration `0156`) holds a resource, a label unique
within it, a hash the operator wrote down, the operator, the time recorded, and a `baseline_at` mark.
The hash is a commit id, an image digest, a config hash, or whatever the person typed; the row does
not take, read, or store a VM image. Only a machine kind (`build_server`, `test_vm`, `appliance`) with
an access path may carry a snapshot, because a snapshot of a network unit or a shared directory
records nothing a machine could return to.

**"Restore" means choosing the baseline.** `lab restore <resource> --label <label>` marks the chosen
record as the resource's current baseline, clears the mark on the others, writes the record's hash
into `lab_resources.snapshot_baseline`, and audits the decision. It calls no hypervisor, touches no
file on the access path, and changes nothing on the machine. The word "restore" names the decision a
person recorded; it is not a hypervisor call. `lab snapshot <resource> --label <label> --hash <hash>`
writes a record and takes no snapshot.

**The older status meaning stays separate.** `lab restore <resource>` **without** `--label` keeps its
earlier meaning: a retired or maintenance resource returns to `ready`. That is a status change on the
inventory row, not a snapshot restore. The two are distinguished by the flag, and the guide says
which is which.

**No command runner is invented to bridge the gap.** This build does not run an arbitrary script or
an operator-supplied command to "take" or "restore" a snapshot. A runner would be a new host-write
surface with its own risk class, its own card, and its own sandbox question; it is not a way to make
the word true. The absence is stated in the guide and in `lab status`, which prints the baseline with
"(recorded; nothing restores it)" beside it.

## Consequences

- Two people can compare the same starting point: the baseline is a named record with a hash and a
  time, not a free-text field that silently changes.
- A person reading `lab status` is told the truth about what the pointer is, so a recorded value
  cannot be mistaken for a restorable image.
- The R3 tool that would take, restore, or delete a VM or a snapshot remains unbuilt, and R3 is where
  it would sit when a hypervisor exists.
- A non-machine resource can carry a lock and a record but not a snapshot, and the refusal names the
  kind rather than pretending the record would mean something.
- The lab's evidence rows keep their provenance; a baseline is a decision with an operator and a
  time, not an inference from the machine's current state.

## Alternatives considered

- **Run `virsh`, a cloud API, or an operator command behind "restore".** Rejected: there is no
  hypervisor in the deployment this build can see, and a command runner would be a new host-write
  capability invented to satisfy a word. It would need a risk class, a card, and a sandbox before it
  could exist.
- **Call the typed baseline a snapshot and stop there.** Rejected: a single mutable string cannot be
  named, compared, or shown with who recorded it and when.
- **Store the image bytes in the row.** Rejected: the store is a database, not a VM image store, and
  a row that held an image would be a backup with no restore path.
- **Let a snapshot hang off any resource.** Rejected: a network unit or a shared directory has no
  machine state to record, and a snapshot there would suggest a restore that cannot happen.

## References

- [7.15 Squads, bots, and the board](../plan/implementation-plan.md)
- [§7.49.333 A lab snapshot is a record, not a hypervisor call](../plan/implementation-plan.md#749333-a-lab-snapshot-is-a-record-not-a-hypervisor-call)
- `crates/store/src/lab.rs` (`record_snapshot`, `restore_snapshot`, `require_snapshot_target`)
- `crates/store/migrations/0156_lab_snapshots.sql`, `crates/hub/src/lab.rs`, `crates/hub/src/cli.rs`
- [operations/lab.md](../operations/lab.md) ("The snapshot honesty")
- [ADR 0053: a supervisor assigns work, and it never approves](0053-a-supervisor-assigns-it-never-approves.md)
