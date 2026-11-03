-- Secret providers: one record per configured source of secrets.
--
-- The reference a model sees is `secret://<provider>/<path>`, where the provider
-- is the name in this table. The kind is a property of the record rather than
-- part of the reference, so two servers of one kind can coexist and a reference
-- never changes when the backend moves.
--
-- `config_encrypted` holds the credential sealed with the master key. It is
-- never selected into the provider struct, never sent to an agent, and never
-- shown after entry. A local backend keeps its file path in `path`; a network
-- backend keeps the host it may reach in `host`, and the host is checked against
-- the provider's own allowlist before a request is made.
--
-- The allowlists are JSON arrays of strings. An entry matches a reference path
-- exactly, or as its first segment, which is the vault or namespace. A provider
-- with both lists empty resolves nothing: an allowlist that is absent is not a
-- wildcard.

CREATE TABLE secret_providers (
    id                  TEXT PRIMARY KEY,
    name                TEXT NOT NULL UNIQUE,
    kind                TEXT NOT NULL CHECK (kind IN (
                            'age', 'keepass', 'vault', 'bitwarden', 'onepassword',
                            'aws_secrets_manager', 'azure_key_vault',
                            'gcp_secret_manager', 'local_file', 'env', 'manual')),
    auth_mode           TEXT NOT NULL DEFAULT '',
    config_encrypted    TEXT NOT NULL DEFAULT '',
    path                TEXT NOT NULL DEFAULT '',
    host                TEXT NOT NULL DEFAULT '',
    allowed_vaults_json TEXT NOT NULL DEFAULT '[]',
    allowed_items_json  TEXT NOT NULL DEFAULT '[]',
    rate_limit_per_min  INTEGER NOT NULL DEFAULT 30,
    enabled             INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    created_by          TEXT REFERENCES users (id),
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL
);

CREATE INDEX secret_providers_kind ON secret_providers (kind, name);

-- One health check per attempt. The newest row per provider is what the
-- interface shows; the older rows are the history an operator reads when a
-- provider starts refusing.
CREATE TABLE secret_provider_health (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    provider_id TEXT NOT NULL REFERENCES secret_providers (id) ON DELETE CASCADE,
    checked_at  INTEGER NOT NULL,
    status      TEXT NOT NULL CHECK (status IN ('ok', 'refused', 'unreachable', 'unconfigured')),
    error_class TEXT NOT NULL DEFAULT '',
    latency_ms  INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX secret_provider_health_recent ON secret_provider_health (provider_id, checked_at);
