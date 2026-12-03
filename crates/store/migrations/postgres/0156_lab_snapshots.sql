-- Recorded lab snapshots, and which of them a person declared to be the baseline.
--
-- §7.15: "Snapshot and restore are R3." This build still has no hypervisor, no VM API, and no
-- snapshot store, so this table does not hold a VM image and does not call anything that could
-- create or restore one. One row is a **record** a person made: which resource, a label they can
-- say aloud, the hash of what they believe was there, when they wrote it down, and under whose
-- hand.
--
-- The `restore` action is a pointer, not a hypervisor call. It sets `baseline_at` on one record for
-- a resource and clears it on the others, then writes the hash into
-- `lab_resources.snapshot_baseline` so the existing status view shows the baseline a person chose.
-- It restores nothing on the machine. `docs/operations/lab.md` says that in the product's own
-- words, and `lab::restore_snapshot` repeats it where the write happens.
--
-- Only a resource that is a machine and has an access path may hold snapshots. That is checked in
-- code rather than by a trigger because a resource can be inventoried before it is reachable, and
-- a refusal in the store names the resource and what it needs.
CREATE TABLE lab_snapshots (
    id          TEXT PRIMARY KEY,
    resource_id TEXT NOT NULL REFERENCES lab_resources (id),
    -- The name a person uses for this record, unique within the resource.
    label       TEXT NOT NULL,
    -- The hash of what the person says was there: `sha256:<hex>`, `git:<commit>`, or a bare hash.
    -- `lab::validate_config_hash` refuses anything else, including a credential.
    hash        TEXT NOT NULL,
    -- Who recorded it.
    operator    TEXT NOT NULL,
    -- When it was recorded, in Unix seconds.
    recorded_at BIGINT NOT NULL,
    -- When a person marked this record as the current baseline, in Unix seconds; 0 for a record
    -- that is not the baseline. It records a decision, not a restore.
    baseline_at BIGINT NOT NULL DEFAULT 0,
    UNIQUE (resource_id, label)
);

CREATE INDEX lab_snapshots_resource ON lab_snapshots (resource_id, recorded_at);

-- At most one baseline per resource. The partial index makes a second marked record a storage
-- refusal rather than a second answer to "which snapshot is the baseline".
CREATE UNIQUE INDEX lab_snapshots_one_baseline
    ON lab_snapshots (resource_id) WHERE baseline_at > 0;
