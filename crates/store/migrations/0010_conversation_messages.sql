-- Conversations and their messages.
--
-- A conversation belongs to one owner. A message is one turn: a question from
-- the user or a reply from the assistant. The token count is zero when the
-- provider does not report usage.
--
-- A history query reads the newest rows first and reverses them in the caller,
-- so the index is descending in effect but declared plain.

CREATE TABLE conversations (
    id            TEXT PRIMARY KEY,
    owner_user_id TEXT NOT NULL REFERENCES users (id),
    title         TEXT NOT NULL,
    created_at    INTEGER NOT NULL
);

CREATE INDEX conversations_owner ON conversations (owner_user_id, created_at);

CREATE TABLE messages (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id TEXT NOT NULL REFERENCES conversations (id) ON DELETE CASCADE,
    role            TEXT NOT NULL CHECK (role IN ('user', 'assistant')),
    content         TEXT NOT NULL,
    tokens          INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL
);

CREATE INDEX messages_conversation ON messages (conversation_id, created_at);
