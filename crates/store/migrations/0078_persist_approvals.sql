-- Persistence approvals: what the hub was asked to approve, and what it approved.
--
-- ADR 0018 binds an approval to a path and to the SHA-256 of the content that was live
-- when it was issued. The approval itself is a row in `approvals`, signed with the hub key,
-- so this table is only the index that says which approval rows are persistence ones: a
-- signed grant carries an opaque action hash, and the hub cannot answer "which grants are
-- for persistence" from `approvals` alone.
--
-- `persist_pending` is the last report the agent sent. It exists so an operator can see a
-- pending change without logging into the machine, and so `aerie-hub persist approve` can
-- name the hash that the agent reported instead of asking a person to paste one. A report is
-- a snapshot: the agent sends a new one on every connection, and `reported_at` is what a
-- staleness check reads.
--
-- `persist_grants` names the approval, the machine, the path and the hash it covers, and when
-- it stops being valid. A row here without a row in `approvals` is a bug, and the join is
-- what the reply to `persist.status` reads.
--
-- Hashes are lowercase hex. `live_hash` is NULL when the agent reported that the file is
-- gone, which is a change like any other and needs an approval for its absence.

CREATE TABLE IF NOT EXISTS persist_pending (
    machine_id TEXT NOT NULL,
    path TEXT NOT NULL,
    baseline_hash TEXT,
    live_hash TEXT,
    reported_at BIGINT NOT NULL,
    PRIMARY KEY (machine_id, path)
);

CREATE TABLE IF NOT EXISTS persist_grants (
    approval_id TEXT PRIMARY KEY,
    machine_id TEXT NOT NULL,
    path TEXT NOT NULL,
    live_hash TEXT NOT NULL,
    issued_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS persist_grants_by_machine ON persist_grants (machine_id);
