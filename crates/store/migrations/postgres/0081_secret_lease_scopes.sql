-- The descriptor scope, which the first version of the table did not allow.
--
-- `0079` constrained `scope` to `stdin` and `file` because the agent could only inject those
-- two, and a lease that named a scope nothing could deliver would have been a row that failed
-- at the machine. The agent now has the descriptor scope (§7.49.165), so the constraint is
-- widened to match. SQLite cannot alter a CHECK constraint in place, so the table is rebuilt:
-- the copy is a no-op on a fresh database and preserves rows on any database that has them.
--
-- The columns and the indexes are the ones in `0079`, with one word changed.

CREATE TABLE secret_leases_widened (
    id TEXT PRIMARY KEY,
    machine_id TEXT NOT NULL,
    job_id TEXT NOT NULL,
    reference TEXT NOT NULL,
    scope TEXT NOT NULL CHECK (scope IN ('fd', 'stdin', 'file')),
    field TEXT NOT NULL,
    purpose TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'granted', 'denied', 'expired', 'used')),
    requested_at BIGINT NOT NULL,
    requested_by TEXT,
    decided_at BIGINT,
    decided_by TEXT,
    decision TEXT,
    expires_at BIGINT,
    value_sealed TEXT,
    delivered_at BIGINT,
    used_at BIGINT
);

INSERT INTO secret_leases_widened (id, machine_id, job_id, reference, scope, field, purpose,
    state, requested_at, requested_by, decided_at, decided_by, decision, expires_at,
    value_sealed, delivered_at, used_at)
SELECT id, machine_id, job_id, reference, scope, field, purpose, state, requested_at,
    requested_by, decided_at, decided_by, decision, expires_at, value_sealed, delivered_at,
    used_at
FROM secret_leases;

DROP TABLE secret_leases;

ALTER TABLE secret_leases_widened RENAME TO secret_leases;

CREATE INDEX IF NOT EXISTS secret_leases_by_state ON secret_leases (state);
CREATE INDEX IF NOT EXISTS secret_leases_by_job ON secret_leases (job_id);
