-- API keys for the OpenAI-compatible endpoint.
--
-- One row is one key for one user. The hub shows the plaintext token once at
-- issue and keeps only its SHA-256 hash, so a copy of the database cannot be
-- used to call the API. `hint` is a short visible prefix, so a user can tell
-- two keys apart without the plaintext. A revoked key keeps its row, because
-- the audit trail needs it, and `revoked_at` stops the key from working.

CREATE TABLE api_keys (
    id           TEXT PRIMARY KEY,
    user_id      TEXT NOT NULL REFERENCES users (id),
    label        TEXT NOT NULL,
    hint         TEXT NOT NULL,
    secret_hash  TEXT NOT NULL UNIQUE,
    created_at   INTEGER NOT NULL,
    last_used_at INTEGER,
    revoked_at   INTEGER
);

CREATE INDEX api_keys_user ON api_keys (user_id);
