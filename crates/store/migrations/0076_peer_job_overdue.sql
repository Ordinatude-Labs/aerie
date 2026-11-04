-- When an unanswered federated request was reported.
--
-- §7.49.150 left an unanswered request pending with nothing that said how long it may stay
-- that way. This column is the record that somebody was told, written once: a sweep that runs
-- every minute must not produce a notification a minute for one request, and the conditional
-- update that sets it is what makes the report once-only even when two processes sweep.
--
-- It is separate from `peer_job_results` on purpose. "No answer arrived" is a fact about the
-- request; "we said so" is a fact about this installation, and a retry that finally delivers
-- does not un-say it.

ALTER TABLE peer_jobs ADD COLUMN overdue_notified_at INTEGER;

CREATE INDEX peer_jobs_overdue ON peer_jobs (state, overdue_notified_at, created_at);
