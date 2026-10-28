-- A trigger can fire on a machine event instead of on a request.
--
-- `on_event` is NULL for a trigger a caller drives, and `machine.online` or
-- `machine.offline` for one the hub drives. Such a trigger has no URL, so it is
-- never reached by a request and never has a secret.
ALTER TABLE triggers ADD COLUMN on_event TEXT
    CHECK (on_event IS NULL OR on_event IN ('machine.online', 'machine.offline'));
