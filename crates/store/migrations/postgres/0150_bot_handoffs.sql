-- A structured handoff between two bots on one squad's board (§7.15).
--
-- The record is what the receiving bot reads instead of the whole transcript: the task, the scope,
-- the current state, the files it touched, the commands it ran, the open questions, the blockers,
-- and the one next action. `transcript_ref` names the conversation a person can open for the rest.
--
-- A handoff moves the task's owner in the same act: the row here is the reason and the record, and
-- `board_reassignments` is the owner change the board already draws. Both rows name the bots and the
-- time, so a timeline can put them in one order.
CREATE TABLE bot_handoffs (
    id              TEXT PRIMARY KEY,
    task_id         TEXT NOT NULL REFERENCES board_tasks (id) ON DELETE CASCADE,
    from_bot_id     TEXT NOT NULL REFERENCES bots (id),
    to_bot_id       TEXT NOT NULL REFERENCES bots (id),
    scope           TEXT NOT NULL,
    state_json      TEXT NOT NULL,
    files_json      TEXT NOT NULL DEFAULT '[]',
    commands_json   TEXT NOT NULL DEFAULT '[]',
    questions_json  TEXT NOT NULL DEFAULT '[]',
    blockers_json   TEXT NOT NULL DEFAULT '[]',
    next_action     TEXT NOT NULL,
    transcript_ref  TEXT NOT NULL,
    created_at      BIGINT NOT NULL,
    CHECK (from_bot_id <> to_bot_id)
);

CREATE INDEX bot_handoffs_task ON bot_handoffs (task_id, created_at);
