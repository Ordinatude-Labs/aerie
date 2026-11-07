-- Bots, and the three vaults a secret can live in.
--
-- A bot is a persona with a model and the instructions it answers under. Until now the product had
-- one assistant and no row to name it, so a second persona had nowhere to live and the window had
-- nothing to list. The row is deliberately small: a name, the model it asks (empty means the router
-- chooses, which is what the installation's own provider is for), and the instructions.
--
-- A vault entry is a **named secret with a scope**, sealed with the master key before it is written:
--
--   * `bot`  — one bot's own vault. The default place for something a single persona was told.
--   * `team` — a team's vault. The place for a key a group shares: a signing key, a vendor account.
--   * `hub`  — the installation's. The place for a secret any bot may be asked to use.
--
-- The scope is a column and not three tables, because the one question asked of a vault is "what may
-- this bot reach", and that is one query across the scopes it is allowed to see rather than three
-- that must agree. A name is unique within a scope and not across them: two teams may both hold a
-- secret called `deploy-key` and they are not the same secret.
--
-- The value is never selected into a struct that leaves the store: `ciphertext` is opened by the
-- master key at the one place that hands a value to a program, which is the injector. Nothing here
-- is a column a page can read.

CREATE TABLE bots (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL UNIQUE,
    model        TEXT NOT NULL DEFAULT '',
    instructions TEXT NOT NULL DEFAULT '',
    enabled      INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL
);

CREATE TABLE vault_entries (
    id           TEXT PRIMARY KEY,
    scope        TEXT NOT NULL CHECK (scope IN ('bot', 'team', 'hub')),
    -- The bot or team identifier, or the empty string for the installation's vault. A CHECK keeps
    -- the two shapes from mixing: a hub entry with an owner is a row nobody can explain.
    scope_id     TEXT NOT NULL DEFAULT '',
    name         TEXT NOT NULL,
    -- What the secret is for, in the words of the person who stored it. It is shown; the value is
    -- not.
    description  TEXT NOT NULL DEFAULT '',
    ciphertext   TEXT NOT NULL,
    created_by   TEXT REFERENCES users (id),
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL,
    UNIQUE (scope, scope_id, name),
    CHECK ((scope = 'hub' AND scope_id = '') OR (scope <> 'hub' AND scope_id <> ''))
);

CREATE INDEX vault_entries_scope ON vault_entries (scope, scope_id);
