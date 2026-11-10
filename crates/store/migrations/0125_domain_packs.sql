-- Domain packs: signed data that proposes a configuration, and takes effect only when approved.
--
-- §7.19, "Domain packs": a pack is a signed data bundle with role templates and aliases, task types
-- and evidence rules, workspace file templates, prompt fragments and checklists, connector presets,
-- a sandbox profile preset, and example routines. This migration is where a pack that has been
-- installed lives.
--
-- # Nothing takes effect until a person approves it
--
-- §7.19's first rule: "A pack cannot grant a capability by itself. It proposes a configuration; the
-- user or admin approves it." That is two columns and a `CHECK`: an install writes `state =
-- 'proposed'` and `enabled = 0`, and the `CHECK` refuses a row that is enabled while it is not
-- approved. A pack cannot be switched on by the act of installing it, and a bug in a later function
-- cannot make an unapproved pack active without the database refusing the write.
--
-- # The document is what was signed, so it is what is stored
--
-- `document` holds the exact JSON that was verified, and `sha256` holds the canonical hash of it.
-- A signature covers bytes, so keeping the bytes is the difference between "this pack was verified"
-- and "a pack with this name was verified once". `signature` is empty only for a pack that ships
-- inside the binary, and `source` says which of the two a row is: `built-in` or `file`.
--
-- # Versioned and pinned
--
-- `(pack_id, version)` is unique. Installing a second version is a new row and a new approval, and
-- the earlier row stays, so "which pack was active when" is a question the table answers.
CREATE TABLE domain_packs (
    id TEXT PRIMARY KEY,
    pack_id TEXT NOT NULL,
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    source TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    signature TEXT NOT NULL DEFAULT '',
    key_id TEXT NOT NULL DEFAULT '',
    document TEXT NOT NULL,
    state TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0,
    installed_at INTEGER NOT NULL,
    approved_at INTEGER,
    approved_by TEXT,
    UNIQUE (pack_id, version),
    CHECK (source IN ('built-in', 'file')),
    CHECK (state IN ('proposed', 'approved')),
    CHECK (enabled IN (0, 1)),
    -- The sentence above, as a constraint: an unapproved pack cannot be on.
    CHECK (state = 'approved' OR enabled = 0),
    -- An approved row names who approved it and when; an unapproved one names nobody.
    CHECK (
        (state = 'approved' AND approved_by IS NOT NULL AND approved_at IS NOT NULL) OR
        (state = 'proposed' AND approved_by IS NULL AND approved_at IS NULL)
    )
) STRICT;

CREATE INDEX domain_packs_state ON domain_packs (state, enabled);
