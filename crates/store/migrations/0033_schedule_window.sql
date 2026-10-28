-- When inside the day a schedule may fire, on which weekdays, and how much a
-- firing may be delayed.
--
-- The window is two minutes from midnight, read in the schedule's own zone, and
-- the days are 0 for Sunday to 6 for Saturday. A NULL window means every hour of
-- the day, and a NULL or empty day list means every day. A jitter is a ceiling in
-- seconds: the run happens somewhere inside it, so a fleet of schedules that all
-- fire on the hour does not arrive at once.
ALTER TABLE schedules ADD COLUMN window_start INTEGER;
ALTER TABLE schedules ADD COLUMN window_end INTEGER;
ALTER TABLE schedules ADD COLUMN days TEXT;
ALTER TABLE schedules ADD COLUMN jitter_secs INTEGER NOT NULL DEFAULT 0;
