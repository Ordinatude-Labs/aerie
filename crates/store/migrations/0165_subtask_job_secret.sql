-- A subtask that needs a secret runs as a job on the agent that serves its machine.
--
-- The plan's older shape was one hub-side model call with no tools and no process, so a secret had
-- nowhere to go. ADR 0063 keeps the model call, and adds a process: the subtask is started as a
-- row first, then a job on the parent's machine declares the secret and the agent holds it until
-- the owner answers. The value is injected into that job's child and never read by the hub.
--
-- `subtasks.machine_id` and `subtasks.job_id` name the process the subtask's work ran in, when it
-- had one. `jobs.subtask_id` is the attribution the agent copies into its secret request, and
-- `secret_leases.subtask_id` is the same attribution on the lease, so a card can say which
-- subtask asks. Depth and budget travel with the job for audit and for the agent's own bound; the
-- store still enforces them when it starts the subtask.
ALTER TABLE subtasks ADD COLUMN machine_id TEXT;
ALTER TABLE subtasks ADD COLUMN job_id TEXT;
ALTER TABLE jobs ADD COLUMN subtask_id TEXT;
ALTER TABLE jobs ADD COLUMN subtask_depth INTEGER;
ALTER TABLE jobs ADD COLUMN subtask_budget_micros BIGINT;
ALTER TABLE secret_leases ADD COLUMN subtask_id TEXT;

CREATE INDEX IF NOT EXISTS jobs_by_subtask ON jobs (subtask_id);
CREATE INDEX IF NOT EXISTS secret_leases_by_subtask ON secret_leases (subtask_id);
