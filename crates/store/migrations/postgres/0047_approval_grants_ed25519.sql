-- An approval is now signed with the hub's Ed25519 key, so the row records the
-- nonce that the agent spends and the key that signed it. A row issued before
-- this migration has an empty value in both columns and fails verification,
-- which is the fail-closed answer: it can no longer be spent.

ALTER TABLE approvals ADD COLUMN nonce TEXT NOT NULL DEFAULT '';
ALTER TABLE approvals ADD COLUMN key_id TEXT NOT NULL DEFAULT '';

CREATE INDEX approvals_key ON approvals (key_id);
