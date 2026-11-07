-- A notification that a rule delivered to the window on this machine.
--
-- The notification transports are a rule's destination, and the `desktop` kind is
-- the window that the desktop application draws (ADR 0034). A hub has no channel to
-- a window: the window polls its hub over loopback, and the hub's answer is a row.
-- So the row is the delivery, and the command that sends it is a write that happens
-- to land in this table.
--
-- The columns are the fixed payload and nothing else: `event`, `severity`,
-- `summary`, `ts`, and `link`. The rule that produced it is recorded by name so an
-- operator can tell which rule fired. There is no column for an argv, an output, a
-- prompt, a reply, or a secret, so a payload that carries one cannot be stored.
--
-- `created_at` is the hub's clock and `ts` is the payload's own time. The window
-- dedupes by `id`, so a row is announced once and a row that is old is still a row:
-- forgetting it is a prune by age and not a read.
CREATE TABLE desktop_notifications (
    id         TEXT PRIMARY KEY,
    event      TEXT NOT NULL,
    severity   TEXT NOT NULL,
    summary    TEXT NOT NULL,
    ts         BIGINT NOT NULL,
    link       TEXT,
    rule       TEXT,
    created_at BIGINT NOT NULL
);

CREATE INDEX desktop_notifications_created ON desktop_notifications (created_at);
