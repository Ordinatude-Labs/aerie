-- The squad's budget, held by its supervisor, and the tools a bot is narrowed to.
--
-- A squad budget is one pool for the squad: `bot_limits` remains an optional per-bot allocation, and
-- the squad pool is checked over every bot in the squad, so a supervisor cannot dole out more than
-- the squad may spend. Zero means no cap, the same as `bot_limits`.
--
-- `bot_tools` is a narrowing allowlist. No rows means every tool the bot already had; rows restrict
-- the bot to those names. It never grants a tool the gate would refuse, and a role still grants
-- nothing (ADR 0028, kept by ADR 0047).
CREATE TABLE squad_budgets (
    squad_id              TEXT PRIMARY KEY REFERENCES squads (id),
    daily_tokens          BIGINT NOT NULL DEFAULT 0 CHECK (daily_tokens >= 0),
    monthly_cost_micros   BIGINT NOT NULL DEFAULT 0 CHECK (monthly_cost_micros >= 0),
    updated_at            BIGINT NOT NULL
);

CREATE TABLE bot_tools (
    bot_id TEXT NOT NULL REFERENCES bots (id),
    tool   TEXT NOT NULL,
    PRIMARY KEY (bot_id, tool)
);
