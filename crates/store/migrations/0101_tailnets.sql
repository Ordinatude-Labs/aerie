-- A tailnet per team, and a tailnet per person.
--
-- Two scopes and one table, for the same reason the vault has one scope column: the question is
-- "which network is this thing on", and it is one lookup whichever thing is being asked about.
--
--   * `team` — the network a team's members and their installations reach each other on. One per
--     team, because a team is the unit of shared work and a network that mixes two teams is a
--     network that lets one team's machines talk to the other's.
--   * `user` — the network one person's own devices join, so a laptop and a workstation are
--     reachable to each other without being reachable to anybody else.
--
-- `dns_name` is the tailnet's MagicDNS suffix (`example.ts.net`), and it is what an endpoint is
-- checked against: a peer must be named by a name in this suffix, never by an address, because an
-- address on a tailnet changes and a name does not (ADR 0039).
--
-- A minted auth key is **not** stored. The row records that a key was made, for which invitation,
-- with which tag, and when it stops working; the key itself is handed to the invitation once, and
-- Tailscale holds the authority to revoke it.

CREATE TABLE tailnets (
    id         TEXT PRIMARY KEY,
    scope      TEXT NOT NULL CHECK (scope IN ('team', 'user')),
    -- The team or user identifier. Empty is refused by the store: a tailnet belongs to something.
    scope_id   TEXT NOT NULL,
    dns_name   TEXT NOT NULL,
    -- The identifier the Tailscale API names, when it differs from the DNS name.
    tailnet    TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (scope, scope_id)
);

CREATE TABLE tailnet_keys (
    id            TEXT PRIMARY KEY,
    tailnet_id    TEXT NOT NULL REFERENCES tailnets (id) ON DELETE CASCADE,
    -- The invitation the key was minted for, when it was minted for one.
    invitation_id TEXT NOT NULL DEFAULT '',
    -- Tailscale's identifier for the key. The key itself is never here.
    key_id        TEXT NOT NULL DEFAULT '',
    tag           TEXT NOT NULL DEFAULT '',
    expires_at    INTEGER NOT NULL,
    minted_at     INTEGER NOT NULL,
    revoked_at    INTEGER
);

CREATE INDEX tailnet_keys_tailnet ON tailnet_keys (tailnet_id, expires_at);
