-- How the master key is unlocked on this machine.
--
-- Migration 0003. The file was numbered 0004 while the numbering was in flux;
-- no install existed, so the gap is closed here.
--
-- One row per unlock method. The row holds the master key sealed under a key
-- that the method supplies, never the master key itself.
--
--   passkey:  the key comes from the WebAuthn PRF extension, bound to a credential
--   recovery: the key comes from the offline recovery string through Argon2id
--   tpm:      the key comes from a TPM sealed blob
--   keystore: the key comes from the operating system secret store

CREATE TABLE key_envelopes (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    method      TEXT NOT NULL CHECK (method IN ('passkey', 'recovery', 'tpm', 'keystore')),
    label       TEXT NOT NULL,
    kdf         TEXT NOT NULL CHECK (kdf IN ('hkdf-sha256', 'argon2id', 'none')),
    kdf_params  TEXT NOT NULL DEFAULT '',
    salt_hex    TEXT NOT NULL DEFAULT '',
    wrapped_key TEXT NOT NULL,
    verifier    TEXT NOT NULL DEFAULT '',
    created_at  INTEGER NOT NULL,
    last_used_at INTEGER,
    revoked_at  INTEGER
);

CREATE INDEX key_envelopes_method ON key_envelopes (method) WHERE revoked_at IS NULL;

CREATE TABLE passkey_credentials (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    credential_id TEXT NOT NULL UNIQUE,
    label         TEXT NOT NULL,
    rp_id         TEXT NOT NULL,
    cose_key_hex  TEXT NOT NULL,
    alg           INTEGER NOT NULL,
    sign_count    INTEGER NOT NULL DEFAULT 0,
    backup_eligible INTEGER NOT NULL DEFAULT 0,
    created_at    INTEGER NOT NULL,
    last_used_at  INTEGER,
    revoked_at    INTEGER
);

-- A challenge is single use. The hub writes one, the browser signs it, and the
-- hub refuses a second use.
CREATE TABLE passkey_challenges (
    challenge_hex TEXT PRIMARY KEY,
    purpose       TEXT NOT NULL CHECK (purpose IN ('enrol', 'unlock')),
    issued_at     INTEGER NOT NULL,
    expires_at    INTEGER NOT NULL,
    consumed_at   INTEGER
);

CREATE TRIGGER key_envelopes_no_delete
BEFORE DELETE ON key_envelopes
BEGIN
    SELECT RAISE(ABORT, 'key envelopes are not deleted; revoke them instead');
END;
