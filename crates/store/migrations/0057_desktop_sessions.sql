-- One desktop session at a time on a machine.
--
-- A desktop is not a job: it stays up, a person watches it, and input is a
-- separate capability from viewing. The row is the record of that: who watched,
-- whether input was enabled, and when it ended. The partial unique index is what
-- makes "one at a time" true rather than hoped for — two sessions on one machine
-- would be two viewers fighting over one keyboard.
--
-- `input` is stored beside `viewer` because it is the fact the audit exists to
-- answer: a session that was watched and a session that was driven are different
-- events, and the column is what tells them apart afterwards.
CREATE TABLE desktop_sessions (
    id          TEXT PRIMARY KEY,
    machine_id  TEXT NOT NULL,
    image       TEXT NOT NULL,
    display     TEXT NOT NULL,
    viewer      TEXT NOT NULL,
    input       INTEGER NOT NULL DEFAULT 0,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER,
    ended_reason TEXT NOT NULL DEFAULT ''
);

CREATE UNIQUE INDEX desktop_sessions_one_live ON desktop_sessions (machine_id) WHERE ended_at IS NULL;

CREATE INDEX desktop_sessions_started ON desktop_sessions (started_at);
