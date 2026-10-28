-- A schedule can fire on a cron rule in an IANA time zone, not only on an
-- interval. The table is rebuilt because `interval_secs` must become nullable: a
-- cron schedule has no interval, and a zero would be a lie that every reader has
-- to know about.
--
-- The CHECK keeps the two kinds apart, so a row that says `cron` has an
-- expression and a zone, and a row that says `every` has an interval.
CREATE TABLE schedules_new (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL UNIQUE,
    machine_id    TEXT,
    argv_json     TEXT NOT NULL,
    cwd           TEXT NOT NULL,
    spec_kind     TEXT NOT NULL CHECK (spec_kind IN ('every', 'cron')),
    interval_secs INTEGER,
    cron          TEXT,
    timezone      TEXT,
    state         TEXT NOT NULL DEFAULT 'active' CHECK (state IN ('active', 'paused')),
    next_run_at   INTEGER NOT NULL,
    last_run_at   INTEGER,
    runs          INTEGER NOT NULL DEFAULT 0,
    last_task_id  TEXT,
    container     INTEGER NOT NULL DEFAULT 0,
    container_image TEXT,
    created_at    INTEGER NOT NULL,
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
        container_image, created_at)
    SELECT id, name, machine_id, argv_json, cwd, 'every', interval_secs,
        NULL, NULL, state, next_run_at, last_run_at, runs, last_task_id, container,
        container_image, created_at
    FROM schedules;

DROP TABLE schedules;
ALTER TABLE schedules_new RENAME TO schedules;

CREATE INDEX schedules_due ON schedules (state, next_run_at);
