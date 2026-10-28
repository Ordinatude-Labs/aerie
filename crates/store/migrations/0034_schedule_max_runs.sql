-- How many times a schedule may fire before it stops.
--
-- A NULL means no limit. A schedule that reaches its limit pauses itself and
-- records why, because a one-off job written as "every minute, fifty times" is
-- easier to watch than a manual stop.
ALTER TABLE schedules ADD COLUMN max_runs INTEGER;
