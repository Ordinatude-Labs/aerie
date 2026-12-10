-- Which mail and calendar accounts a project may use.
--
-- An account is a named mail or calendar account with a kind and a label, and an operator maps it
-- to a project. The mapping is data, not authority: it does not bind a key, widen a scope, or move
-- a request. It is what the project-fit check reads, so a request that names an account the active
-- project does not map parks the same question a category misfit raises.
--
-- `secret_ref` is a reference to a secret another table holds, never the secret itself. It is empty
-- unless a later build needs one.
CREATE TABLE project_accounts (
    id         TEXT PRIMARY KEY,
    project    TEXT NOT NULL,
    kind       TEXT NOT NULL CHECK (kind IN ('mail', 'calendar')),
    account    TEXT NOT NULL,
    label      TEXT NOT NULL DEFAULT '',
    secret_ref TEXT NOT NULL DEFAULT '',
    created_by TEXT,
    created_at BIGINT NOT NULL,
    UNIQUE (project, kind, account)
);

CREATE INDEX project_accounts_account ON project_accounts (kind, account);
