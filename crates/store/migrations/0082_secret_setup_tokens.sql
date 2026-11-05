-- Setup tokens: the one write the read-only admin surface accepts.
--
-- Adding a secret provider is a decision about where a value may come from, and the admin routes
-- are reads because a browser tab is the easiest thing in this system to leave open: a tab that
-- could add a provider could point every later request at somebody else's host and never be seen
-- doing it. The answer is not to make the tab trusted. It is a token that is issued where the
-- operator already is.
--
-- `aerie-hub secret setup-token <name> --kind <kind>` prints one value, once. The browser form
-- must present it in a header, it names the provider and the kind it may create, it is single
-- use, and it lives for five minutes. So a tab left open on its own can add nothing, and a token
-- copied out of a screenshot is worth one provider of one kind for five minutes.
--
-- The table does not hold the token. `token_hash` is its SHA-256, so a copy of this database is
-- not a set of working tokens, and a used or expired row is history rather than a credential.
CREATE TABLE IF NOT EXISTS secret_setup_tokens (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    kind TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    issued_at BIGINT NOT NULL,
    issued_by TEXT,
    expires_at BIGINT NOT NULL,
    used_at BIGINT
);

CREATE INDEX IF NOT EXISTS secret_setup_tokens_expiry ON secret_setup_tokens (expires_at);
