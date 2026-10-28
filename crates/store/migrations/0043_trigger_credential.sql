-- A credential a connector sends with every poll.
--
-- The value is sealed with the store's per-class data key, so it is readable only
-- by a process that holds the master key. It is never printed, never in the audit
-- chain, and never in a job's environment.
ALTER TABLE triggers ADD COLUMN poll_credential TEXT;
ALTER TABLE triggers ADD COLUMN poll_credential_header TEXT;
