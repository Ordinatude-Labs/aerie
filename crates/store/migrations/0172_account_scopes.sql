-- Narrowing account scopes for one bot or one task.
--
-- A project maps the mail and calendar accounts it may use in `project_accounts`. A bot or a task
-- may be narrowed further: no rows here means the whole project mapping is open, and rows here
-- allow only the named `(kind, account)` pairs. A scope never grants an account the project does
-- not map: the project mapping is checked first and remains the authority.
CREATE TABLE bot_accounts (
    bot_id  TEXT NOT NULL REFERENCES bots (id) ON DELETE CASCADE,
    kind    TEXT NOT NULL CHECK (kind IN ('mail', 'calendar')),
    account TEXT NOT NULL,
    PRIMARY KEY (bot_id, kind, account)
);

CREATE TABLE task_accounts (
    task_id TEXT NOT NULL,
    kind    TEXT NOT NULL CHECK (kind IN ('mail', 'calendar')),
    account TEXT NOT NULL,
    PRIMARY KEY (task_id, kind, account)
);
