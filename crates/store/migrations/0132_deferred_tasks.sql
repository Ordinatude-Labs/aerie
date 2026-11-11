-- Light, non-urgent work that may wait for a cheap model.
--
-- A deferred task never performs a write or an R2/R3 action: it produces text for a person to read.
-- The prompt is stored because the work has to happen after the person who asked for it has gone, and
-- the audit row names the task and never the prompt.
CREATE TABLE deferred_tasks (
    id                   TEXT PRIMARY KEY,
    kind                 TEXT NOT NULL,
    prompt               TEXT NOT NULL,
    -- `none`, `soon`, or `by_time`. Validated in code.
    deadline_class       TEXT NOT NULL DEFAULT 'none',
    by_time              BIGINT,
    -- The most the task may cost, in millionths of a dollar. Zero is no ceiling.
    cost_ceiling_micros  INTEGER NOT NULL DEFAULT 0,
    -- `queued`, `running`, `done`, `failed`, `cancelled`, or `promoted`.
    state                TEXT NOT NULL DEFAULT 'queued',
    output               TEXT NOT NULL DEFAULT '',
    error                TEXT NOT NULL DEFAULT '',
    provider             TEXT NOT NULL DEFAULT '',
    model                TEXT NOT NULL DEFAULT '',
    tokens               INTEGER NOT NULL DEFAULT 0,
    cost_micros          INTEGER NOT NULL DEFAULT 0,
    created_at           BIGINT NOT NULL,
    started_at           BIGINT,
    finished_at          BIGINT
);

CREATE INDEX deferred_tasks_state ON deferred_tasks (state, created_at);
