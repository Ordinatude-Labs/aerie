-- Enrolment reclaim.
--
-- The hub enrols a machine before the agent can read the receipt, because the
-- secret must be generated on the hub and the machine facts arrive in `hello`.
-- A client that fails after the hub commits leaves a machine row and a spent
-- token, and the operator had to revoke the row and issue a fresh token.
--
-- Two columns make the retry safe:
--
-- - `machines.enrolment_attempt` records a value that only the same agent on the
--   same host with the same token can reproduce. It is a derivation, not a
--   secret: SHA-256 of the token and the host name.
-- - `enrollment_tokens.machine_id` links the token to the row it created, so a
--   reclaim finds the row instead of guessing.
--
-- A reclaim is allowed only while the row is `pending` and has never been seen
-- alive, so a machine that has worked is never silently re-keyed. The window is
-- bounded, so the token stays one-time in practice.

ALTER TABLE machines ADD COLUMN enrolment_attempt TEXT;

ALTER TABLE enrollment_tokens ADD COLUMN machine_id TEXT REFERENCES machines (id);

CREATE INDEX enrollment_tokens_machine ON enrollment_tokens (machine_id);
