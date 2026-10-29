-- A tool call from an API client that needs an owner approval. The row is the
-- request; the grant is the `approvals` row that a matching `aerie-hub approve`
-- issues. The client polls the request, and the poll is what the row answers.

CREATE TABLE api_approvals (
    id          TEXT PRIMARY KEY,
    machine_id  TEXT NOT NULL,
    action_hash TEXT NOT NULL,
    argv_json   TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    expires_at  INTEGER NOT NULL,
    notified_at INTEGER
);

CREATE INDEX api_approvals_machine ON api_approvals (machine_id, action_hash);
