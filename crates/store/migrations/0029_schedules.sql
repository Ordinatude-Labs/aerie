-- A schedule that fires a task on a fixed interval.
--
-- The row holds what to run and when it is next due; the scheduler reads the due
-- rows on a tick, creates a task, and advances `next_run_at` before it dispatches,
-- so a crash between the two cannot run the same window twice. A schedule names a
-- machine or leaves it empty, which means "any active machine".
CREATE TABLE schedules (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL UNIQUE,
    machine_id    TEXT,
    argv_json     TEXT NOT NULL,
    cwd           TEXT NOT NULL,
    interval_secs INTEGER NOT NULL CHECK (interval_secs > 0),
    state         TEXT NOT NULL DEFAULT 'active' CHECK (state IN ('active', 'paused')),
    next_run_at   INTEGER NOT NULL,
    last_run_at   INTEGER,
    runs          INTEGER NOT NULL DEFAULT 0,
    last_task_id  TEXT,
    created_at    INTEGER NOT NULL
);

CREATE INDEX schedules_due ON schedules (state, next_run_at);
