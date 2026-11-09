-- The squad's shared workspace: markdown files two or more bots work from, every write a version,
-- every version carrying the bot, the time, the content's hash, and a diff.
--
-- §7.15's workspace is not a bot's own directory. A bot's workspace is `<data>/workspaces/<name>`
-- (`crates/store/src/bots.rs`), one per bot, mounted into that bot's container. This is a second
-- directory, `<data>/squad-workspaces/<slug>-<id>`, and the two must never be the same path: a
-- squad workspace a container mounted would let one bot write another's private files.
--
-- # The table is the history, the directory is the current state
--
-- A row here is one version of one file. `content` is the whole file at that version and `diff` is
-- the unified line diff from the version before it — both are stored, because "full history" means
-- a version's text can be read back, and "a diff" means one can be shown without the reader having
-- to hold two texts. The cost is storage: a file of n versions holds n copies of its text. That is
-- the price of a history nobody has to reconstruct, and it is why a file is capped in code.
--
-- A table rather than a git repository under the data directory: git would give the diff and the
-- history for free, and it would add a process dependency to the hub — a `git` binary in every
-- installation's PATH, a repository to repair when a write is interrupted, and a second model of
-- identity (a commit author) beside the row that already says which bot wrote. The store is
-- already the thing this installation keeps its state in.
--
-- # Append-only files are a rule, not a constraint
--
-- `decisions.md` and `requests.md` refuse a new version that does not begin with the old one
-- (`crates/store/src/squad_workspace.rs`). SQLite cannot express "starts with the previous row's
-- `content`" in a `CHECK`, and the refusal has to be a sentence a bot can read; so the rule is in
-- the store, and this table is the record every write passes through.
--
-- # Locks
--
-- A lock is a row with an expiry. It is short-lived (30 seconds), released by the write that took
-- it, and reclaimable when a holder died: a lock that outlived its holder must never need a person
-- to clear it. The row is keyed by (squad, path), so two files are locked independently, and the
-- second writer is told who holds it rather than waiting silently.
CREATE TABLE workspace_versions (
    id         TEXT PRIMARY KEY,
    squad_id   TEXT NOT NULL REFERENCES squads (id),
    -- The file, relative to the squad's workspace directory. Validated against the same rule a bot
    -- workspace is: no absolute path, no `..`, no backslash, no colon, no control character.
    path       TEXT NOT NULL,
    -- One-based and increasing per file. A version is never updated or deleted.
    version    INTEGER NOT NULL,
    -- The whole file at this version.
    content    TEXT NOT NULL,
    -- The lowercase hex SHA-256 of `content`, which is what an optimistic writer checks.
    hash       TEXT NOT NULL,
    -- The unified line diff from the previous version. A first version diffs from an empty file.
    -- Never empty: a write that changes nothing is refused before it reaches here.
    diff       TEXT NOT NULL,
    -- The bot that wrote it, as an identifier, and the name the window draws. Null is the empty
    -- template the hub made for a new squad: the hub is not a bot, and pretending one wrote it
    -- would put a bot's name on text it did not write.
    author     TEXT REFERENCES bots (id),
    at         BIGINT NOT NULL,
    UNIQUE (squad_id, path, version)
);

CREATE INDEX workspace_versions_file ON workspace_versions (squad_id, path, version DESC);

-- One lock on one file. A row whose `expires_at` has passed is not a lock: it is reclaimed by the
-- next writer, and the TTL is the whole of the grace a dead holder gets.
CREATE TABLE workspace_locks (
    squad_id    TEXT NOT NULL REFERENCES squads (id),
    path        TEXT NOT NULL,
    -- The bot holding it, and the token the holder must present to release it or write under it.
    holder      TEXT NOT NULL REFERENCES bots (id),
    token       TEXT NOT NULL,
    acquired_at BIGINT NOT NULL,
    expires_at  BIGINT NOT NULL,
    PRIMARY KEY (squad_id, path)
);
