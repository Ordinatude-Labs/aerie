-- The lab: the machines, appliances, and directories a squad's work needs, and who is using each.
--
-- §7.15, "Lab topology and exclusive resources": "Inventory lab resources: build servers, test VMs,
-- appliances, network units, and shared directories." and "Each resource has labels, an owner, an
-- access path, a snapshot baseline, a config hash, and a status." One row is one resource, and this
-- migration is those six columns and nothing that runs a hypervisor.
--
-- # The lock is not a table here
--
-- "Exclusive resources use a lock with a TTL and an owner." A TTL with an owner is exactly the row
-- `leases` (migration `0037`) already holds: `name`, `holder`, `expires_at`, with an upsert that
-- takes a lease that has expired or is the caller's own. A `lab_locks` table would be a second way
-- to hold work back, and the second one is the one somebody forgets to check. So a resource's lock is
-- the lease named `lab:<resource id>` (`crates/store/src/lab.rs` names it once). The lock's owner is
-- the lease's holder, the lock's end is its expiry, and a lock that outlived its holder is a row
-- whose `expires_at` has passed — visible as stale, and not honoured.
--
-- # `machine_id` is the binding to work, and it is empty for things that are not machines
--
-- The dispatcher's rule (`crates/hub/src/dispatch.rs`) is that a target is a **connected machine**.
-- A resource lock can refuse work only where that rule looks, so a resource that is a machine names
-- the machine row it is (`machine_id`); `lab::refusal_for_machine` is then checked in the same gate
-- the fleet hold is. A network unit or a shared directory is not a machine, so it carries no
-- `machine_id`, and a lock on one is a visible reservation that refuses no job — the route and the
-- command line say so in the answer rather than implying an enforcement that does not exist.
--
-- # `secret_ref` is a reference, never a value
--
-- §7.15: "Do not store lab credentials in chat or workspace files." The product already has a secret
-- broker (`vault_entries`, migration `0100`); a resource holds the **name** of a vault entry and the
-- column is validated in code to a shape a secret value cannot have. A password in this column would
-- be a credential in a store row that the window draws.
--
-- # `snapshot_baseline` is recorded, not restorable
--
-- "Snapshot and restore are R3." Aerie has no hypervisor, no VM API, and no snapshot store. This
-- column is a value a person typed — a commit id, an image digest, a config hash — written down so
-- two people compare the same starting point. Nothing in this build restores it, and no tool deletes
-- a VM. The guide says so, and the plan says where such a tool would sit when one exists (R3).
--
-- # Status is readiness, and there is no `busy`
--
-- `status` is `ready`, `maintenance`, or `retired`. It is not `busy`: who is using a resource and
-- until when is the lease, and a second place to say "in use" is a second answer that drifts. Status
-- is validated in code, for the reason migrations `0114` and `0118` learned: SQLite cannot widen a
-- `CHECK`, and a CHECK on a `status` that will outlive this build is a schema change away from a
-- migration that cannot run.
CREATE TABLE lab_resources (
    id                TEXT PRIMARY KEY,
    -- `build_server`, `test_vm`, `appliance`, `network_unit`, `shared_directory`. Validated in code.
    kind              TEXT NOT NULL,
    -- The handle a person types in the other commands, unique across the lab.
    name              TEXT NOT NULL,
    -- Comma-separated, lowercased, sorted, and de-duplicated on write. A label is a word on a row,
    -- not a relation, so a second table would be a join for a five-word list.
    labels            TEXT NOT NULL DEFAULT '',
    -- The person answerable for the resource, in the words they use for themselves.
    owner             TEXT NOT NULL,
    -- How to reach it: `ssh build01.lab`, `https://pdu-3.lab`, `/srv/lab/shared`. Not a credential.
    access_path       TEXT NOT NULL,
    -- The starting point a person wrote down. Nothing restores it; see the header.
    snapshot_baseline TEXT NOT NULL DEFAULT '',
    -- A hash a person typed, `sha256:…` or a commit id. Kept so a change is visible, not computed.
    config_hash       TEXT NOT NULL DEFAULT '',
    -- `ready`, `maintenance`, or `retired`. Validated in code.
    status            TEXT NOT NULL DEFAULT 'ready',
    -- The enrolled machine this resource is, or empty when it is not a machine. Validated in code to
    -- the kinds that are machines, and to a row that exists in `machines`.
    machine_id        TEXT NOT NULL DEFAULT '',
    -- The **name** of a `vault_entries` row. A value is refused by `lab::validate_secret_ref`.
    secret_ref        TEXT NOT NULL DEFAULT '',
    created_at        BIGINT NOT NULL,
    updated_at        BIGINT NOT NULL,
    UNIQUE (name)
);

CREATE INDEX lab_resources_kind ON lab_resources (kind, name);
CREATE INDEX lab_resources_machine ON lab_resources (machine_id);

-- Test evidence with provenance: which machine ran which command, when, under whose hand.
--
-- "Test evidence is stored as an artifact with provenance: machine, time, command, and operator."
-- The artefact itself already has a home: a file whose SHA-256 and signature this hub checked is a
-- row in `verified_artefacts` (migration `0013`), and `aerie-hub artefact verify` writes it. This
-- table does not copy that hash or that path into a second store — it **references** the verified
-- row, so the file's provenance is the hash this hub computed and the four fields here say who ran
-- what against which resource. An evidence row whose artefact this hub has not verified is refused.
CREATE TABLE lab_evidence (
    id            TEXT PRIMARY KEY,
    resource_id   TEXT NOT NULL REFERENCES lab_resources (id),
    -- The machine the command ran on, as the operator names it.
    machine       TEXT NOT NULL,
    -- The command, verbatim. A credential in it is refused by `lab::looks_like_secret`.
    command       TEXT NOT NULL,
    -- Who ran it.
    operator      TEXT NOT NULL,
    -- The path of the verified artefact row that holds the output.
    artefact_path TEXT NOT NULL REFERENCES verified_artefacts (path),
    recorded_at   BIGINT NOT NULL
);

CREATE INDEX lab_evidence_resource ON lab_evidence (resource_id, recorded_at);
