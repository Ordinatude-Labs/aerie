-- The commit status a bundle hash is read from.
--
-- §7.49.192. The v1 evidence path takes the expected bundle hash from a flag, so the hash comes
-- from whoever ran the command. That is safe against a bot — a bot cannot run the hub command — and
-- weak against the owner's own mistake: a hash pasted from the wrong commit, or from the wrong
-- workflow, verifies the artefact against itself.
--
-- A source is where the hash really lives: a Git host, a repository, and the status context that
-- the build posts the bundle hash under. Reading it needs a token, so the token is a column and it
-- is sealed with the master key before it is written — this table never holds a plaintext
-- credential.
--
-- `host` is a name and not a URL: the transport decides TLS from whether the name is loopback, so a
-- source cannot ask the hub for a plaintext connection to a remote host by writing `http://`.
CREATE TABLE IF NOT EXISTS commit_status_sources (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL UNIQUE,
    host       TEXT NOT NULL,
    owner      TEXT NOT NULL,
    repo       TEXT NOT NULL,
    context    TEXT NOT NULL,
    sealed     TEXT NOT NULL,
    created_by TEXT REFERENCES users (id),
    created_at INTEGER NOT NULL
);
