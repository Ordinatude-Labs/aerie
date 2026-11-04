-- Secret leases: a value the owner allowed for one job, once.
--
-- Plan 7.21 asks the owner for a secret when a job needs one. The value is typed or picked in
-- the interface and must not appear in a job row, a log, an audit event, or the model's
-- context, so it is sealed with the master key here and nowhere else.
--
-- `state` is the whole lifecycle:
--
--   pending   the agent asked and the owner has not answered
--   granted   the owner allowed it; the value is sealed in this row
--   denied    the owner refused, and the reason is in `decision`
--   expired   nobody answered before `expires_at`
--   used      the agent reported that it injected the value into the child
--
-- `scope` says how the value is handed over: `stdin` writes it to the child's standard input,
-- which is a pipe and touches no disk, and `file` writes a 0600 file whose path the child reads
-- from the variable named in `field`, and the runner deletes the file when the job ends. A `fd`
-- scope would need `pre_exec` to place the value on a chosen descriptor, and this workspace
-- forbids `unsafe`, so the pipe is the closest thing the build can offer and is the plan's own
-- second preference.
--
-- `field` is the name the child sees: the variable that holds the file path, or a label for the
-- purpose of a stdin value.
--
-- Single use is a fact of the row: `used_at` is written once, and a lease that has it is never
-- delivered again. The agent also drops its own copy, but the hub is what makes the rule true.

CREATE TABLE IF NOT EXISTS secret_leases (
    id TEXT PRIMARY KEY,
    machine_id TEXT NOT NULL,
    job_id TEXT NOT NULL,
    reference TEXT NOT NULL,
    scope TEXT NOT NULL CHECK (scope IN ('stdin', 'file')),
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

CREATE INDEX IF NOT EXISTS secret_leases_by_state ON secret_leases (state);
CREATE INDEX IF NOT EXISTS secret_leases_by_job ON secret_leases (job_id);
