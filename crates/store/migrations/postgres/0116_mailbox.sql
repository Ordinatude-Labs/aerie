-- A mailbox: one message another bot, or a person, will act on.
--
-- The envelope is §7.26's. `message_id` is the client's own identifier and the
-- idempotency key: a second send with the same identifier is the same message,
-- so a retry after a lost answer cannot turn one request into two. The table has
-- no surrogate key for exactly that reason — the sender's key *is* the identity.
--
-- `origin` says who wrote it, and it is the hub's to set. A tool that sends on a
-- bot's behalf writes `bot`, a relay composed in the window writes `human`, and
-- the sender has no column, argument, or route that lets it say otherwise. That
-- is the whole of the anti-masquerade rule in §7.26: authorship is recorded by
-- the party that witnessed it, not by the party that benefits from it.
--
-- `kind`, `priority`, and `visibility` are stored as text and checked in
-- `crates/store/src/mailbox.rs`, not here. SQLite cannot widen a CHECK constraint
-- without rebuilding the table (migration `0114` learned this about
-- `network_policy`), and a value this table refuses is refused in one place
-- anyway, where the sentence a caller reads is written.
--
-- `attachments` holds references and never content: one per line, each a path
-- inside the sender's workspace or an artefact identifier. There is no column
-- for a blob, so a message that carries a file's bytes cannot be stored.
--
-- `expires_at` is `created_at + ttl` when a ttl is given and null otherwise.
-- An expired message is not delivered and a read skips it; deleting it is a
-- prune by age, not something a read does.
CREATE TABLE mailbox_messages (
    message_id     TEXT PRIMARY KEY,
    thread_id      TEXT NOT NULL,
    sender         TEXT NOT NULL,
    recipient      TEXT NOT NULL,
    kind           TEXT NOT NULL,
    priority       TEXT NOT NULL,
    reply_to       TEXT,
    correlation_id TEXT,
    origin         TEXT NOT NULL,
    deadline       BIGINT,
    ttl            BIGINT,
    visibility     TEXT NOT NULL,
    body           TEXT NOT NULL,
    attachments    TEXT NOT NULL DEFAULT '',
    created_at     BIGINT NOT NULL,
    expires_at     BIGINT
);

CREATE INDEX mailbox_messages_recipient ON mailbox_messages (recipient, created_at);
CREATE INDEX mailbox_messages_thread ON mailbox_messages (thread_id, created_at);
CREATE INDEX mailbox_messages_expiry ON mailbox_messages (expires_at);
