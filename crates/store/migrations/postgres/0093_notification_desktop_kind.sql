-- The desktop kind, which the first version of the table did not allow.
--
-- The same change as the SQLite migration of this version, written the way PostgreSQL does it: the
-- constraint is dropped and added, and no table is rebuilt. `0077` constrained `kind` to the five
-- transports that existed, and `desktop` was refused on purpose because the desktop application was
-- out of scope (ADR 0024). It is in scope now (ADR 0030), so a rule can name the window (ADR 0034).
--
-- The table is not rebuilt here because `notification_rules.channel_id` references it, and dropping
-- a referenced table in PostgreSQL takes the reference with it. `0077` wrote the constraint inline,
-- which PostgreSQL named `notification_channels_kind_check`.
ALTER TABLE notification_channels DROP CONSTRAINT notification_channels_kind_check;
ALTER TABLE notification_channels ADD CONSTRAINT notification_channels_kind_check
    CHECK (kind IN ('local', 'desktop', 'webhook', 'slack', 'teams', 'email'));
