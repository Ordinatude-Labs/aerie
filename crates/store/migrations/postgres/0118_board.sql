-- The squad's task board: the tasks a squad works from, and the reassignments that moved them.
--
-- **The name is `board_tasks`, and not `tasks`.** `tasks` belongs to the job table migration `0014`
-- created: a unit of work handed to a machine, with `pending`/`claimed`/`running`/`done`/`failed`/
-- `cancelled` and a payload for an agent. This is a different thing — a unit of work a squad talks
-- about, with an owner, an artefact, evidence, and a blocker — and two tables with one name would
-- make every query that says `tasks` read as one of them by luck. The board's rows carry the
-- `board_` prefix so a reader can tell which table a column came from. Its boards are `boards`,
-- which collides with nothing.
--
-- # The lifecycle is the board's own
--
-- §7.15's rules name the states the board moves through, and none of them is a job's:
--
--   * `open` — on the board, nobody has it;
--   * `assigned` — one owner, and work has **not** started. Assignment alone never makes a task
--     `active`; the owner's report does (§7.15);
--   * `active` — the owner reported work started, and it counts against the WIP limit;
--   * `blocked` — with a named blocker and a named owner for the unblock;
--   * `done` — with evidence, by the owner, and confirmed by a reviewer when it needs verification;
--   * `cancelled` — closed without a result, and it never needed evidence because no one claims one.
--
-- A `CHECK` would be the obvious place for those six. It is not used, for the reason migration
-- `0114` learned: SQLite cannot widen a `CHECK`, and the board's lifecycle will outlive this build.
-- `state` and `priority` are validated in `crates/store/src/board.rs`, where the sentence a caller
-- reads is written anyway.
--
-- # One owner
--
-- `owner` is one bot's **identifier**, not its name: a bot can be renamed, and a task that lost its
-- owner to a rename would silently become unowned. It is null while the task is `open`, and every
-- transition that gives it an owner writes exactly one value — there is no second owner column and
-- no row of owners. A reassignment is not an update to a list; it is the history row below plus this
-- column's new value, written in one transaction.
--
-- # The reassignment history is its own table
--
-- §7.15: "One owner per task. Reassignment is an explicit event with a reason." An event is a row,
-- and a row is append-only: the triggers refuse an update and a delete the way the audit log's do.
-- A history that could be rewritten would let the reason be removed after the fact, which is the
-- whole thing the rule exists to prevent.
CREATE TABLE boards (
    id         TEXT PRIMARY KEY,
    -- The squad that works from it. A squad can have more than one board; the window draws the
    -- first, and a board with no tasks is still a board.
    squad_id   TEXT NOT NULL REFERENCES squads (id),
    name       TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    UNIQUE (squad_id, name)
);

CREATE INDEX boards_squad ON boards (squad_id, created_at);

CREATE TABLE board_tasks (
    id                 TEXT PRIMARY KEY,
    board_id           TEXT NOT NULL REFERENCES boards (id),
    title              TEXT NOT NULL,
    description        TEXT NOT NULL DEFAULT '',
    -- One bot's identifier, or null while the task is on the board and unclaimed.
    owner              TEXT REFERENCES bots (id),
    -- `open`, `assigned`, `active`, `blocked`, `done`, or `cancelled`. Validated in code.
    state              TEXT NOT NULL DEFAULT 'open',
    -- `low`, `normal`, `high`, or `urgent`. Validated in code.
    priority           TEXT NOT NULL DEFAULT 'normal',
    -- What the task produced: a test result, a command log, a screenshot's path, or a review record.
    -- Empty until the owner leaves one, and a task cannot become `done` while it is empty.
    evidence           TEXT NOT NULL DEFAULT '',
    -- The named blocker, and the bot expected to clear it. Both are required while `state` is
    -- `blocked`; the store refuses a blocked task that names neither.
    blocker            TEXT NOT NULL DEFAULT '',
    unblock_owner      TEXT REFERENCES bots (id),
    -- Whether this task needs a reviewer's confirmation before it can be `done`.
    needs_verification BIGINT NOT NULL DEFAULT 0,
    -- The reviewer who confirmed it, as a bot identifier. Empty until one does.
    verified_by        TEXT REFERENCES bots (id),
    created_at         BIGINT NOT NULL,
    updated_at         BIGINT NOT NULL
);

CREATE INDEX board_tasks_board ON board_tasks (board_id, state, created_at);
CREATE INDEX board_tasks_owner ON board_tasks (owner, state);

-- One reassignment: who moved a task, to whom, when, and why. Never updated, never deleted.
CREATE TABLE board_reassignments (
    id         TEXT PRIMARY KEY,
    task_id    TEXT NOT NULL REFERENCES board_tasks (id),
    -- The bot the task left, as an identifier, or empty when it was unowned.
    from_owner TEXT NOT NULL DEFAULT '',
    -- The bot it went to, as an identifier. A reassignment always names a new owner.
    to_owner   TEXT NOT NULL REFERENCES bots (id),
    -- The bot that moved it, as an identifier. The owner moves its own task back to the board; a
    -- coordinator moves it to another bot.
    moved_by   TEXT NOT NULL REFERENCES bots (id),
    -- Why. Never empty: the store refuses an empty one before it writes this row.
    reason     TEXT NOT NULL,
    moved_at   BIGINT NOT NULL
);

CREATE INDEX board_reassignments_task ON board_reassignments (task_id, moved_at);

CREATE TRIGGER board_reassignments_no_update
BEFORE UPDATE ON board_reassignments
FOR EACH ROW EXECUTE FUNCTION aerie_refuse_write('a reassignment is an event, and events are append-only');

CREATE TRIGGER board_reassignments_no_delete
BEFORE DELETE ON board_reassignments
FOR EACH ROW EXECUTE FUNCTION aerie_refuse_write('a reassignment is an event, and events are append-only');
