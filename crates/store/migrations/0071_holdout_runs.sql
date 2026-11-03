-- Holdout runs: a planted defect the gate must not miss.
--
-- §7.45.6 asks for a holdout check, and the review refuses an approval whose
-- evidence names no holdout run. Nothing could produce one, so the requirement was
-- enforced from an empty set: every process that required a holdout could never be
-- satisfied, which is safe and useless.
--
-- A holdout is a defect planted on purpose. If the gate lets it through, the gate is
-- not a control and no review built on it means anything. This table is the record of
-- one run: which cases were planted, how many were caught, and the verdict.
--
-- `verdict` is `passed` only when every planted case was refused as expected. A run
-- that catches most of them is a `failed` run and not a partial pass, because a
-- control that misses one known-bad command is not a control that catches unknown
-- ones.
--
-- The row is kept whatever the verdict: a failed holdout is the most important record
-- in this table, and deleting it would leave the process looking as though it had
-- never been checked.

CREATE TABLE holdout_runs (
    id           TEXT PRIMARY KEY,
    project_id   TEXT REFERENCES projects (id) ON DELETE CASCADE,
    run_by       TEXT REFERENCES users (id),
    cases        INTEGER NOT NULL,
    caught       INTEGER NOT NULL,
    missed_json  TEXT NOT NULL DEFAULT '[]',
    verdict      TEXT NOT NULL CHECK (verdict IN ('passed', 'failed')),
    created_at   INTEGER NOT NULL
);

CREATE INDEX holdout_runs_project ON holdout_runs (project_id, created_at);
