-- An inbound webhook that starts work.
--
-- The secret is not stored. It is derived from the master key and the trigger
-- identifier, so a copy of the database without the master key cannot be used to
-- sign a request, and losing the secret means removing the trigger rather than
-- hunting for a column.
CREATE TABLE triggers (
    id             TEXT PRIMARY KEY,
    name           TEXT NOT NULL UNIQUE,
    enabled        BIGINT NOT NULL DEFAULT 1,
    machine_id     TEXT,
    argv_json      TEXT NOT NULL,
    cwd            TEXT NOT NULL,
    container      BIGINT NOT NULL DEFAULT 0,
    container_image TEXT,
    created_at     BIGINT NOT NULL,
    last_fired_at  BIGINT,
    fired          BIGINT NOT NULL DEFAULT 0
);

-- One row per accepted event, so a replay is refused by the primary key.
CREATE TABLE trigger_events (
    trigger_id TEXT NOT NULL,
    event_id   TEXT NOT NULL,
    seen_at    BIGINT NOT NULL,
    PRIMARY KEY (trigger_id, event_id)
);
