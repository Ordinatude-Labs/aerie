-- Bot-reported gaps in the owner-signed acceptance criteria.
--
-- A bot can report that a criterion is missing. It can never add, edit, or
-- approve one. A row holds the proposed statement, both cases, and the reason
-- that the criterion is missing. Nothing here changes `acceptance_criteria`.
-- The owner accepts a proposal, and the acceptance copies the fields into
-- `acceptance_criteria`. That copy makes the signed criteria hash stale, and
-- the owner must sign the set again.
--
-- `state` is one value from a closed set. A proposal is decided once: `open`
-- moves to `accepted` or `rejected`, and no later move exists. The table
-- rejects DELETE, so a decision keeps its history.
--
-- `decided_by` and `decided_at` are null while the proposal is open. The
-- reason is never copied into an audit row.

CREATE TABLE ac_gap_proposal (
    id            TEXT PRIMARY KEY,
    project       TEXT NOT NULL,
    proposed_id   TEXT NOT NULL,
    text          TEXT NOT NULL,
    reason        TEXT NOT NULL,
    positive_case TEXT NOT NULL,
    negative_case TEXT NOT NULL,
    reporter      TEXT NOT NULL,
    state         TEXT NOT NULL CHECK (state IN (
                      'open', 'accepted', 'rejected'
                  )),
    decided_by    TEXT,
    decided_at    BIGINT,
    created_at    BIGINT NOT NULL
);

CREATE INDEX ac_gap_proposal_project_state ON ac_gap_proposal (project, state);

CREATE TRIGGER ac_gap_proposal_no_delete
BEFORE DELETE ON ac_gap_proposal
FOR EACH ROW EXECUTE FUNCTION aerie_refuse_write('criteria gap proposals keep their history');
