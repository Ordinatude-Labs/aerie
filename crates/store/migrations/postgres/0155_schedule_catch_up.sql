-- A missed window may be caught up by a routine.
--
-- `catch_up` is the third policy. PostgreSQL can replace the named CHECK in place.
-- The lookup is by definition rather than by an assumed generated name, so a
-- database whose constraint was named another way still upgrades.
DO $$
DECLARE
    constraint_name TEXT;
BEGIN
    SELECT conname INTO constraint_name
    FROM pg_constraint
    WHERE conrelid = 'schedules'::regclass
      AND contype = 'c'
      AND pg_get_constraintdef(oid) LIKE '%missed_run%';
    IF constraint_name IS NOT NULL THEN
        EXECUTE format('ALTER TABLE schedules DROP CONSTRAINT %I', constraint_name);
    END IF;
END $$;

ALTER TABLE schedules ADD CONSTRAINT schedules_missed_run_check
    CHECK (missed_run IN ('run_once', 'skip', 'catch_up'));
