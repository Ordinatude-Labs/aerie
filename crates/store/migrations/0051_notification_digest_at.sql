-- A rule can send its held notifications at a chosen minute of the day instead
-- of when a quiet window closes. The last send is what stops it repeating.

ALTER TABLE notification_rules ADD COLUMN digest_at INTEGER;
