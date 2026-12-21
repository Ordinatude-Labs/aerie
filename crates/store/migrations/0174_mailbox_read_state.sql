-- When a message was delivered to its recipient and when the recipient read it.
--
-- `delivered_at` is set when a bot's ordinary `read_messages` returns the row, or when the person
-- opens the thread that holds a message addressed to `human`. `read_at` is when the recipient saw
-- it. A null column means the state has not happened yet; zero is never a real timestamp.
ALTER TABLE mailbox_messages ADD COLUMN delivered_at INTEGER;
ALTER TABLE mailbox_messages ADD COLUMN read_at INTEGER;
