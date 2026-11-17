-- Peer provider grants: an approval a peer hub presents on a forwarded call.
--
-- ADR 0050. A local provider grant names a team or a member on this hub. A peer
-- grant names a peer installation instead, and carries a one-time token the
-- peer presents with every forwarded call. The token is stored as its SHA-256,
-- so a copy of this database is not a working credential.
--
-- This is a sibling of `provider_grants` rather than more columns on it because
-- SQLite cannot relax the existing check that exactly one of the two local
-- grantee columns is set. The rules are the same: at least one hard cap, an
-- expiry in the future, one provider, an allowlist of models, and purposes.
--
-- Usage is per grant and per UTC day, written in the same transaction as the cap
-- check, so two forwarded calls cannot both read the old total and pass.

CREATE TABLE peer_grants (
    id                    TEXT PRIMARY KEY,
    grantor_user_id       TEXT NOT NULL REFERENCES users (id),
    peer_hub_id           TEXT NOT NULL,
    peer_fingerprint      TEXT NOT NULL,
    peer_member           TEXT NOT NULL DEFAULT '',
    provider_id           TEXT NOT NULL REFERENCES model_providers (id) ON DELETE CASCADE,
    allowed_models_json   TEXT NOT NULL,
    purposes_json         TEXT NOT NULL DEFAULT '[]',
    token_cap_day         BIGINT,
    token_cap_month       BIGINT,
    cost_cap_month_micros BIGINT,
    token_hash            TEXT NOT NULL UNIQUE,
    expires_at            BIGINT NOT NULL,
    state                 TEXT NOT NULL CHECK (state IN ('active', 'revoked')),
    created_at            BIGINT NOT NULL,
    revoked_at            BIGINT,
    CHECK (token_cap_day IS NOT NULL OR token_cap_month IS NOT NULL
           OR cost_cap_month_micros IS NOT NULL)
);

CREATE INDEX peer_grants_grantor ON peer_grants (grantor_user_id, state);
CREATE INDEX peer_grants_peer ON peer_grants (peer_fingerprint, state);

CREATE TABLE peer_grant_usage (
    grant_id    TEXT NOT NULL REFERENCES peer_grants (id) ON DELETE CASCADE,
    day         TEXT NOT NULL,
    tokens      BIGINT NOT NULL DEFAULT 0,
    cost_micros BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (grant_id, day)
);
