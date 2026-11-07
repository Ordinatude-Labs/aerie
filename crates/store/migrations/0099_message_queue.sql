-- What a person said while the assistant was working.
--
-- A turn can take a minute. Without a queue the second message either starts a second turn (which
-- answers a question the first is about to make irrelevant) or is refused, and both are wrong. The
-- row is the message: it waits, it can be steered into the running turn, or it can be taken back
-- before it is read.
--
-- `state` is the whole life of one message. `pending` waits for a turn. `steering` means the person
-- asked for it to be folded into the running turn at its next safe point, and `sent` means the turn
-- read it. `cancelled` means the person took it back, and a cancelled row is kept: "I changed my
-- mind" is a fact about the conversation and deleting it would make the transcript a guess.
--
-- The body is the message. There is no column for a secret and none for an attachment: a queued
-- message is text a person typed, and the routes that carry it are the ones that already carry a
-- prompt.
CREATE TABLE message_queue (
    id              TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL,
    user_id         TEXT NOT NULL,
    body            TEXT NOT NULL,
    state           TEXT NOT NULL CHECK (state IN ('pending', 'steering', 'sent', 'cancelled')),
    created_at      BIGINT NOT NULL,
    updated_at      BIGINT NOT NULL
);

CREATE INDEX message_queue_open ON message_queue (conversation_id, state, created_at);
