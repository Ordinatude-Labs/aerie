-- One compaction of a conversation's context: what was dropped, and why.
--
-- A long conversation eventually stops fitting, and the choice is between losing the oldest turns
-- silently and recording that they were dropped. This table is the record: the focus hint the
-- person gave, the token counts on each side of the compaction, and a summary of what was removed.
--
-- `summary_json` holds counts and the retained range, not the removed text. Keeping the text would
-- make the table a second transcript, and a compaction exists to make the transcript smaller.
--
-- `decision` says why it happened: `suggested` when a person accepted a suggestion, `forced` when
-- the limit was reached, `manual` when somebody asked. The three are different answers to "why is
-- this conversation shorter", and the audit chain should not have to guess.
CREATE TABLE context_compactions (
    id              TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL,
    decision        TEXT NOT NULL CHECK (decision IN ('suggested', 'forced', 'manual')),
    focus_hint      TEXT,
    tokens_before   INTEGER NOT NULL,
    tokens_after    INTEGER NOT NULL,
    summary_json    TEXT NOT NULL,
    created_at      BIGINT NOT NULL
);

CREATE INDEX context_compactions_conversation
    ON context_compactions (conversation_id, created_at);
