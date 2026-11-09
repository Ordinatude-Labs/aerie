-- A routine: a prompt, a scope, a schedule, a time zone, and a budget cap.
--
-- §7.15's routine is **not** a bare schedule. A schedule fires a job — an argv on a machine. A
-- routine fires *the assistant*: the model is given instructions, a scope, and a read-only default,
-- and the turn it runs is the same tool loop a person's conversation runs (same `Gate`, same risk
-- classes, same container boundary). So the two rows are separate:
--
--   * `schedules` keeps the engine it already has — cron in an IANA zone, the window, jitter,
--     idempotent firing, pause/resume, run counting, missing-window policy. A routine owns one such
--     row, linked by `schedules.routine_id`, and the scheduler fires it through the routine runner
--     instead of creating a task. The engine is reused, not copied.
--   * `routines` keeps what makes it a routine rather than a command: the prompt, the scope, the
--     bot whose assistant it is, whether it may write, and the spend cap.
--
-- A routine's schedule row has no argv (it stores `[]`). The scheduler sees `routine_id` and calls
-- the runner before it ever looks at the command.
--
-- **The budget cap is a cap on spend.** It is stored in micro-units of the currency the price table
-- already uses (`cost_micros`), and it is compared with the provider's own reported usage, priced by
-- `prices::cost_micros`. There is no second meter and no estimate: a call whose price is unknown is
-- refused, because a cap that cannot see a number cannot cap anything.
CREATE TABLE routines (
    id            TEXT PRIMARY KEY,
    -- The handle a person types. Unique, like a schedule's, because two rows with one name cannot be
    -- told apart on a command line.
    name          TEXT NOT NULL UNIQUE,
    -- The person the routine belongs to. Its runs spend that person's tokens and its cards go to
    -- them, so the owner is stored rather than looked up from the installation.
    owner_user_id TEXT NOT NULL,
    -- The bot whose assistant runs. Its workspace holds the output and its tools face the gate.
    bot           TEXT NOT NULL,
    -- What the assistant is told to do, in the person's words.
    prompt        TEXT NOT NULL,
    -- The scope: what this routine is allowed to look at and talk about. Free text, quoted to the
    -- model as data, and never a permission — the container and the gate are the permissions.
    scope         TEXT NOT NULL DEFAULT '',
    -- The write a routine declares, if any. Empty means read-only: only read tools are offered and
    -- the executor refuses anything else. Non-empty names the write in the person's words and the
    -- routine runs with the full catalogue through the **same** gate a turn uses, so an action that
    -- needs a card raises one and an unanswered card is a refusal.
    write_scope   TEXT NOT NULL DEFAULT '',
    -- The most this routine may spend on one run, in micro-units. Required: a routine with no cap is
    -- a routine nobody can bound, and §7.15 makes the cap part of what a routine is.
    budget_micros BIGINT NOT NULL CHECK (budget_micros > 0),
    -- The schedule row that owns the timing. Its `routine_id` points back here.
    schedule_id   TEXT NOT NULL UNIQUE REFERENCES schedules (id) ON DELETE CASCADE,
    -- How many runs in a row have failed. Two pauses the routine and alerts the person (§7.15).
    -- A counter of outcomes is not a spend meter: the tokens and the cost live on the run records.
    failures      BIGINT NOT NULL DEFAULT 0,
    created_at    BIGINT NOT NULL,
    updated_at    BIGINT NOT NULL
);

CREATE INDEX routines_owner ON routines (owner_user_id, name);

-- One run of one routine, with the idempotency key the spec asks for.
--
-- The key is `<routine id>:<planned time>`, written by the runner before the model is called and
-- unique here. A second tick that sees the same planned window — a crash between the advance and the
-- run, or two hubs on one store — inserts nothing and runs nothing. The key is the identity, so the
-- table's own id is for display and joins.
--
-- `state` is `running`, `done`, `failed`, or `refused`. `skipped` is the row that says a window was
-- passed over (missed or overlap) and is written only when the scheduler had something to record.
-- `result` is the assistant's final words; `actions` is a JSON array of the calls the loop made, the
-- same three facts a transcript draws. Tokens and cost are what the provider reported, priced by the
-- price table, and are never an estimate.
CREATE TABLE routine_runs (
    id              TEXT PRIMARY KEY,
    routine_id      TEXT NOT NULL REFERENCES routines (id) ON DELETE CASCADE,
    idempotency_key TEXT NOT NULL UNIQUE,
    planned_at      BIGINT NOT NULL,
    started_at      BIGINT NOT NULL,
    ended_at        BIGINT,
    state           TEXT NOT NULL,
    tokens          BIGINT NOT NULL DEFAULT 0,
    cost_micros     BIGINT NOT NULL DEFAULT 0,
    actions         TEXT NOT NULL DEFAULT '[]',
    result          TEXT NOT NULL DEFAULT '',
    error           TEXT NOT NULL DEFAULT ''
);

CREATE INDEX routine_runs_routine ON routine_runs (routine_id, started_at);
CREATE INDEX routine_runs_state ON routine_runs (routine_id, state);

-- The link from the schedule engine to the routine it fires.
--
-- Null for every schedule a person made: those still create a task. A non-null value is a routine's
-- timing row, and the scheduler calls the routine runner instead of the task dispatcher. The column
-- is added here rather than a widening `CHECK`, which SQLite cannot do (migrations `0114` and `0115`
-- learned this).
ALTER TABLE schedules ADD COLUMN routine_id TEXT;
CREATE INDEX schedules_routine ON schedules (routine_id);
