-- A bot's network policy: what its container may reach.
--
-- ADR 0045 made the container the boundary, and a boundary with no network is a boundary with one
-- useful direction. A bot that cannot reach a package registry cannot install a dependency, and one
-- that can reach anything is not a sandbox. So the policy is per bot, named on the row, and applied to
-- every job the bot's tools dispatch.
--
-- `network` is one of:
--
--   * `off`       — no network at all. The default, and the reason a fresh bot cannot reach anything.
--   * `allowlist` — the hosts in `network_hosts`, comma separated, and nothing else.
--   * `on`        — the machine's own egress. The widest, and a person has to say so.
--
-- The names are validated in code because a CHECK constraint cannot be added to an existing SQLite
-- table. `network_hosts` is only read when the mode is `allowlist`; a value left behind by an earlier
-- mode is kept rather than cleared, because a person who switches away and back should not have to
-- type their hosts twice.
ALTER TABLE bots ADD COLUMN network TEXT NOT NULL DEFAULT 'off';
ALTER TABLE bots ADD COLUMN network_hosts TEXT NOT NULL DEFAULT '';
