-- Long-term memory: what a bot was told, and where it was told from.
--
-- A memory entry is a sentence a bot may be asked to remember later: a fact, a preference, a
-- procedure, a decision, or a lesson. The text is the entry; everything else says what kind of claim
-- it is, whose it is, who said it, and how sure they were.
--
-- `kind` and `scope` are plain `TEXT` with **no** `CHECK`, deliberately. SQLite cannot widen a CHECK
-- constraint, so a sixth kind would mean rebuilding a table whose rows are the whole of what a bot
-- knows, and a list that lived in the schema would also be a second copy of the list the store
-- validates against. Both are validated in `crates/store/src/memory.rs`, where widening is an edit
-- rather than a migration. `pinned` and `forgotten` are booleans and cannot grow a sixth value, so
-- their CHECK stays.
--
-- `scope_key` names the thing the scope is: a user identifier, a workspace name, a squad identifier,
-- a machine identifier, or a conversation identifier. It is required rather than defaulted, because
-- an entry whose owner is empty is one that no scope can be searched for.
--
-- `source` is the citation the prompt shows beside the entry. An empty source is allowed — a person
-- may remember something they cannot cite — and the text says so where it is shown, because a claim
-- with no source is a claim the reader has to weigh differently (§7.35).
--
-- `expires_at` is Unix seconds and `NULL` means never. `forgotten` is a timestamp in spirit but a
-- flag in practice: forgetting removes an entry from search and from every future prompt, and it
-- keeps the row so an audit can still say the bot once knew it.
CREATE TABLE memory (
    id          TEXT PRIMARY KEY,
    entry       TEXT NOT NULL,
    kind        TEXT NOT NULL,
    scope       TEXT NOT NULL,
    scope_key   TEXT NOT NULL,
    source      TEXT NOT NULL DEFAULT '',
    author      TEXT NOT NULL DEFAULT '',
    confidence  DOUBLE PRECISION NOT NULL DEFAULT 1.0,
    created_at  BIGINT NOT NULL,
    expires_at  BIGINT,
    pinned      BIGINT NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
    forgotten   BIGINT NOT NULL DEFAULT 0 CHECK (forgotten IN (0, 1)),
    updated_at  BIGINT NOT NULL
);

-- The read a prompt makes: live rows of one scope, pinned first, newest next.
CREATE INDEX memory_scope ON memory (scope, scope_key, forgotten, pinned, created_at);

-- The read a search makes: every live row, newest first.
CREATE INDEX memory_live ON memory (forgotten, pinned, created_at);
