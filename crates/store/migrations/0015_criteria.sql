-- Owner-signed acceptance criteria.
--
-- One row in `acceptance_criteria` is one testable statement for one project.
-- The identifier is stable and global, so a task and a report can name one
-- criterion. Every criterion states the positive case and the negative case,
-- so a check can show that it passes the one and fails the other.
--
-- `criteria_sets` holds one signed set per project. The signature covers
-- `criteria_hash`, and the hash covers the identifier, the text, and both
-- cases of every criterion in the project. A change to any of them makes the
-- signed hash stale.

CREATE TABLE acceptance_criteria (
    id            TEXT PRIMARY KEY,
    project       TEXT NOT NULL,
    text          TEXT NOT NULL,
    positive_case TEXT NOT NULL,
    negative_case TEXT NOT NULL,
    created_at    INTEGER NOT NULL
) STRICT;

CREATE INDEX acceptance_criteria_project ON acceptance_criteria (project);

CREATE TABLE criteria_sets (
    project       TEXT PRIMARY KEY,
    criteria_hash TEXT NOT NULL,
    signature     TEXT NOT NULL,
    signer        TEXT NOT NULL,
    signed_at     INTEGER NOT NULL
) STRICT;
