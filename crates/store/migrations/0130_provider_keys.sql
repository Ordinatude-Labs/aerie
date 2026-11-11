-- A provider's keys, as a pool.
--
-- A provider's own `sealed_credential` is still the key when this table has no row for it, so an
-- installation that never added a second key behaves exactly as before. A row here is another key
-- for the same endpoint, sealed the same way and attributed by its own identifier.
CREATE TABLE provider_keys (
    id                TEXT PRIMARY KEY,
    provider_id       TEXT NOT NULL,
    label             TEXT NOT NULL,
    sealed_credential TEXT NOT NULL,
    enabled           INTEGER NOT NULL DEFAULT 1,
    tokens_per_day    INTEGER NOT NULL DEFAULT 0,
    micros_per_month  INTEGER NOT NULL DEFAULT 0,
    quarantined_until INTEGER,
    last_error        TEXT,
    last_used_at      INTEGER,
    created_at        INTEGER NOT NULL,
    UNIQUE (provider_id, label)
);

-- What each key spent, by day. A day row per key, so a quota is a read and a cost attribution is a
-- sum, and neither needs the audit chain.
CREATE TABLE provider_key_usage (
    key_id        TEXT NOT NULL,
    day           TEXT NOT NULL,
    provider_id   TEXT NOT NULL,
    model         TEXT NOT NULL,
    calls         INTEGER NOT NULL DEFAULT 0,
    input_tokens  INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    cost_micros   INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (key_id, day, model)
);
