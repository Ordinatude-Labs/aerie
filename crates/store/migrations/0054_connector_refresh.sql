-- A connector credential can expire. An expiry with a refresh URL and a sealed refresh
-- token lets the hub renew it without a person, which is the difference between a
-- connector that works and one that stops overnight.
ALTER TABLE triggers ADD COLUMN poll_credential_expires_at INTEGER;
ALTER TABLE triggers ADD COLUMN poll_refresh_url TEXT;
ALTER TABLE triggers ADD COLUMN poll_refresh_token TEXT;
