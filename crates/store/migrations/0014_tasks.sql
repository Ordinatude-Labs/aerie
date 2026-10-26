-- A task graph that can move between machines.
--
-- One row is one unit of work. A task starts `pending` and any active machine
-- may claim it. The claim names the machine, so a worker holds one task at a
-- time. A task can have a parent, so a requester can split work without giving
-- a worker more power than the requester.
--
-- `payload_json` holds the arguments that the requester gives to the worker.
-- `result_json` holds the answer of the worker, when the task ends.

CREATE TABLE tasks (
    id            TEXT PRIMARY KEY,
    parent_id     TEXT REFERENCES tasks (id),
    title         TEXT NOT NULL,
    state         TEXT NOT NULL CHECK (state IN ('pending', 'claimed', 'running', 'done', 'failed', 'cancelled')),
    machine_id    TEXT REFERENCES machines (id),
    requested_by  TEXT REFERENCES users (id),
    payload_json  TEXT NOT NULL DEFAULT '{}',
    result_json   TEXT,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
);

CREATE INDEX tasks_state_created ON tasks (state, created_at);
CREATE INDEX tasks_parent ON tasks (parent_id);
