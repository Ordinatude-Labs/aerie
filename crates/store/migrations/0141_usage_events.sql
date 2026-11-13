-- One row per model call: what it cost, who asked, and which run it belongs to.
--
-- This is the one ledger that the dashboard, the hub cost badge, the run trace, and the
-- broadcast read. The hourly tally is a `GROUP BY` over `started_at`; there is no second
-- hourly table and no counter that can drift.
--
-- A row is written when the call finishes. A caller that knows the estimate before the call
-- may write a `running` row and update it in place with the provider's reported numbers, so a
-- task in flight has a context and a cost and a finished call has only one row.
--
-- `cost_micros` comes from `aerie_store::prices::cost_micros`, the same function the router
-- uses. An unpriced model leaves the cost at zero and `estimated` set; it is never guessed.
-- A failed or refused call keeps its row and its status. No prompt, output, tool result, or
-- secret is stored here: only identifiers, counts, and the price.
CREATE TABLE usage_events (
    id              TEXT PRIMARY KEY,
    -- The run this call belongs to, when it belongs to one.
    run_id          TEXT,
    -- A board task, a routine, or empty.
    task_id         TEXT,
    conversation_id TEXT,
    bot_id          TEXT,
    user_id         TEXT,
    project_id      TEXT,
    provider_id     TEXT,
    provider        TEXT NOT NULL DEFAULT '',
    model           TEXT NOT NULL DEFAULT '',
    -- `chat`, `tool`, `subtask`, `routine`, or `embedding`. `tool` is only a tool that
    -- itself spends a model call; an ordinary tool call is audit, not spend.
    kind            TEXT NOT NULL DEFAULT 'chat'
                    CHECK (kind IN ('chat', 'tool', 'subtask', 'routine', 'embedding')),
    input_tokens    INTEGER NOT NULL DEFAULT 0 CHECK (input_tokens >= 0),
    output_tokens   INTEGER NOT NULL DEFAULT 0 CHECK (output_tokens >= 0),
    -- Millionths of a dollar, zero when the model is unpriced.
    cost_micros     INTEGER NOT NULL DEFAULT 0 CHECK (cost_micros >= 0),
    -- True for a pre-call estimate and for an unpriced call whose cost is not known.
    estimated       INTEGER NOT NULL DEFAULT 0 CHECK (estimated IN (0, 1)),
    -- Unix seconds.
    started_at      INTEGER NOT NULL CHECK (started_at >= 0),
    finished_at     INTEGER,
    -- `running`, `done`, `failed`, or `refused`. A failed call keeps its row.
    status          TEXT NOT NULL DEFAULT 'running'
                    CHECK (status IN ('running', 'done', 'failed', 'refused')),
    CHECK (finished_at IS NULL OR finished_at >= started_at)
);

-- The hourly tally and a range read.
CREATE INDEX usage_events_started ON usage_events (started_at);
-- The running rows the dashboard and the in-flight badges read.
CREATE INDEX usage_events_status_started ON usage_events (status, started_at);
-- One run's calls, which is the hub's current-task badge.
CREATE INDEX usage_events_run ON usage_events (run_id, started_at);
-- The entity groups: agent, model, provider, user, project.
CREATE INDEX usage_events_bot_started ON usage_events (bot_id, started_at);
CREATE INDEX usage_events_model_started ON usage_events (model, started_at);
CREATE INDEX usage_events_provider_started ON usage_events (provider, started_at);
CREATE INDEX usage_events_user_started ON usage_events (user_id, started_at);
CREATE INDEX usage_events_project_started ON usage_events (project_id, started_at);
