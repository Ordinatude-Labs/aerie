-- Access requests that arrive from a paired installation (ADR 0050).
--
-- A local request names two accounts on this hub. A peer request names an account here as the
-- target and a member of the peer as the requester, so it is a sibling of `access_requests`
-- rather than more columns on it: the local table requires a local requester account and its
-- grantee checks do not fit a peer.
--
-- `peer_request_id` is the peer's own identifier for the question, and the pair with the
-- fingerprint is unique: a peer that resends a request (a retry after a lost answer, say) joins the
-- row already here instead of asking twice. `delivered_at` is when this hub sent the decision back;
-- a decision that could not be sent stays readable and undelivered rather than silently lost.
--
-- A provider allowance mints a `peer_grants` row and names it in `peer_grant_id`; the token travels
-- in the decision message once and is never stored here.

CREATE TABLE peer_access_requests (
    id                   TEXT PRIMARY KEY,
    peer_hub_id          TEXT NOT NULL REFERENCES peer_hubs (id) ON DELETE CASCADE,
    peer_fingerprint     TEXT NOT NULL,
    peer_member          TEXT NOT NULL DEFAULT '',
    peer_request_id      TEXT NOT NULL,
    target_user_id       TEXT NOT NULL REFERENCES users (id),
    kind                 TEXT NOT NULL CHECK (kind IN ('provider', 'machine', 'project', 'resource')),
    scope_type           TEXT NOT NULL DEFAULT '',
    scope_id             TEXT NOT NULL DEFAULT '',
    summary              TEXT NOT NULL,
    reason               TEXT NOT NULL,
    task                 TEXT NOT NULL DEFAULT '',
    provider_id          TEXT REFERENCES model_providers (id) ON DELETE SET NULL,
    models_json          TEXT NOT NULL DEFAULT '[]',
    purposes_json        TEXT NOT NULL DEFAULT '[]',
    state                TEXT NOT NULL CHECK (state IN ('open', 'allowed', 'denied', 'expired')),
    decision             TEXT NOT NULL DEFAULT '',
    decision_scope       TEXT NOT NULL DEFAULT '',
    decision_cap_tokens  INTEGER,
    decision_cap_micros  INTEGER,
    decision_expires_at  INTEGER,
    peer_grant_id        TEXT REFERENCES peer_grants (id) ON DELETE SET NULL,
    decided_at           INTEGER,
    delivered_at         INTEGER,
    expires_at           INTEGER NOT NULL,
    created_at           INTEGER NOT NULL,
    UNIQUE (peer_fingerprint, peer_request_id)
);

CREATE INDEX peer_access_requests_target ON peer_access_requests (target_user_id, state, created_at);
