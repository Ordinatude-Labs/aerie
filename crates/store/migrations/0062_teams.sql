-- Teams: the first slice of the Version 2 layer.
--
-- Version 1 has one owner. Version 2 adds the idea that other people can be
-- given a role on a shared project, and the plan (§7.45) keeps the change
-- additive: every table that carries user data already has a scope column, and
-- nothing in v1 reads these.
--
-- This migration adds the four things a role actually needs. A **team** is the
-- named group. A **member** is a user's link to it, with a lifecycle state. A
-- **role** is data — a name and a list of permissions — so a team can define one
-- without a release. A **binding** is the part that grants something: a role,
-- applied to a scope (a project, a team), for a member. A role on its own grants
-- nothing, which is the whole reason bindings are a separate table.
--
-- The built-in roles are seeded here rather than in code, because a role that
-- exists only in a `match` cannot be reviewed by the person who is accountable
-- for it. `is_builtin` says only that it was seeded, not that it cannot be
-- changed: a team that edits a built-in role gets a row that differs from the
-- seed and is audited like any other change.
--
-- Visibility is a column on the records a team can reach, and `private` is the
-- default everywhere. A conversation that nobody shares stays exactly as private
-- as it is today, which is what makes this additive rather than a migration of
-- other people's data.

CREATE TABLE teams (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    slug         TEXT NOT NULL UNIQUE,
    description  TEXT NOT NULL DEFAULT '',
    policy_json  TEXT NOT NULL DEFAULT '{}',
    created_by   TEXT REFERENCES users (id),
    created_at   INTEGER NOT NULL,
    archived_at  INTEGER
);

CREATE TABLE team_members (
    id             TEXT PRIMARY KEY,
    team_id        TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    user_id        TEXT NOT NULL REFERENCES users (id),
    display_name   TEXT NOT NULL DEFAULT '',
    status         TEXT NOT NULL CHECK (status IN ('invited', 'active', 'suspended', 'left')),
    joined_at      INTEGER NOT NULL,
    suspended_for  TEXT NOT NULL DEFAULT '',
    UNIQUE (team_id, user_id)
);

CREATE INDEX team_members_team ON team_members (team_id, status);

CREATE TABLE roles (
    id               TEXT PRIMARY KEY,
    team_id          TEXT REFERENCES teams (id) ON DELETE CASCADE,
    name             TEXT NOT NULL,
    is_builtin       INTEGER NOT NULL DEFAULT 0,
    permissions_json TEXT NOT NULL,
    created_at       INTEGER NOT NULL,
    review_due_at    INTEGER,
    UNIQUE (team_id, name)
);

CREATE TABLE role_bindings (
    id          TEXT PRIMARY KEY,
    team_id     TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    member_id   TEXT NOT NULL REFERENCES team_members (id) ON DELETE CASCADE,
    role_id     TEXT NOT NULL REFERENCES roles (id) ON DELETE CASCADE,
    scope_type  TEXT NOT NULL CHECK (scope_type IN ('project', 'team', 'machine')),
    scope_id    TEXT NOT NULL,
    granted_by  TEXT REFERENCES users (id),
    granted_at  INTEGER NOT NULL,
    expires_at  INTEGER,
    UNIQUE (member_id, role_id, scope_type, scope_id)
);

CREATE INDEX role_bindings_member ON role_bindings (member_id, scope_type, scope_id);

-- A scope column on the two records a team will share first. A conversation or a
-- project that belongs to no team is a personal one, which is every row that
-- exists when this migration runs.
ALTER TABLE projects ADD COLUMN team_id TEXT REFERENCES teams (id);
ALTER TABLE conversations ADD COLUMN team_id TEXT REFERENCES teams (id);

-- `private` is the default, and it is the value the owner of the row sees. A
-- shared record moves to `project` or `team`; moving it back is an approved
-- action and not a side effect of anything else.
ALTER TABLE conversations ADD COLUMN visibility TEXT NOT NULL DEFAULT 'private';
ALTER TABLE projects ADD COLUMN visibility TEXT NOT NULL DEFAULT 'private';

-- The seeds. The permission list is the plan's role table turned into strings:
-- a permission names a verb and a thing, so a review can read it.
INSERT INTO roles (id, team_id, name, is_builtin, permissions_json, created_at) VALUES
    ('role-team-owner', NULL, 'team_owner', 1,
     '["members.manage","roles.manage","team.policy","team.delete"]', 0),
    ('role-project-owner', NULL, 'project_owner', 1,
     '["project.manage","project.members","project.criteria","project.approve","project.release"]',
     0),
    ('role-maintainer', NULL, 'maintainer', 1,
     '["project.config","project.approve","review.assign","repo.merge"]', 0),
    ('role-contributor', NULL, 'contributor', 1,
     '["task.create","job.run","review.open"]', 0),
    ('role-reviewer', NULL, 'reviewer', 1,
     '["evidence.read","review.sign"]', 0),
    ('role-stakeholder', NULL, 'stakeholder', 1,
     '["status.read","evidence.read","milestone.decide"]', 0),
    ('role-guest', NULL, 'guest', 1,
     '["project.read","task.read","comment.write"]', 0);
