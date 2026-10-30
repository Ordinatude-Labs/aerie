-- Deterministic workflow state machines for the quality gate.
--
-- A workflow instance is one task or one ticket that a definition moves
-- through named states. The coordinator is ordinary code: it reads the
-- definition that the instance stores and applies one transition at a time.
-- No model decides a state, and no guard reads prose.
--
-- `workflow_event` is the journal. One row is one applied transition, and the
-- pair (`workflow_id`, `transition_number`) identifies it. A retry of the same
-- activity reads the recorded row and never applies the transition twice. The
-- table rejects UPDATE and DELETE, so a correction is a new transition and
-- never an edit of history.
--
-- `definition_json` holds the canonical definition that `definition_hash`
-- covers. The instance keeps its own copy, so a later edit of the source file
-- cannot change a running machine. The hash is checked on every advance, so a
-- hand edit of the stored copy stops the caller.

CREATE TABLE workflow_instance (
    id              TEXT PRIMARY KEY,
    project         TEXT NOT NULL,
    state           TEXT NOT NULL,
    definition_hash TEXT NOT NULL,
    definition_json TEXT NOT NULL,
    created_at      BIGINT NOT NULL,
    updated_at      BIGINT NOT NULL
);

CREATE INDEX workflow_instance_project ON workflow_instance (project);

CREATE TABLE workflow_event (
    workflow_id       TEXT NOT NULL REFERENCES workflow_instance (id),
    transition_number BIGINT NOT NULL,
    from_state        TEXT NOT NULL,
    to_state          TEXT NOT NULL,
    event             TEXT NOT NULL,
    actor             TEXT NOT NULL,
    reason            TEXT NOT NULL,
    created_at        BIGINT NOT NULL,
    PRIMARY KEY (workflow_id, transition_number)
);

CREATE TRIGGER workflow_event_no_update
BEFORE UPDATE ON workflow_event
FOR EACH ROW EXECUTE FUNCTION aerie_refuse_write('workflow events are append-only');

CREATE TRIGGER workflow_event_no_delete
BEFORE DELETE ON workflow_event
FOR EACH ROW EXECUTE FUNCTION aerie_refuse_write('workflow events are append-only');
