-- What to do with a window that passed while no tick was running.
--
-- `run_once` fires as soon as the hub is back, which is the behaviour every
-- schedule had before this column existed, and stays the default. `skip` drops the
-- missed window and waits for the next one, which is what a run that must happen at
-- a particular hour needs: a backup that starts six hours late is not a backup.
ALTER TABLE schedules ADD COLUMN missed_run TEXT NOT NULL DEFAULT 'run_once'
    CHECK (missed_run IN ('run_once', 'skip'));
