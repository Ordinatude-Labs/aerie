-- A project is the identifier work is attributed to, and §7.45 gives it a repository
-- and a budget. The repository is where the work lives; the budget is what the
-- project may spend in one UTC day. Both are optional: a project with no budget is
-- unbounded, and a project with no repository names nothing.
ALTER TABLE projects ADD COLUMN repository TEXT;
ALTER TABLE projects ADD COLUMN daily_call_budget INTEGER;
ALTER TABLE projects ADD COLUMN daily_token_budget INTEGER;

-- Spend is counted per project and per UTC day, and the row is created by the first
-- request of the day. A day that has no row has spent nothing.
CREATE TABLE project_usage (
    project_id TEXT NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    day        TEXT NOT NULL,
    calls      INTEGER NOT NULL DEFAULT 0,
    tokens     INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (project_id, day)
);
