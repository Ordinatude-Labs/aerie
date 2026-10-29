-- Quiet hours hold a notification instead of dropping it, and the held ones
-- leave as one digest when the window closes. A rule without a window behaves
-- exactly as before: quiet_start and quiet_end are NULL.

ALTER TABLE notification_rules ADD COLUMN quiet_start INTEGER;
ALTER TABLE notification_rules ADD COLUMN quiet_end INTEGER;
ALTER TABLE notification_rules ADD COLUMN timezone TEXT;

CREATE TABLE notification_pending (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    rule_id    TEXT NOT NULL,
    event      TEXT NOT NULL,
    severity   TEXT NOT NULL,
    summary    TEXT NOT NULL,
    ts         INTEGER NOT NULL
);

CREATE INDEX notification_pending_rule ON notification_pending (rule_id, id);
