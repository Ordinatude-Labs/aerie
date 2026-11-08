-- The tailnet configured from the window, and the name this machine gets on it.
--
-- ADR 0039 said one tailnet per team. That is not buildable: Tailscale creates human tailnets only
-- in its console (the alpha API makes API-only tailnets with no users, tagged devices only), and a
-- network with no users cannot hold the laptops and phones a team actually has. So the network is
-- the organisation's, and a team is separated inside it by a **tag** plus a fragment of the policy
-- file -- which is the isolation Tailscale offers for this shape, and is enforced by the network
-- rather than by us (ADR 0040).
--
--   * `tailnet_credentials` holds the OAuth client that may mint keys and write that fragment. The
--     secret is sealed with the installation master key and never returned by any surface, exactly
--     like a provider credential.
--   * `tailnet_devices` holds the label this machine was given. The label is what we choose; the
--     fully-qualified MagicDNS name is derived from it and the tailnet's suffix at display time,
--     because the suffix belongs to Tailscale and can change under us.
--   * A team's tag is stored on the team, so the policy fragment can be regenerated without asking
--     anybody to remember what it was.

CREATE TABLE tailnet_credentials (
    id            TEXT PRIMARY KEY,
    -- The OAuth client identifier, in clear, so a person can see which one is installed.
    client_id     TEXT NOT NULL DEFAULT '',
    -- The secret, sealed with the master key. Never selected into a struct that leaves the store.
    client_secret TEXT NOT NULL,
    -- The tailnet it is for, which is the DNS suffix unless Tailscale names it otherwise.
    tailnet       TEXT NOT NULL DEFAULT '',
    dns_name      TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
);

CREATE TABLE tailnet_devices (
    id         TEXT PRIMARY KEY,
    -- The label we chose, such as `aerie-ryan-3f9a`.
    label      TEXT NOT NULL UNIQUE,
    -- Tailscale's identifier once the device has joined, empty before.
    device_id  TEXT NOT NULL DEFAULT '',
    -- The account the label belongs to, or empty for the installation's own machine.
    user_id    TEXT REFERENCES users (id),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

-- The tag that separates one team inside the organisation's tailnet. The slug is what the policy
-- fragment names, so it is stored rather than derived at display time.
ALTER TABLE teams ADD COLUMN tailnet_tag TEXT NOT NULL DEFAULT '';
