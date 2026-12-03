-- no-transaction
-- A missed window may be caught up by a routine.
--
-- `catch_up` is the third policy, and SQLite cannot widen a CHECK in place. The
-- table is rebuilt with the same columns, constraints, defaults and indexes it has
-- now, and only the missed-run list changes. Foreign keys are turned off for the
-- rebuild so dropping the referenced table does not cascade into `routines`; the
-- link is by table name `schedules`, which this migration leaves in place.
PRAGMA foreign_keys = OFF;

CREATE TABLE schedules_new (
    id                TEXT PRIMARY KEY,
    name              TEXT NOT NULL UNIQUE,
    machine_id        TEXT,
    argv_json         TEXT NOT NULL,
    cwd               TEXT NOT NULL,
    spec_kind         TEXT NOT NULL CHECK (spec_kind IN ('every', 'cron')),
    interval_secs     INTEGER,
    cron              TEXT,
    timezone          TEXT,
    state             TEXT NOT NULL DEFAULT 'active' CHECK (state IN ('active', 'paused')),
    next_run_at       INTEGER NOT NULL,
    last_run_at       INTEGER,
    runs              INTEGER NOT NULL DEFAULT 0,
    last_task_id      TEXT,
    container         INTEGER NOT NULL DEFAULT 0,
    container_image   TEXT,
    created_at        INTEGER NOT NULL,
    window_start      INTEGER,
    window_end        INTEGER,
    days              TEXT,
    jitter_secs       INTEGER NOT NULL DEFAULT 0,
    max_runs          INTEGER,
    missed_run        TEXT NOT NULL DEFAULT 'run_once'
        CHECK (missed_run IN ('run_once', 'skip', 'catch_up')),
    failures          INTEGER NOT NULL DEFAULT 0,
    last_counted_task TEXT,
    bot               TEXT NOT NULL DEFAULT '',
    routine_id        TEXT,
    CHECK (
        (spec_kind = 'every' AND interval_secs IS NOT NULL AND interval_secs > 0
            AND cron IS NULL AND timezone IS NULL)
        OR
        (spec_kind = 'cron' AND cron IS NOT NULL AND timezone IS NOT NULL
            AND interval_secs IS NULL)
    )
);

INSERT INTO schedules_new (id, name, machine_id, argv_json, cwd, spec_kind, interval_secs,
        cron, timezone, state, next_run_at, last_run_at, runs, last_task_id, container,
        container_image, created_at, window_start, window_end, days, jitter_secs, max_runs,
        missed_run, failures, last_counted_task, bot, routine_id)
    SELECT id, name, machine_id, argv_json, cwd, spec_kind, interval_secs,
        cron, timezone, state, next_run_at, last_run_at, runs, last_task_id, container,
        container_image, created_at, window_start, window_end, days, jitter_secs, max_runs,
        missed_run, failures, last_counted_task, bot, routine_id
    FROM schedules;

DROP TABLE schedules;
ALTER TABLE schedules_new RENAME TO schedules;

CREATE INDEX schedules_due ON schedules (state, next_run_at);
CREATE INDEX schedules_routine ON schedules (routine_id);

PRAGMA foreign_keys = ON;
