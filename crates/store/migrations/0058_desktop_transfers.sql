-- What crossed the desktop boundary.
--
-- A paste and a dropped file are the two ways data moves between a person and a
-- session without being typed or read on screen, so they are recorded: which
-- session, which direction, how many bytes, the hash of the bytes, and the name
-- for a file. The hash is what lets an operator answer "was this the file I
-- sent" without storing the file.
--
-- `kind` is `clipboard` or `file`, and `direction` is `in` (from the person to
-- the session) or `out`. Both are CHECKed, because a row that cannot say which
-- is a row that cannot be counted.
CREATE TABLE desktop_transfers (
    id         TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES desktop_sessions (id),
    kind       TEXT NOT NULL CHECK (kind IN ('clipboard', 'file')),
    direction  TEXT NOT NULL CHECK (direction IN ('in', 'out')),
    name       TEXT NOT NULL DEFAULT '',
    bytes      INTEGER NOT NULL,
    sha256     TEXT NOT NULL,
    at         INTEGER NOT NULL
);

CREATE INDEX desktop_transfers_session ON desktop_transfers (session_id, at);
