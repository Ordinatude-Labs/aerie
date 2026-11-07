-- The desktop kind, which the first version of the table did not allow.
--
-- `0077` constrained `kind` to the five transports that existed, and `desktop` was refused on
-- purpose because the desktop application was out of scope (ADR 0024). It is in scope now
-- (ADR 0030), so the constraint is widened to match and a rule can name the window (ADR 0034).
-- SQLite cannot alter a CHECK constraint in place, so the table is rebuilt: the copy is a no-op
-- on a fresh database and preserves rows on any database that has them.
--
-- The columns and the index are the ones in `0077`, with one word added. `notification_rules`
-- holds a reference to this table; SQLite keeps a reference to the *name*, and the rename below
-- leaves the name in place, so the reference survives the rebuild.
CREATE TABLE notification_channels_widened (
    id               TEXT PRIMARY KEY,
    name             TEXT NOT NULL UNIQUE,
    kind             TEXT NOT NULL CHECK (kind IN ('local', 'desktop', 'webhook', 'slack', 'teams', 'email')),
    target           TEXT NOT NULL,
    username         TEXT,
    recipient        TEXT,
    secret_encrypted TEXT,
    enabled          INTEGER NOT NULL DEFAULT 1,
    created_at       INTEGER NOT NULL
);

INSERT INTO notification_channels_widened
    (id, name, kind, target, username, recipient, secret_encrypted, enabled, created_at)
SELECT id, name, kind, target, username, recipient, secret_encrypted, enabled, created_at
FROM notification_channels;

DROP TABLE notification_channels;

ALTER TABLE notification_channels_widened RENAME TO notification_channels;

CREATE INDEX IF NOT EXISTS notification_channels_name ON notification_channels (name);
