-- Rules that turn an audit action into a notification, and the cursor that says
-- how far the reader has looked. The cursor is a row rather than a column so a
-- restart resumes where it stopped instead of replaying the log or skipping it.

CREATE TABLE notification_rules (
    id               TEXT PRIMARY KEY,
    name             TEXT NOT NULL UNIQUE,
    action           TEXT NOT NULL,
    filter           TEXT,
    severity         TEXT NOT NULL,
    target           TEXT NOT NULL,
    secret_encrypted TEXT,
    cooldown_secs    INTEGER NOT NULL DEFAULT 60,
    last_sent_at     INTEGER,
    enabled          INTEGER NOT NULL DEFAULT 1,
    created_at       INTEGER NOT NULL
);

CREATE TABLE notification_cursor (
    name    TEXT PRIMARY KEY,
    last_id INTEGER NOT NULL
);
