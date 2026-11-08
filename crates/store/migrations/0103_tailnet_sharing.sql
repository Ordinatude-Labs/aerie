-- Point to point: a person's tailnet, a team's tailnet, and a share between them.
--
-- ADR 0040 separated teams inside one organisation network by a tag. The owner rejected that: this is
-- a self-hosted product with no hosted architecture of ours, so there is no "organisation network" to
-- share. Instead:
--
--   * a **person** brings up their own tailnet and joins their own devices to it;
--   * a **team** has its own tailnet, created by whoever runs the team;
--   * a member reaches the team by **sharing one node** from the team's tailnet to that member's
--     Tailscale user. Tailscale shows a shared node to that user and to that user's machines, which is
--     exactly "every client connected to a user can access the team" (ADR 0041).
--
-- A device can be on only one tailnet at a time, so a laptop cannot be in the person's network and the
-- team's network at once. The share is what crosses, and it crosses per user, not per network.

CREATE TABLE tailnet_team_nodes (
    id         TEXT PRIMARY KEY,
    team_id    TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    -- The node that gets shared: Tailscale's device identifier, and the name it is reached by.
    node_id    TEXT NOT NULL,
    dns_name   TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (team_id)
);

CREATE TABLE tailnet_shares (
    id            TEXT PRIMARY KEY,
    team_id       TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    node_id       TEXT NOT NULL,
    -- The Tailscale user the node is shared with. Tailscale takes an email and shows the node to that
    -- user's machines; nothing else identifies the recipient.
    email         TEXT NOT NULL,
    -- Tailscale's invitation identifier. The invitation *link* is shown once and never stored: it is a
    -- bearer token for a node, and a row that could re-read it is a row worth stealing.
    invite_id     TEXT NOT NULL DEFAULT '',
    accepted_at   INTEGER,
    created_at    INTEGER NOT NULL,
    UNIQUE (team_id, email)
);
