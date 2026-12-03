-- How many replies deep a message is in its thread.
--
-- `0` is a message that starts a thread, and a reply is its parent's hop count plus one. §7.26 caps
-- a thread at six hops, and `crates/store/src/mailbox.rs` refuses a seventh rather than routing a
-- conversation that is going round in circles. The column is stored rather than recomputed from the
-- parent chain on every read so a check is one row and a thread whose parent was pruned still knows
-- how deep it was.
ALTER TABLE mailbox_messages ADD COLUMN hops BIGINT NOT NULL DEFAULT 0;
