-- How many runs in a row have failed, and which task was counted last.
--
-- A schedule that fails three times in a row pauses itself, so a broken rule does
-- not spend the night retrying into a log nobody reads. The task identifier is kept
-- because the outcome of a run is decided by the task, and the same task is visible
-- on more than one tick.
ALTER TABLE schedules ADD COLUMN failures INTEGER NOT NULL DEFAULT 0;
ALTER TABLE schedules ADD COLUMN last_counted_task TEXT;
