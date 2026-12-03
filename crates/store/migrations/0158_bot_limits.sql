-- What one bot may spend, and which projects it may work on (§7.15).
--
-- A bot with no row here has no cap and may name every project. A zero in either
-- column means that cap is off, so a row is written only when somebody sets a
-- budget and is deleted when the last cap is cleared.
--
-- The budget is read against `usage_events`, the one ledger every model call
-- already writes: today's tokens are the sum of input and output tokens started in
-- the current UTC day, and this month's cost is the sum of `cost_micros` started
-- in the current UTC month. There is no second counter that can drift.
CREATE TABLE bot_limits (
    bot_id               TEXT PRIMARY KEY REFERENCES bots (id),
    daily_tokens         BIGINT NOT NULL DEFAULT 0 CHECK (daily_tokens >= 0),
    monthly_cost_micros  BIGINT NOT NULL DEFAULT 0 CHECK (monthly_cost_micros >= 0),
    updated_at           BIGINT NOT NULL
);

-- Which projects one bot may work on. No rows means every project is allowed;
-- rows narrow the bot to exactly those projects. The id is the project's, and a
-- name is resolved when the scope is written, so a rename cannot widen it.
CREATE TABLE bot_projects (
    bot_id      TEXT NOT NULL REFERENCES bots (id),
    project_id  TEXT NOT NULL REFERENCES projects (id),
    PRIMARY KEY (bot_id, project_id)
);
