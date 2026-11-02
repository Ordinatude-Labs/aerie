-- Invitations: the only way a person joins a team.
--
-- An invitation is a single-use token with a role and a scope attached, and the
-- token is stored as a hash. That is the same rule the desktop ticket and the
-- enrolment token follow, for the same reason: a database that holds the token
-- itself is a database whose backup is a set of working invitations.
--
-- An invitation names a role and a scope, so accepting one is a grant and not a
-- membership on its own — a member with no binding holds nothing, which is the
-- rule `crates/store/src/teams.rs` keeps. Accepting therefore writes the member
-- and the binding in one transaction, or writes neither.
--
-- `email` is optional and is a check, not an address book: when it is set, the
-- person accepting must be that account. A team that invites by link leaves it
-- empty and relies on the token being single-use and short-lived.

CREATE TABLE invitations (
    id           TEXT PRIMARY KEY,
    team_id      TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    token_hash   TEXT NOT NULL UNIQUE,
    email        TEXT NOT NULL DEFAULT '',
    role_id      TEXT NOT NULL REFERENCES roles (id) ON DELETE CASCADE,
    scope_type   TEXT NOT NULL CHECK (scope_type IN ('team', 'project', 'machine')),
    scope_id     TEXT NOT NULL,
    invited_by   TEXT REFERENCES users (id),
    created_at   INTEGER NOT NULL,
    expires_at   INTEGER NOT NULL,
    accepted_by  TEXT REFERENCES users (id),
    accepted_at  INTEGER,
    revoked_at   INTEGER
);

CREATE INDEX invitations_team ON invitations (team_id, created_at);
