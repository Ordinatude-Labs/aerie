-- Machines, enrolment, jobs, and job output.
--
-- Output is hybrid on purpose: the first 256 KiB of a stream stays in the row,
-- because the UI reads the tail often. Beyond that, bytes go to a per-job ring
-- buffer file and the row keeps the location and the hash. A large build log
-- then costs file space instead of write-ahead log space.

CREATE TABLE machines (
    id             TEXT PRIMARY KEY,
    name           TEXT NOT NULL,
    hostname       TEXT NOT NULL,
    os             TEXT NOT NULL,
    arch           TEXT NOT NULL,
    agent_version  TEXT NOT NULL,
    integrity_hash TEXT,
    status         TEXT NOT NULL CHECK (status IN ('pending', 'active', 'quarantined', 'revoked')),
    labels_json    TEXT NOT NULL DEFAULT '[]',
    last_seen      INTEGER,
    enrolled_by    TEXT REFERENCES users (id),
    created_at     INTEGER NOT NULL,
    revoked_at     INTEGER
);

CREATE INDEX machines_status ON machines (status);

CREATE TABLE enrollment_tokens (
    id          TEXT PRIMARY KEY,
    token_hash  TEXT NOT NULL UNIQUE,
    hint        TEXT NOT NULL,
    uses_left   INTEGER NOT NULL DEFAULT 1,
    expires_at  INTEGER NOT NULL,
    created_by  TEXT NOT NULL REFERENCES users (id),
    created_at  INTEGER NOT NULL,
    used_at     INTEGER
);

CREATE TABLE machine_secrets (
    machine_id  TEXT PRIMARY KEY REFERENCES machines (id) ON DELETE CASCADE,
    secret_hash TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    rotated_at  INTEGER
);

CREATE TABLE jobs (
    id            TEXT PRIMARY KEY,
    machine_id    TEXT NOT NULL REFERENCES machines (id),
    conversation_id TEXT,
    kind          TEXT NOT NULL CHECK (kind IN ('exec', 'pty', 'internal')),
    argv_json     TEXT NOT NULL,
    cwd           TEXT NOT NULL,
    env_json      TEXT NOT NULL DEFAULT '{}',
    risk_class    TEXT NOT NULL CHECK (risk_class IN ('R0', 'R1', 'R2', 'R3')),
    network_policy TEXT NOT NULL CHECK (network_policy IN ('none', 'hub', 'allowlist')),
    status        TEXT NOT NULL CHECK (status IN ('queued', 'running', 'exited', 'failed', 'cancelled', 'denied')),
    exit_code     INTEGER,
    signal        INTEGER,
    requested_by  TEXT,
    approval_id   TEXT,
    created_at    INTEGER NOT NULL,
    started_at    INTEGER,
    finished_at   INTEGER
);

CREATE INDEX jobs_machine ON jobs (machine_id, created_at);
CREATE INDEX jobs_status ON jobs (status);

CREATE TABLE job_outputs (
    job_id        TEXT NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
    seq           INTEGER NOT NULL,
    stream        TEXT NOT NULL CHECK (stream IN ('stdout', 'stderr')),
    data          TEXT NOT NULL DEFAULT '',
    data_len      INTEGER NOT NULL DEFAULT 0,
    spill_path    TEXT,
    spill_offset  INTEGER,
    chunk_sha256  TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    PRIMARY KEY (job_id, seq, stream)
);

CREATE INDEX job_outputs_job ON job_outputs (job_id, seq);

-- A finished job keeps its summary whatever the retention does to the bytes.
CREATE TABLE job_summaries (
    job_id          TEXT PRIMARY KEY REFERENCES jobs (id) ON DELETE CASCADE,
    output_chain_sha256 TEXT NOT NULL,  -- hash chain over chunk hashes, not over the raw bytes
    stdout_bytes    INTEGER NOT NULL,
    stderr_bytes    INTEGER NOT NULL,
    spilled         INTEGER NOT NULL DEFAULT 0,
    truncated       INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL
);

CREATE TRIGGER machine_secrets_no_plaintext
BEFORE INSERT ON machine_secrets
WHEN length(NEW.secret_hash) < 32
BEGIN
    SELECT RAISE(ABORT, 'a machine secret is stored as a hash, never as text');
END;
