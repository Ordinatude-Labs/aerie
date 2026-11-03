-- Family separation for reviews, and the model a job ran under.
--
-- §7.45.6 asks that a reviewer on the same model family as the worker is flagged,
-- and that the gate blocks when the project requires family separation and no
-- separate-family reviewer is available. `crates/store/src/families.rs` already
-- answers the family question and fails closed on an unknown family; what was
-- missing was the two facts it needs and a place to say the rule applies.
--
-- `review_processes.require_family_separation` is the rule. It defaults to off, so
-- every process that exists when this runs keeps its behaviour.
--
-- `jobs.model` is one of the two facts. It is nullable because a job recorded before
-- this migration has no model and because a job that never reached a provider has
-- none either. Null means unknown, and the family check treats unknown as the same
-- family: a job whose model nobody recorded cannot be shown to have been reviewed
-- independently, so a process that requires separation refuses rather than assuming.
--
-- The other fact — which model the reviewer would use — is a parameter of the
-- assignment, because this installation does not yet bind a reviewer to a model. It
-- is recorded on the assignment so the decision can be audited afterwards and the
-- question is not asked twice with different answers.

ALTER TABLE jobs ADD COLUMN model TEXT;

ALTER TABLE review_processes
    ADD COLUMN require_family_separation INTEGER NOT NULL DEFAULT 0;

ALTER TABLE review_assignments ADD COLUMN reviewer_model TEXT NOT NULL DEFAULT '';
