-- The unknown-failure lane: cases, stages, and the failure catalog.
--
-- The set of process states is closed. The set of failure types is open, so a
-- new failure type is a row in `failure_catalog` and not a change to code.
--
-- A case moves forward only: `frozen`, `snapshotted`, `triaged`, `promoted`.
-- Only the owner's command path moves a case. No timer releases a case, so the
-- table holds no deadline. The table rejects DELETE, so the lane keeps its
-- history.
--
-- `reason` is one value from a closed set. The CHECK lists the whole set, so a
-- reason that the code does not know cannot be stored.
--
-- `detail` holds a short note of what stopped. It is never copied into an
-- audit row. The triage fields hold the cause, the remedy, and the model
-- family that proposed them.

CREATE TABLE unclassified_case (
    id            TEXT PRIMARY KEY,
    project       TEXT NOT NULL,
    subject       TEXT NOT NULL,
    reason        TEXT NOT NULL CHECK (reason IN (
                      'invariant_violation',
                      'unmodeled_event',
                      'schema_failure',
                      'claim_evidence_mismatch',
                      'anomaly_score',
                      'missing_event',
                      'hub_ui_divergence',
                      'bot_confusion'
                  )),
    detail        TEXT NOT NULL,
    stage         TEXT NOT NULL CHECK (stage IN (
                      'frozen', 'snapshotted', 'triaged', 'promoted'
                  )),
    bundle_hash   TEXT,
    triage_cause  TEXT,
    triage_remedy TEXT,
    triage_family TEXT,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
) STRICT;

CREATE INDEX unclassified_case_project ON unclassified_case (project);

CREATE TABLE failure_catalog (
    code        TEXT PRIMARY KEY,
    postmortem  TEXT NOT NULL,
    recovery    TEXT NOT NULL,
    detector    TEXT NOT NULL,
    promoted_at INTEGER NOT NULL,
    case_id     TEXT NOT NULL REFERENCES unclassified_case (id)
) STRICT;

CREATE TRIGGER unclassified_case_no_delete
BEFORE DELETE ON unclassified_case
BEGIN
    SELECT RAISE(ABORT, 'unclassified cases keep their history');
END;
