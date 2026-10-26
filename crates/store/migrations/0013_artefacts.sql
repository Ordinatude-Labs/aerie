-- Verified software artefacts.
--
-- One row is one file whose SHA-256 and Ed25519 signature were checked on this
-- hub. The queue gate for an installer job requires a row here whose hash still
-- matches the file. The path is the whole key, so a file that moves is a new
-- verification.

CREATE TABLE verified_artefacts (
    path           TEXT PRIMARY KEY,
    sha256         TEXT NOT NULL,
    signature_hex  TEXT NOT NULL,
    public_key_hex TEXT NOT NULL,
    verified_at    INTEGER NOT NULL
);
