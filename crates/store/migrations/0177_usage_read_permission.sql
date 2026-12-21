-- The seeded team owner may read per-person spend for its team.
--
-- The permission is only a label on a role; it grants nothing until a binding names an active
-- member and the team scope. Upgrade the seeded role instead of editing an installation's custom
-- roles, and keep the exact built-in permission list in one place.
UPDATE roles
SET permissions_json = '["members.manage","roles.manage","team.policy","team.delete","usage.read"]'
WHERE id = 'role-team-owner'
  AND team_id IS NULL
  AND name = 'team_owner';
