-- Team accounts: more than one person can hold an account.
--
-- Version 1 had exactly one user, enforced twice: a trigger refused a second
-- row, and the role CHECK allowed the single value `owner`. The trigger goes and
-- the role becomes a set, so an installation can have several people.
--
-- The table is rebuilt because SQLite cannot drop a CHECK constraint. The rows
-- are copied, and `defer_foreign_keys` holds the references that point at
-- `users` until the rename has put a table of that name back, so an existing
-- installation upgrades in place with its rows intact.
--
-- "At least one enabled owner remains" is not a trigger. It is a rule about a
-- set of rows, not about one row, and SQLite has no statement-level trigger: a
-- trigger on the last owner's UPDATE would refuse the row that keeps the
-- installation working. The store enforces it in `users::set_role` and
-- `users::set_disabled`, which is one place rather than a condition repeated in
-- SQL and in the code that bypasses it.
PRAGMA defer_foreign_keys = ON;

CREATE TABLE users_new (
    id            TEXT PRIMARY KEY,
    username      TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    role          TEXT NOT NULL CHECK (role IN ('owner', 'admin', 'member')),
    disabled      INTEGER NOT NULL DEFAULT 0,
    created_at    INTEGER NOT NULL
);

INSERT INTO users_new (id, username, password_hash, role, disabled, created_at)
    SELECT id, username, password_hash, role, disabled, created_at FROM users;

DROP TABLE users;
ALTER TABLE users_new RENAME TO users;
