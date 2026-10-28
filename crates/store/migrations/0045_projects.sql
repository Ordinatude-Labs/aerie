-- A project is a name that work is attributed to.
--
-- The full project model in §7.45 carries repositories, criteria, and budgets. This is
-- the identifier that an API request can be attributed to and that a key can be bound
-- to, so a fleet that serves several clients can say which one an action was for.
CREATE TABLE projects (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL
);

-- A key may be bound to one project. A request may name a project in `X-Project`, and a
-- bound key may not name another.
ALTER TABLE api_keys ADD COLUMN project_id TEXT REFERENCES projects (id);
