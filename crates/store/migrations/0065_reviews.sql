-- Reviews: a shared project can say who must approve, and the hub counts it.
--
-- The plan (§7.45.6) asks for a review process as data: steps, a quorum, the
-- roles that must be represented, and whether a holdout check is required. This
-- migration adds the two tables that make that a fact rather than a paragraph.
--
-- A **process** belongs to one project and is one per project. It is data and not
-- code because the quorum of a shared project is a decision its owners make, and
-- a number in a `match` cannot be reviewed by the person accountable for it.
--
-- An **assignment** is one person asked to decide one job's evidence. It records
-- the role the assignment was made under, which is what the quorum counts: an
-- approval counts for the role it was given, so "two approvals, one from
-- `reviewer` and one from `stakeholder`" is a question about assignments and not
-- about a permission that happened to be held at the time.
--
-- `signed_evidence_hash` is the hash of the evidence that was approved. It is
-- empty until a decision is made, and a decision is refused without one: an
-- approval of nothing is not an approval.
--
-- Two refusals live in `crates/store/src/reviews.rs` rather than here, because
-- they are rules and not shapes: the author of a job cannot be its reviewer, and
-- an assignment cannot be made to a member who does not hold the role it names.

CREATE TABLE review_processes (
    id                  TEXT PRIMARY KEY,
    project_id          TEXT NOT NULL UNIQUE REFERENCES projects (id) ON DELETE CASCADE,
    steps_json          TEXT NOT NULL,
    quorum              INTEGER NOT NULL CHECK (quorum >= 1),
    required_roles_json TEXT NOT NULL DEFAULT '[]',
    holdout_required    INTEGER NOT NULL DEFAULT 0,
    updated_by          TEXT REFERENCES users (id),
    updated_at          INTEGER NOT NULL
);

CREATE TABLE review_assignments (
    id                    TEXT PRIMARY KEY,
    review_process_id     TEXT NOT NULL REFERENCES review_processes (id) ON DELETE CASCADE,
    job_id                TEXT NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
    assignee_member_id    TEXT NOT NULL REFERENCES team_members (id) ON DELETE CASCADE,
    required_role         TEXT NOT NULL,
    due_at                INTEGER,
    state                 TEXT NOT NULL CHECK (state IN ('assigned', 'approved', 'changes_requested')),
    signed_evidence_hash  TEXT NOT NULL DEFAULT '',
    decided_at            INTEGER,
    created_at            INTEGER NOT NULL
);

CREATE INDEX review_assignments_job ON review_assignments (job_id, state);
CREATE INDEX review_assignments_process ON review_assignments (review_process_id);
