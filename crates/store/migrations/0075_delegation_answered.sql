-- Whether a delegated job's answer was delivered.
--
-- §7.49.149 sends the answer from a task when a job ends, and an answer that fails to arrive
-- leaves nothing behind: the asking installation waits for a result that will never come, and
-- the runner has no way to say which delegations still owe one. `answered_at` is that record.
--
-- It is written only after the peer answers HTTP 200. A null therefore means "this
-- installation has not delivered an answer", which covers a peer that was offline, a peer
-- whose endpoint was wrong, and a job that ended while the hub had no master key. Those are
-- different causes and the same consequence, and the consequence is what a retry needs.
--
-- The column is deliberately not a boolean. When the answer went out is the question an
-- operator asks next, and a timestamp answers it without a second migration.

ALTER TABLE delegated_jobs ADD COLUMN answered_at INTEGER;

CREATE INDEX delegated_jobs_unanswered ON delegated_jobs (answered_at, job_id);
