-- The tokens this hub received for another installation's provider (ADR 0050).
--
-- A peer's `access.decision` carries a grant token once. The token is a bearer credential for one
-- provider, a model list, purposes, and an expiry, so it is sealed with this hub's master key like
-- a provider credential; the row holds the ciphertext, never the value.
--
-- A newer decision for the same peer and provider revokes the older row in the same transaction:
-- the paying hub has rotated, and a stale token would only produce a refusal at the next call.

CREATE TABLE peer_tokens (
    id               TEXT PRIMARY KEY,
    peer_hub_id      TEXT NOT NULL REFERENCES peer_hubs (id) ON DELETE CASCADE,
    peer_fingerprint TEXT NOT NULL,
    grant_id         TEXT NOT NULL,
    provider         TEXT NOT NULL,
    models_json      TEXT NOT NULL,
    purposes_json    TEXT NOT NULL DEFAULT '[]',
    sealed_token     TEXT NOT NULL,
    expires_at       INTEGER NOT NULL,
    state            TEXT NOT NULL CHECK (state IN ('active', 'revoked')),
    created_at       INTEGER NOT NULL
);

CREATE INDEX peer_tokens_model ON peer_tokens (state, expires_at);
