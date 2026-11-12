-- Typed work delegated to a cheaper model.
--
-- A subtask is a unit of text work with a closed kind, no tools, a depth, and a budget. It never
-- writes, starts a job, or sends an external write: the row holds a prompt, an answer, and what it
-- cost. `parent_subtask` is what makes depth a fact rather than a claim, and the store refuses a
-- third level.
CREATE TABLE subtasks (
    id                  TEXT PRIMARY KEY,
    parent_conversation TEXT,
    parent_subtask      TEXT,
    kind                TEXT NOT NULL,
    provider            TEXT NOT NULL DEFAULT '',
    model               TEXT NOT NULL DEFAULT '',
    input               TEXT NOT NULL,
    output              TEXT NOT NULL DEFAULT '',
    -- `running`, `done`, or `failed`.
    status              TEXT NOT NULL DEFAULT 'running',
    depth               BIGINT NOT NULL DEFAULT 0,
    budget_micros       BIGINT NOT NULL DEFAULT 0,
    cost_micros         BIGINT NOT NULL DEFAULT 0,
    tokens              BIGINT NOT NULL DEFAULT 0,
    error               TEXT NOT NULL DEFAULT '',
    created_at          BIGINT NOT NULL,
    finished_at         BIGINT
);

CREATE INDEX subtasks_parent ON subtasks (parent_conversation, created_at);
CREATE INDEX subtasks_status ON subtasks (status);
