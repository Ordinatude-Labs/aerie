-- Envelope encryption: a data key per class, wrapped by the master key.
--
-- A sealed row names the data key version that sealed it, so a rotation can add
-- a new version and re-seal old rows later. A revoked version is refused.

CREATE TABLE key_versions (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    key_class    TEXT NOT NULL CHECK (key_class IN ('provider', 'secret', 'signing', 'capture', 'artifact')),
    version      INTEGER NOT NULL,
    wrapped_key  TEXT NOT NULL,
    state        TEXT NOT NULL CHECK (state IN ('active', 'retired', 'revoked')) DEFAULT 'active',
    created_at   INTEGER NOT NULL,
    retired_at   INTEGER,
    revoked_at   INTEGER,
    UNIQUE (key_class, version)
);

-- One active version per class. A rotation retires the old row first.
CREATE UNIQUE INDEX key_versions_one_active ON key_versions (key_class) WHERE state = 'active';

CREATE TRIGGER key_versions_no_delete
BEFORE DELETE ON key_versions
BEGIN
    SELECT RAISE(ABORT, 'key versions are not deleted; revoke them instead');
END;

-- A sealed row records the data key version that sealed it.
ALTER TABLE sealed_secrets ADD COLUMN key_class TEXT NOT NULL DEFAULT 'secret';
ALTER TABLE sealed_secrets ADD COLUMN key_version INTEGER NOT NULL DEFAULT 1;
