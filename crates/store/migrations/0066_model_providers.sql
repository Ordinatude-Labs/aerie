-- Model providers: one row per provider instance, owned by one person.
--
-- ADR 0019 settles the design. A provider is a name, a kind, a base URL, the
-- models it may serve, and a credential sealed with the master key. The row that
-- belongs to a user is that user's credential; the row with no owner is the
-- installation's own provider, which is what the environment variables used to
-- be, so a single-account installation keeps working and there is one code path.
--
-- The credential column holds a sealed value and never a plaintext one. It is the
-- same shape `secret_providers.config_encrypted` uses, and for the same reason: a
-- backup is a copy of the database, so a plaintext credential in a row is a
-- plaintext credential in every backup.
--
-- `allowed_models_json` is the list the provider may serve. A grant narrows it
-- further; nothing widens it. An empty list is refused by the store, because a
-- provider that serves nothing is a row that cannot be used and cannot be
-- reviewed for what it permits.

CREATE TABLE model_providers (
    id                   TEXT PRIMARY KEY,
    owner_user_id        TEXT REFERENCES users (id),
    name                 TEXT NOT NULL,
    kind                 TEXT NOT NULL CHECK (kind IN ('openai-compatible', 'ollama', 'neuralwatt')),
    base_url             TEXT NOT NULL,
    sealed_credential    TEXT NOT NULL DEFAULT '',
    allowed_models_json  TEXT NOT NULL DEFAULT '[]',
    enabled              INTEGER NOT NULL DEFAULT 1,
    created_at           INTEGER NOT NULL,
    updated_at           INTEGER NOT NULL,
    UNIQUE (owner_user_id, name)
);

CREATE INDEX model_providers_owner ON model_providers (owner_user_id, enabled);
