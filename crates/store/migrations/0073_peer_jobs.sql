-- Peer jobs: what this installation asked another one to run.
--
-- §7.49.145 describes delegation as two chains joined by a row on each side. The peer
-- writes `job.delegated_in` with the origin's identifier; this table is the other half,
-- so the installation that asked can answer "what did I ask that peer to do, and what
-- did it say" without reading the peer's store.
--
-- `origin_job` is an identifier this side minted. It is not a row in `jobs`: the work
-- runs elsewhere, and a local job row would be a job that never starts. It is what the
-- peer echoes back, and what joins the peer's audit row to this one.
--
-- `remote_job` is the peer's identifier, present only when the answer accepted the work.
-- A refusal is stored too, with `state = 'refused'` and the peer's sentence in `detail`:
-- a delegation that was refused is a fact worth keeping, and dropping it would leave the
-- sender unable to say why nothing happened.
--
-- `body_json` is the exact signed string that was sent, kept so a disagreement about
-- what was asked is settled by the bytes rather than by a memory of them.

CREATE TABLE peer_jobs (
    id          TEXT PRIMARY KEY,
    peer_hub_id TEXT NOT NULL REFERENCES peer_hubs (id) ON DELETE CASCADE,
    origin_job  TEXT NOT NULL,
    remote_job  TEXT,
    kind        TEXT NOT NULL,
    body_json   TEXT NOT NULL,
    state       TEXT NOT NULL CHECK (state IN ('accepted', 'refused')),
    detail      TEXT,
    created_at  INTEGER NOT NULL
);

CREATE INDEX peer_jobs_peer ON peer_jobs (peer_hub_id, created_at);

CREATE UNIQUE INDEX peer_jobs_origin ON peer_jobs (peer_hub_id, origin_job);
