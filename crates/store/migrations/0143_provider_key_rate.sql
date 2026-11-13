-- A per-key request rate, and the calls the selection counts. The daily token and monthly cost
-- caps answer "how much"; this answers "how many" in a rolling minute. A call row is written after
-- the call, so the count is the calls that actually left the hub.
ALTER TABLE provider_keys ADD COLUMN requests_per_minute INTEGER NOT NULL DEFAULT 0;

CREATE TABLE provider_key_calls (
    id        TEXT PRIMARY KEY,
    key_id    TEXT NOT NULL REFERENCES provider_keys (id) ON DELETE CASCADE,
    called_at BIGINT NOT NULL
);

CREATE INDEX provider_key_calls_window ON provider_key_calls (key_id, called_at);
