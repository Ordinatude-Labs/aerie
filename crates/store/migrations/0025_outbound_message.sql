-- Outbound messages, their confirmations, and their receipts.
--
-- A message starts as a draft. The row holds the body hash and the body
-- character count, and never the body. A reviewer can compare the hash with
-- the body that the user selected, and the audit chain can prove which body
-- was confirmed without a copy of the text.
--
-- A confirmation covers one message and one body hash. The unique index allows
-- one confirmation per message, and `used_at` makes it single use. When the
-- draft body changes after the confirmation, the stored hash and the
-- confirmation hash differ, and a send is refused.
--
-- A receipt exists only for a message that was sent. `duplicate_override`
-- records that the sender chose to repeat a send inside the duplicate window.
--
-- `state` is one value from a closed set. The message and the receipt tables
-- reject DELETE, so a sent message keeps its history. `refusal` holds the
-- reason when a policy gate moves a message to `refused`; it is null
-- otherwise.

CREATE TABLE outbound_message (
    id               TEXT PRIMARY KEY,
    account          TEXT NOT NULL,
    recipients_json  TEXT NOT NULL,
    subject          TEXT NOT NULL,
    body_sha256      TEXT NOT NULL,
    body_chars       INTEGER NOT NULL,
    attachments_json TEXT NOT NULL,
    state            TEXT NOT NULL CHECK (state IN (
                         'draft', 'confirmed', 'sent', 'refused'
                     )),
    refusal          TEXT,
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL
) STRICT;

CREATE INDEX outbound_message_state ON outbound_message (state, created_at);

CREATE TABLE outbound_confirmation (
    id           TEXT PRIMARY KEY,
    message_id   TEXT NOT NULL REFERENCES outbound_message (id),
    body_sha256  TEXT NOT NULL,
    confirmed_by TEXT NOT NULL,
    confirmed_at INTEGER NOT NULL,
    used_at      INTEGER
) STRICT;

CREATE UNIQUE INDEX outbound_confirmation_one_per_message
    ON outbound_confirmation (message_id);

CREATE TABLE outbound_receipt (
    message_id         TEXT PRIMARY KEY REFERENCES outbound_message (id),
    message_id_remote  TEXT NOT NULL,
    sent_at            INTEGER NOT NULL,
    duplicate_override INTEGER NOT NULL
) STRICT;

CREATE TRIGGER outbound_message_no_delete
BEFORE DELETE ON outbound_message
BEGIN
    SELECT RAISE(ABORT, 'outbound messages keep their history');
END;

CREATE TRIGGER outbound_receipt_no_delete
BEFORE DELETE ON outbound_receipt
BEGIN
    SELECT RAISE(ABORT, 'outbound receipts keep their history');
END;
