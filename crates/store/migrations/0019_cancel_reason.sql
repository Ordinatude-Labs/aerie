-- The reason for a cancel.
--
-- The unknown-failure lane freezes a job before it kills it, and an owner
-- cancel or a fleet stop kills the job directly. The listener needs the reason
-- to choose the path, so the cancel row carries it.
--
-- `cancel_reason` is one value from a closed set. The CHECK lists the whole
-- set, so a code that the code does not know cannot be stored.
--
-- The column is null when no cancel is pending. An existing row keeps null,
-- because a job that was never cancelled has no reason, and a null passes the
-- CHECK. A pending flag without a reason reads as `owner`, which only kills.
ALTER TABLE jobs ADD COLUMN cancel_reason TEXT
    CHECK (cancel_reason IN ('owner', 'fleet', 'unclassified'));
