-- Whether a bot may create and manage its own unattended work (ADR 0065).
--
-- Off is the absence of a row, and off is the default. A person opts one bot in
-- with `aerie-hub bot cron on <bot>`, and turning it off deletes the row, so the
-- safe state has one spelling and a bot nobody opted in has no row to read.
--
-- This setting grants no other authority. It does not widen the bot's tools, its
-- budget, its projects, or its network; it only lets three tools (schedule_create,
-- routine_create, and cronjob_manage) pass their ordinary gate for this bot.
CREATE TABLE bot_schedule_settings (
    bot_id      TEXT PRIMARY KEY REFERENCES bots (id),
    may_manage  BIGINT NOT NULL DEFAULT 0 CHECK (may_manage IN (0, 1)),
    updated_at  BIGINT NOT NULL
);
