-- The supervisor a message was routed through, when it was.
--
-- §7.26 makes supervisor-mediated routing the default across roles in a squad. The message keeps
-- its real sender in `sender`; this column names the supervisor the hub relayed it through, so the
-- recipient and the audit can tell a direct message from a relayed one. Empty is a direct message.
ALTER TABLE mailbox_messages ADD COLUMN via TEXT NOT NULL DEFAULT '';
