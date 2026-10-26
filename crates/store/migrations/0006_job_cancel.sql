-- Job cancellation.
--
-- The command line and the listener are separate processes that share one
-- store, so a cancel is a row rather than a call. The listener sees the flag on
-- its next tick, sends `job.cancel`, and clears the flag, so a cancel is
-- delivered once.

ALTER TABLE jobs ADD COLUMN cancel_requested INTEGER NOT NULL DEFAULT 0;
