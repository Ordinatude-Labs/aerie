-- Phase 0 schema: the single owner, the default workspace, policy and prompt
-- bundle versioning, runs, the audit hash chain, and the sealed secret store.
-- Version 1 of Aerie has exactly one user and one workspace.

CREATE TABLE users (
    id            TEXT PRIMARY KEY,
    username      TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    role          TEXT NOT NULL CHECK (role = 'owner'),
    disabled      INTEGER NOT NULL DEFAULT 0,
    created_at    INTEGER NOT NULL
);

CREATE TRIGGER users_single_owner
BEFORE INSERT ON users
WHEN (SELECT COUNT(*) FROM users) >= 1
BEGIN
    SELECT RAISE(ABORT, 'aerie is a single-owner installation');
END;

CREATE TABLE workspaces (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    is_default INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

CREATE UNIQUE INDEX workspaces_one_default ON workspaces (is_default) WHERE is_default = 1;

CREATE TRIGGER workspaces_single_default
BEFORE INSERT ON workspaces
WHEN NEW.is_default = 1 AND (SELECT COUNT(*) FROM workspaces WHERE is_default = 1) >= 1
BEGIN
    SELECT RAISE(ABORT, 'aerie has one default workspace');
END;

CREATE TABLE setup_state (
    id           INTEGER PRIMARY KEY CHECK (id = 1),
    step         TEXT NOT NULL,
    completed_at INTEGER,
    completed_by TEXT REFERENCES users (id)
);

CREATE TABLE policies (
    id                   TEXT PRIMARY KEY,
    scope_type           TEXT NOT NULL CHECK (scope_type IN ('global', 'user', 'machine')),
    scope_id             TEXT,
    mode                 TEXT NOT NULL,
    rules_json           TEXT NOT NULL DEFAULT '[]',
    path_roots_json      TEXT NOT NULL DEFAULT '[]',
    protected_paths_json TEXT NOT NULL DEFAULT '[]',
    updated_by           TEXT NOT NULL REFERENCES users (id),
    updated_at           INTEGER NOT NULL
);

CREATE TABLE policy_bundles (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    version         TEXT NOT NULL,
    manifest_sha256 TEXT NOT NULL,
    status          TEXT NOT NULL CHECK (status IN ('draft', 'applied', 'retired')),
    applied_at      INTEGER,
    applied_by      TEXT REFERENCES users (id),
    UNIQUE (name, version)
);

CREATE TABLE prompt_bundles (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    version         TEXT NOT NULL,
    manifest_sha256 TEXT NOT NULL,
    status          TEXT NOT NULL CHECK (status IN ('draft', 'applied', 'retired')),
    applied_at      INTEGER,
    applied_by      TEXT REFERENCES users (id),
    UNIQUE (name, version)
);

CREATE TABLE runs (
    id                    TEXT PRIMARY KEY,
    conversation_id       TEXT,
    policy_bundle_id      TEXT NOT NULL REFERENCES policy_bundles (id),
    policy_bundle_version TEXT NOT NULL,
    policy_bundle_sha256  TEXT NOT NULL,
    prompt_bundle_id      TEXT NOT NULL REFERENCES prompt_bundles (id),
    prompt_bundle_version TEXT NOT NULL,
    prompt_bundle_sha256  TEXT NOT NULL,
    created_at            INTEGER NOT NULL
);

CREATE TABLE hub_keys (
    key_id                TEXT PRIMARY KEY,
    role                  TEXT NOT NULL,
    public_key            TEXT NOT NULL,
    private_key_encrypted TEXT NOT NULL,
    valid_from            INTEGER NOT NULL,
    valid_until           INTEGER,
    revoked               INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE sealed_secrets (
    id         TEXT PRIMARY KEY,
    purpose    TEXT NOT NULL,
    ciphertext TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE audit_events (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    ts            INTEGER NOT NULL,
    actor_user_id TEXT,
    machine_id    TEXT,
    action        TEXT NOT NULL,
    detail_json   TEXT NOT NULL,
    prev_hash     TEXT NOT NULL,
    hash          TEXT NOT NULL
);

CREATE INDEX audit_events_ts ON audit_events (ts);

CREATE TRIGGER audit_events_no_update
BEFORE UPDATE ON audit_events
BEGIN
    SELECT RAISE(ABORT, 'audit rows are append-only');
END;

CREATE TRIGGER audit_events_no_delete
BEFORE DELETE ON audit_events
BEGIN
    SELECT RAISE(ABORT, 'audit rows are append-only');
END;
