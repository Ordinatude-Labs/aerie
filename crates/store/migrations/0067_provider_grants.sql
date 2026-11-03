-- Provider grants: sharing a provider is granting use, never copying a secret.
--
-- ADR 0019 and plan §7.45.7: a grant names the grantor, the grantee, one provider
-- instance, the models it may serve, the purposes it may serve them for, a daily
-- and a monthly token cap, a monthly cost cap, and an expiry. The grantee is a team
-- or one member, and exactly one of those columns is set.
--
-- A grant is deliberately bounded. The store refuses one with no cap at all, and
-- one with no expiry, for the same reason a standing approval is refused: a grant
-- nobody revisits is a grant nobody can revoke in time. A narrow grant — one
-- provider, one model, one purpose — is the normal case and not a restriction.
--
-- Usage is recorded per grant and per UTC day rather than recomputed from the call
-- log, because a cap has to be checked before a call and a sum over the log is a
-- scan of everything the installation ever did. `grant_usage` is the row a cap
-- lookup reads, and it is written in the same transaction as the call it accounts
-- for, so a cap cannot be exceeded by two calls that both read the old total.
--
-- `state` is a column and not a timestamp, because a revoked grant must stay
-- readable: the call log points at it and an operator asks why a call stopped.
--
-- Money is an integer of millionths of a dollar and not a float. A cap that is
-- compared with `>=` against a rounded sum is a cap that can be exceeded by a
-- fraction, and a float column makes that rounding invisible. The plan names the
-- column `cost_cap_month_usd`; the unit is in the name here instead, because a
-- column called `_usd` that holds micro-dollars would be a trap.

CREATE TABLE provider_grants (
    id                   TEXT PRIMARY KEY,
    grantor_user_id      TEXT NOT NULL REFERENCES users (id),
    grantee_team_id      TEXT REFERENCES teams (id) ON DELETE CASCADE,
    grantee_member_id    TEXT REFERENCES team_members (id) ON DELETE CASCADE,
    provider_id          TEXT NOT NULL REFERENCES model_providers (id) ON DELETE CASCADE,
    allowed_models_json  TEXT NOT NULL,
    allowed_purposes_json TEXT NOT NULL DEFAULT '[]',
    token_cap_day        INTEGER,
    token_cap_month      INTEGER,
    cost_cap_month_micros INTEGER,
    expires_at           INTEGER NOT NULL,
    state                TEXT NOT NULL CHECK (state IN ('active', 'revoked')),
    created_at           INTEGER NOT NULL,
    revoked_at           INTEGER,
    CHECK ((grantee_team_id IS NULL) <> (grantee_member_id IS NULL)),
    CHECK (token_cap_day IS NOT NULL OR token_cap_month IS NOT NULL
           OR cost_cap_month_micros IS NOT NULL)
);

CREATE INDEX provider_grants_grantor ON provider_grants (grantor_user_id, state);
CREATE INDEX provider_grants_team ON provider_grants (grantee_team_id, state);
CREATE INDEX provider_grants_member ON provider_grants (grantee_member_id, state);

CREATE TABLE grant_usage (
    grant_id     TEXT NOT NULL REFERENCES provider_grants (id) ON DELETE CASCADE,
    day          TEXT NOT NULL,
    tokens       INTEGER NOT NULL DEFAULT 0,
    cost_micros  INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (grant_id, day)
);
