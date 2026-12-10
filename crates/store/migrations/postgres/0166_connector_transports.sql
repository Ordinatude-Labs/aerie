-- The non-HTTP connector transports: SQL, SMTP, IMAP, and syslog (ADR 0064).
--
-- `connectors.kind` was written as `rest` by every earlier slice. It now names one of `rest`,
-- `sql`, `smtp`, `imap`, or `syslog`. The new kinds keep the same scope, deny list, credential
-- reference, write queue, rate limit, and request log as `rest`; the SQL, mail, and SIEM transports
-- add no second execution path.
--
-- A SQL connector runs one parameterised read statement. The statement is data a person entered
-- once, and it is checked when the row is written and again before it runs. The connection string
-- is never this column: it comes from the credential reference, which the broker resolves at the
-- moment of the call.
ALTER TABLE connectors ADD COLUMN statement TEXT NOT NULL DEFAULT '';
--
-- An SMTP or IMAP connector authenticates with this login. The password is the credential
-- reference's value and is never stored in this table.
ALTER TABLE connectors ADD COLUMN login TEXT NOT NULL DEFAULT '';
