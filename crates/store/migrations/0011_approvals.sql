-- Per-action approvals.
--
-- One row is one signed, single-use grant for one exact action on one machine.
-- The action hash covers the argv, so a grant for one command never allows a
-- different command. `consumed_at` records the single use.
--
-- `signature` is empty when the build has no HMAC primitive. An empty value
-- means unsigned, and the reader must not treat it as a valid signature.

CREATE TABLE approvals (
    id          TEXT PRIMARY KEY,
    machine_id  TEXT NOT NULL REFERENCES machines (id),
    action_hash TEXT NOT NULL,
    approver    TEXT NOT NULL REFERENCES users (id),
    issued_at   INTEGER NOT NULL,
    expires_at  INTEGER NOT NULL,
    consumed_at INTEGER,
    signature   TEXT NOT NULL
);

CREATE INDEX approvals_machine_action ON approvals (machine_id, action_hash);
