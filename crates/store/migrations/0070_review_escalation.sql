-- Escalation: a review that sits past its due time has to go somewhere.
--
-- §7.45.6 says that if a review is idle past its due time the hub notifies the next
-- role up and then the `project_owner`. `review_assignments.due_at` has existed since
-- the first review slice and nothing read it, so a review could sit for a year with
-- the same effect as one that was one minute old.
--
-- Escalation is stored on the assignment rather than inferred, because the question
-- "has this already been escalated?" cannot be answered from a timestamp that is
-- rewritten by every sweep. `escalation_level` is the ceiling reached so far:
--
--   none    the assignment is inside its due time, or has no due time
--   role    the next required role of the process was told
--   owner   the project owner was told
--
-- A sweep moves an assignment at most one level per pass and never moves it back, so
-- a run of the sweep every minute cannot produce a notification storm, and a sweep
-- that starts after a long outage still tells somebody exactly once per level.

ALTER TABLE review_assignments ADD COLUMN escalation_level TEXT NOT NULL DEFAULT 'none'
    CHECK (escalation_level IN ('none', 'role', 'owner'));

ALTER TABLE review_assignments ADD COLUMN escalated_at INTEGER;

CREATE INDEX review_assignments_overdue
    ON review_assignments (due_at, state, escalation_level);
