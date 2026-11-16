-- Access requests and the decisions that answer them (§7.45.8).
--
-- A member who lacks another person's provider, machine, project, or resource asks for it, and the
-- request waits. Nothing is spent while it waits: the row is the pause, and the decision is what
-- lets a later call run.
--
-- The request carries what is needed and why, never a credential, a token, or a response body.
-- `request_hash` binds a decision to the request it answered, so an approval cannot be replayed for
-- a different task or provider when the federated path carries it between hubs.
--
-- `state` stays readable after the answer. A revoked provider grant and a denied request are both
-- facts an operator asks about; deleting either would make the audit a summary of itself.
--
-- A standing allowance must carry a cap and an expiry; the writer refuses one without them. A
-- provider allowance creates a `provider_grants` row and names it in `grant_id`, because the router
-- already checks that table and a second permission path would be a second answer.

CREATE TABLE access_requests (
    id                   TEXT PRIMARY KEY,
    requester_user_id    TEXT NOT NULL REFERENCES users (id),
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
    grant_id             TEXT REFERENCES provider_grants (id) ON DELETE SET NULL,
    request_hash         TEXT NOT NULL,
    decided_by_user_id   TEXT REFERENCES users (id),
    decided_at           INTEGER,
    expires_at           INTEGER NOT NULL,
    created_at           INTEGER NOT NULL,
    CHECK (requester_user_id <> target_user_id)
);

CREATE INDEX access_requests_target ON access_requests (target_user_id, state, created_at);
CREATE INDEX access_requests_requester ON access_requests (requester_user_id, state, created_at);
CREATE INDEX access_requests_denied ON access_requests (requester_user_id, kind, decision, state);
