-- Notification channels: where a notification goes, as a row.
--
-- §7.49.149's successor row (plan §7.49.158) replaces "a URL on a rule" with "a channel
-- a rule names". The reason is the one the phase plan gives: a rule is a decision about
-- what to tell somebody, and a channel is a decision about how to reach them. Folding the
-- second into the first means changing every rule to change a URL, and a URL is also a
-- secret for Slack and Teams, which a rule had to seal per copy.
--
-- `kind` is a closed set of the channels this build can deliver to. Desktop and push are
-- deliberately absent: the desktop app is deferred, and a push needs a device, which is
-- Phase 11. A command that asks for one is refused by name rather than stored as a row
-- that nothing will ever read.
--
-- `target` is per kind. `local` has no target. `webhook`, `slack`, and `teams` take an
-- http(s) URL over TLS, or plaintext to loopback, which is the rule every other outbound
-- path in this workspace follows. `email` takes `smtp://host:port` or `smtps://host:port`.
--
-- `recipient` is where an email goes; the other kinds have their destination in `target`.
--
-- `secret_encrypted` is sealed with the master key and is never read back by a listing.
-- For Slack and Teams the URL is itself the secret, so a channel with one of those kinds
-- may hold no secret and still be a leak if the row is read: the target is masked in the
-- listing for exactly that reason.

CREATE TABLE notification_channels (
    id               TEXT PRIMARY KEY,
    name             TEXT NOT NULL UNIQUE,
    kind             TEXT NOT NULL CHECK (kind IN ('local', 'webhook', 'slack', 'teams', 'email')),
    target           TEXT NOT NULL,
    username         TEXT,
    recipient        TEXT,
    secret_encrypted TEXT,
    enabled          INTEGER NOT NULL DEFAULT 1,
    created_at       INTEGER NOT NULL
);

CREATE INDEX notification_channels_name ON notification_channels (name);

-- A rule may name one channel. A rule that names none keeps the behaviour it had: a
-- target of `local`, or a URL with its own sealed secret.
ALTER TABLE notification_rules ADD COLUMN channel_id TEXT
    REFERENCES notification_channels (id) ON DELETE SET NULL;
