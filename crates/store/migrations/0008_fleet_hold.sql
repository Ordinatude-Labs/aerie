-- The fleet hold.
--
-- An operator must be able to stop the whole fleet at once: every running job
-- cancelled, and no new job dispatched, until the hold is released. A hold is a
-- row and not a process flag, because the listener restarts and the hold must
-- survive it. The reason is stored so that the next person knows why.

CREATE TABLE settings (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

INSERT INTO settings (key, value, updated_at)
VALUES ('fleet_hold', '', 0);
