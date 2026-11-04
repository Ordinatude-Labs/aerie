-- The secrets a job declared it needs, and nothing else.
--
-- Plan 7.21: a job asks for a secret, the owner answers, and the value reaches one child
-- process. The value is never in this column, never in a job row, and never in the audit
-- chain: what is stored here is the declaration, so the agent knows what to ask for and the
-- hub can show an operator which job wanted what.
--
-- `reference` is empty when the job names only a purpose; the owner then types the value and
-- the request has no provider in it.

ALTER TABLE jobs ADD COLUMN secrets_json TEXT NOT NULL DEFAULT '[]';
