-- A delivery that fails is retried with a growing delay instead of on every
-- tick. The count is per rule, so a receiver that is down does not become a
-- hundred attempts a minute.

ALTER TABLE notification_rules ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0;
ALTER TABLE notification_rules ADD COLUMN retry_after INTEGER;
