-- One row per call that another person's grant paid for.
--
-- `grant_usage` answers "how much of this grant is left". It cannot answer "who spent another
-- person's tokens this month, and on what", because it is a running total per grant and per day:
-- the caller, the provider, the model, and the time of each call are gone by the time it is
-- written. That question is a cost dispute, and the threat model names it.
--
-- So the ledger is separate and one row per call. It is written in the same transaction as the
-- charge, so a call that was refused for passing a cap writes nothing, and a call that was charged
-- always has its row.
--
-- Rows are kept. A month of calls is a record a person may be asked about a year later, and an
-- aggregate that can be recomputed from nothing is an aggregate that can be recomputed wrong.
CREATE TABLE IF NOT EXISTS cross_user_calls (
    id          TEXT PRIMARY KEY,
    grant_id    TEXT NOT NULL REFERENCES provider_grants (id) ON DELETE CASCADE,
    caller      TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    provider    TEXT NOT NULL,
    model       TEXT NOT NULL,
    day         TEXT NOT NULL,
    called_at   BIGINT NOT NULL,
    tokens      BIGINT NOT NULL,
    cost_micros BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS cross_user_calls_grant ON cross_user_calls (grant_id, day);
CREATE INDEX IF NOT EXISTS cross_user_calls_caller ON cross_user_calls (caller, day);
