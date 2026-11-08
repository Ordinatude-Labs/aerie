-- A privilege the person granted, bound to the exact action it allows.
--
-- A tool call that the policy does not allow outright becomes a request: the window draws a card and
-- a person answers. The answer is a row, and the row is about an **action**, not a tool: `run` with
-- one argument vector is not `run` with any other, and a write to one path is not a write anywhere.
-- The hash is what makes that true; `action_json` is what the card shows, so a person sees the argv
-- they are allowing rather than a name.
--
-- Two answers are rows and one is not (ADR 0044):
--
--   * `once` — single use; `consumed_at` records the spend, and a spent row is never a grant again.
--   * `always` — a standing grant, listed in Settings and revocable.
--   * `session` — **not here**. The hub holds it in memory for its own lifetime, because a session
--     grant written to disk would survive a restart and the word would be a lie.
--
-- `refused` is kept rather than deleted: "the person said no to this exact action" is a fact a
-- transcript should be able to show, and a refusal that vanished would be asked again immediately.
CREATE TABLE privileges (
    id          TEXT PRIMARY KEY,
    -- The bot or installation the request was made for. A grant is not transferred between bots.
    subject     TEXT NOT NULL,
    -- The tool, for a card and a listing. Never what the decision is keyed on.
    tool        TEXT NOT NULL,
    -- The hash of the exact action: the argument vector, the path, the host and method.
    action_hash TEXT NOT NULL,
    -- The action as the card shows it. Never secret material: a command line can hold a path, not a key.
    action_json TEXT NOT NULL,
    -- pending, once, session, always, or refused. `session` is written only for the record of the
    -- decision; the hub never reads it back as a grant.
    scope       TEXT NOT NULL CHECK (scope IN ('pending', 'once', 'session', 'always', 'refused')),
    -- Who answered, when somebody did.
    granted_by  TEXT,
    created_at  INTEGER NOT NULL,
    decided_at  INTEGER,
    -- When a spent `once` grant was used, and when any grant stops being one.
    consumed_at INTEGER,
    expires_at  INTEGER
);

-- A grant is looked up by the action it allows, and only an unspent, unexpired one counts.
CREATE INDEX privileges_lookup ON privileges (subject, tool, action_hash, scope);

-- The window asks for what is waiting, newest first.
CREATE INDEX privileges_pending ON privileges (scope, created_at);
