-- The learning loop: retrospectives, findings, and guardrail candidates.
--
-- A retrospective is a structured record. Every field is a short value from a
-- closed set, an identifier, or a count. No field holds free-form model text.
--
-- `trigger` is one value from a closed set, so a trigger that the code does not
-- know cannot be stored. `case_id` names the unclassified case when the trigger
-- is `unclassified_resolved`, and it is null otherwise.
--
-- `budget_tokens` is fixed at open time and `spent_tokens` records the cost.
-- A spend that would pass the budget is refused by the store, so a runaway is
-- visible in the row and not only in a log.
--
-- A finding is one defect, classified by `mechanism`, meaning the cause and not
-- the file. `note` is a short note for the reviewer. It is never copied into an
-- audit row.
--
-- `guardrail_candidate` holds one row per mechanism. The count and the
-- threshold rise in place, so two findings with the same mechanism from two
-- projects share one candidate. A candidate is a proposal. Nothing here
-- installs a guardrail, and a guardrail never approves.

CREATE TABLE retrospective (
    id            TEXT PRIMARY KEY,
    project       TEXT NOT NULL,
    subject       TEXT NOT NULL,
    trigger       TEXT NOT NULL CHECK (trigger IN (
                      'unclassified_resolved',
                      'task_finished'
                  )),
    case_id       TEXT,
    budget_tokens INTEGER NOT NULL,
    spent_tokens  INTEGER NOT NULL,
    created_at    INTEGER NOT NULL
) STRICT;

CREATE TABLE finding (
    id               TEXT PRIMARY KEY,
    retrospective_id TEXT NOT NULL REFERENCES retrospective (id),
    mechanism        TEXT NOT NULL,
    class            TEXT NOT NULL CHECK (class IN (
                         'security',
                         'data_integrity',
                         'destructive_action',
                         'fabricated_evidence',
                         'high',
                         'other'
                     )),
    note             TEXT NOT NULL,
    created_at       INTEGER NOT NULL
) STRICT;

CREATE INDEX finding_mechanism ON finding (mechanism);

CREATE TABLE guardrail_candidate (
    mechanism        TEXT PRIMARY KEY,
    class            TEXT NOT NULL,
    occurrences      INTEGER NOT NULL,
    threshold        INTEGER NOT NULL,
    raised_at        INTEGER NOT NULL,
    retrospective_id TEXT NOT NULL
) STRICT;
