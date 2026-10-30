-- A ticket is what a browser shows before it may stream a desktop.
--
-- A browser connection is a WebSocket, which the same-origin policy does not
-- cover, so the ticket is the check that the caller holds a credential at all.
-- It is short-lived, single-use, and bound to one session and one account: a
-- ticket for one session opens that session and nothing else.
--
-- The ticket is a bearer credential, so only its SHA-256 is stored, in the same
-- way as an API key. `token_hash` is UNIQUE because a repeated hash means two
-- tickets with the same secret. `used_at` is the single-use mark, and the
-- consumption is one conditional UPDATE so two callers cannot both win.
CREATE TABLE desktop_tickets (
    id         TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES desktop_sessions (id),
    account    TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    expires_at INTEGER NOT NULL,
    used_at    INTEGER
);

CREATE INDEX desktop_tickets_session ON desktop_tickets (session_id, expires_at);
