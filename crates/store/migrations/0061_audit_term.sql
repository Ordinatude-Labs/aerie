-- The lease term that wrote a row, and the format of its hash.
--
-- A hub that serves holds a term: the lease row's holder and its epoch, which
-- counts takeovers (ADR 0014). A row that records an action names the term that
-- took it, so a job dispatched by a hub whose lease had already expired is
-- visible as such instead of looking like a scheduling bug.
--
-- `format` says which hash a row carries. A row written before this migration
-- was hashed without the two columns and keeps `format = 1`; a row that names a
-- term is hashed with it and carries `format = 2`. The two columns are therefore
-- inside the hash, so a term cannot be edited without breaking the chain — while
-- an existing chain still verifies, because its rows never claim a term.
ALTER TABLE audit_events ADD COLUMN hub_id TEXT;
ALTER TABLE audit_events ADD COLUMN epoch INTEGER;
ALTER TABLE audit_events ADD COLUMN format INTEGER NOT NULL DEFAULT 1;

-- A job records the term that queued it. NULL means the writer held no term:
-- the command line and the standalone API listener are the operator's own
-- processes, not a hub serving the queue.
ALTER TABLE jobs ADD COLUMN epoch INTEGER;
