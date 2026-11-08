-- A share may be a link, and a link has no address.
--
-- `0103` made `tailnet_shares` unique on `(team_id, email)`, because a share was an address and an
-- address identifies a person. A share made with **no** address is a real case: Tailscale returns an
-- invite URL and emails nobody, which is what a self-hosted install wants — the person sends the link
-- over whatever they already use, and no mail leaves Tailscale on their behalf. Those rows have no
-- address to be unique on, and one team may have several.
--
-- So the uniqueness becomes partial: one row per **address**, and any number of link rows, which the
-- invitation identifier distinguishes. SQLite cannot change an inline UNIQUE in place, so the table is
-- rebuilt; the copy is a no-op on a fresh database and preserves rows on any database that has them.
CREATE TABLE tailnet_shares_recipient (
    id          TEXT PRIMARY KEY,
    team_id     TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    node_id     TEXT NOT NULL,
    -- The Tailscale user the node is shared with, or empty when the share is a link with no address.
    email       TEXT NOT NULL,
    invite_id   TEXT NOT NULL DEFAULT '',
    accepted_at INTEGER,
    created_at  INTEGER NOT NULL
);

INSERT INTO tailnet_shares_recipient
    (id, team_id, node_id, email, invite_id, accepted_at, created_at)
SELECT id, team_id, node_id, email, invite_id, accepted_at, created_at
FROM tailnet_shares;

DROP TABLE tailnet_shares;

ALTER TABLE tailnet_shares_recipient RENAME TO tailnet_shares;

CREATE UNIQUE INDEX IF NOT EXISTS tailnet_shares_address
    ON tailnet_shares (team_id, email) WHERE email <> '';

CREATE INDEX IF NOT EXISTS tailnet_shares_team ON tailnet_shares (team_id);
