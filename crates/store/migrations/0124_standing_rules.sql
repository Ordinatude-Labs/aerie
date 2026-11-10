-- Standing rules: an owner's explicit "never do this", checked where an action is about to run.
--
-- §7.15, "External integrations": "Standing rules are explicit records, for example: only publish
-- items the human created; never force-push; never comment without approval; never delete without
-- approval." This migration is that record.
--
-- # There is no verdict column, and that is the point
--
-- The brief says a standing rule can only ever REFUSE. That is not enforced by a check in a
-- function, where a later caller could forget it; it is enforced by the shape of the table. There
-- is no `effect`, no `allow`, and no `verdict` column, so a row has exactly one meaning: when
-- `pattern` and `condition` match an action in this rule's scope, the action does not run. A rule
-- that "permits" cannot be written into this schema, and a rule therefore cannot turn a refusal
-- into an allow, widen a grant, or lower a risk class.
--
-- # The three scopes
--
-- `installation` is the whole hub and has no `scope_id`. `squad` is one squad and `bot` is one bot,
-- each with the identifier in `scope_id`. The narrower scope wins only in the sense that it is
-- named first in a refusal; any match refuses, so there is no precedence to get wrong.
--
-- # `pattern` and `condition` are two different questions
--
-- `pattern` is a glob over the **tool name** — `connector_write`, `run_host`, `*`. `condition` is a
-- glob over the action as the permission card draws it (an argv joined, a path, or compact JSON),
-- and an empty condition matches any action of that tool. Two globs, both with `*` and nothing
-- else: a rule is an owner's sentence, not a programming language, and one that could call a
-- function would be code wearing a record's clothes.
--
-- # Only the owner writes here
--
-- `owner` is the account that wrote the rule, and it is carried into the refusal and the audit row
-- so a person can ask who decided. The rows are read by the gate on every gated action, so the
-- index is on the columns the query filters by.
CREATE TABLE standing_rules (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    scope TEXT NOT NULL,
    scope_id TEXT,
    pattern TEXT NOT NULL,
    condition TEXT NOT NULL DEFAULT '',
    owner TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    CHECK (scope IN ('installation', 'squad', 'bot')),
    CHECK (enabled IN (0, 1)),
    -- A scoped rule with no scope is a rule about nothing; an installation rule with one is a rule
    -- that claims a narrower audience than it has.
    CHECK (
        (scope = 'installation' AND scope_id IS NULL) OR
        (scope <> 'installation' AND scope_id IS NOT NULL)
    ),
    -- An empty pattern would match every tool by accident. "Never do anything" is not a rule
    -- anybody means to write, and an empty column is more likely a mistake than a decision.
    CHECK (length(pattern) > 0),
    CHECK (length(name) > 0)
) STRICT;

CREATE INDEX standing_rules_scope ON standing_rules (scope, scope_id, enabled);
