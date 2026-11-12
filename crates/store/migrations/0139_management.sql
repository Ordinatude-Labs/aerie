-- The two switches a manager owns: the dashboard and the broadcast.
--
-- Both default off, so a fresh installation is private. Nothing is offered on a
-- management surface and nothing is streamed to a television until the owner at
-- the machine that runs the hub turns it on. One row holds both switches because
-- they are answered together and changed one at a time.
--
-- The broadcast token is kept as the SHA-256 of the value. The plaintext leaves
-- the hub exactly once, when the broadcast is enabled, so a copy of the database
-- is not a working stream URL. Disabling the broadcast clears the hash, which is
-- the revocation: an old URL has nothing left to match.
CREATE TABLE management (
    id                   INTEGER PRIMARY KEY CHECK (id = 1),
    dashboard_enabled    INTEGER NOT NULL DEFAULT 0 CHECK (dashboard_enabled IN (0, 1)),
    broadcast_enabled    INTEGER NOT NULL DEFAULT 0 CHECK (broadcast_enabled IN (0, 1)),
    broadcast_scope      TEXT NOT NULL DEFAULT 'lan' CHECK (broadcast_scope IN ('lan', 'public')),
    broadcast_token_hash TEXT NOT NULL DEFAULT '',
    updated_at           INTEGER NOT NULL DEFAULT 0,
    updated_by           TEXT NOT NULL DEFAULT ''
) STRICT;

INSERT INTO management (id) VALUES (1);
