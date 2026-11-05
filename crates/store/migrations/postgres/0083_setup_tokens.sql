-- One token shape for every "a person at the hub agreed to this" decision.
--
-- Two things now need a token that is issued where the operator already is: adding a secret
-- provider (0082), and the first-run wizard, which is the one page a hub serves before it has an
-- owner. They differ only in what the token names, so they share one table and one set of rules —
-- single use, five minutes, stored as a SHA-256 — rather than growing a second copy of the same
-- mechanism with the same defects to find twice.
--
-- `purpose` says what may be done: `provider` names the provider and the kind it may create, and
-- `first-run` names neither because the hub it belongs to has nothing yet. `subject` is the
-- provider name, or empty.
CREATE TABLE setup_tokens (
    id TEXT PRIMARY KEY,
    purpose TEXT NOT NULL CHECK (purpose IN ('provider', 'first-run')),
    subject TEXT NOT NULL,
    kind TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    issued_at BIGINT NOT NULL,
    issued_by TEXT,
    expires_at BIGINT NOT NULL,
    used_at BIGINT
);

CREATE INDEX setup_tokens_expiry ON setup_tokens (expires_at);

INSERT INTO setup_tokens
    (id, purpose, subject, kind, token_hash, issued_at, issued_by, expires_at, used_at)
SELECT id, 'provider', provider, kind, token_hash, issued_at, issued_by, expires_at, used_at
FROM secret_setup_tokens;

DROP TABLE secret_setup_tokens;
