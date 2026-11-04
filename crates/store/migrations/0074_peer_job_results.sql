-- Delegated jobs and the answers they send back.
--
-- §7.49.145 left a delegation at "accepted". A peer that runs work on behalf of another
-- installation owes it an answer, and the two sides need somewhere to put the two halves of
-- that exchange.
--
-- `delegated_jobs` is the peer's memory of who asked. It is keyed by the local job, because
-- the job finishing is what triggers the answer. `peer_hub_id` is the row this installation
-- holds for the asking hub, and it is nullable on purpose: pairing is an exchange, and a hub
-- that paired an installation which never paired back can accept its work and cannot address
-- it. A null says exactly that, rather than pretending the answer went somewhere.
--
-- `sender_fingerprint` is kept beside it because it is what the message named, so an operator
-- can see who asked even when there is no row to reply through.
--
-- `peer_job_results` is the origin's memory of the answer, one per request. The columns are
-- the peer's own vocabulary — its status, its exit code, its signal — because rewriting them
-- into this installation's words would lose the distinction between "the command exited 3"
-- and "this hub thinks it did".

CREATE TABLE delegated_jobs (
    job_id             TEXT PRIMARY KEY REFERENCES jobs (id) ON DELETE CASCADE,
    peer_hub_id        TEXT REFERENCES peer_hubs (id) ON DELETE SET NULL,
    sender_fingerprint TEXT NOT NULL,
    origin_job         TEXT NOT NULL,
    created_at         INTEGER NOT NULL
);

CREATE INDEX delegated_jobs_peer ON delegated_jobs (peer_hub_id);

CREATE TABLE peer_job_results (
    peer_job_id  TEXT PRIMARY KEY REFERENCES peer_jobs (id) ON DELETE CASCADE,
    status       TEXT NOT NULL,
    exit_code    INTEGER,
    signal       INTEGER,
    reason       TEXT,
    output_tail  TEXT NOT NULL,
    truncated    INTEGER NOT NULL,
    received_at  INTEGER NOT NULL
);
