-- Hash-verified evidence bundles for the quality gate.
--
-- CI produces one JSON bundle per commit. The hub parses the bundle, computes
-- the SHA-256 of its canonical JSON form, and compares that hash with the
-- manifest hash that CI posted as a commit status. The hub also compares the
-- `criteria_hash` of the bundle with the signed criteria hash in the store.
--
-- A bundle that fails either check is `quarantined` and keeps no metrics, so a
-- guard cannot read one number from it. Only a `verified` bundle has rows in
-- `evidence_metric`. A later bundle of the same commit is a new row with a
-- new identifier, so an earlier result stays readable.
--
-- `reason` names the failed check of a quarantined bundle. It is NULL for a
-- verified bundle. The values in `evidence_metric` are a number, a short
-- token, or a hash, and never a secret.

CREATE TABLE evidence_bundle (
    id            TEXT PRIMARY KEY,
    commit_sha    TEXT NOT NULL,
    criteria_hash TEXT NOT NULL,
    manifest_hash TEXT NOT NULL,
    bundle_hash   TEXT NOT NULL,
    status        TEXT NOT NULL CHECK (status IN ('verified', 'quarantined')),
    reason        TEXT,
    source        TEXT NOT NULL,
    received_at   INTEGER NOT NULL
) STRICT;

CREATE INDEX evidence_bundle_commit ON evidence_bundle (commit_sha);

CREATE TABLE evidence_metric (
    bundle_id TEXT NOT NULL REFERENCES evidence_bundle (id),
    name      TEXT NOT NULL,
    value     TEXT NOT NULL,
    PRIMARY KEY (bundle_id, name)
) STRICT;
