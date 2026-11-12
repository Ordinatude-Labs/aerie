-- What a project declares it is for, and what happened when a request did not fit it.
--
-- `categories` is a JSON array of words the project accepts, such as `change`, `review`, `support`.
-- An empty array is a project that declares nothing and therefore accepts any category: the default
-- is not a category called "nothing", it is no claim at all.
ALTER TABLE projects ADD COLUMN categories_json TEXT NOT NULL DEFAULT '[]';

-- One decision about a misfit, for the record and for the card a window reads.
CREATE TABLE project_fit_decisions (
    id           TEXT PRIMARY KEY,
    project      TEXT NOT NULL,
    category     TEXT NOT NULL,
    verdict      TEXT NOT NULL,
    signals_json TEXT NOT NULL DEFAULT '{}',
    action       TEXT NOT NULL DEFAULT 'refused',
    reason       TEXT NOT NULL DEFAULT '',
    decided_by   TEXT,
    decided_at   INTEGER NOT NULL
);

CREATE INDEX project_fit_decisions_project ON project_fit_decisions (project, decided_at);

-- A person's answer about one category in one project. `allow` and `deny` are remembered; the
-- scope columns exist for the design's user and project scopes, and this build writes `project`.
CREATE TABLE project_fit_preferences (
    id          TEXT PRIMARY KEY,
    project     TEXT NOT NULL,
    category    TEXT NOT NULL,
    decision    TEXT NOT NULL CHECK (decision IN ('allow', 'deny')),
    scope_type  TEXT NOT NULL DEFAULT 'project',
    scope_id    TEXT NOT NULL DEFAULT '',
    reason      TEXT NOT NULL DEFAULT '',
    created_by  TEXT,
    created_at  INTEGER NOT NULL,
    expires_at  INTEGER,
    UNIQUE (project, category)
);
