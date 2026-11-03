-- Peer hubs: the other installations one team talks to.
--
-- §7.45.9 and ADR 0005 describe federation as the last piece of Version 2: two
-- installations, each with its own store, whose teams can see each other's work. This
-- migration adds the two tables the trust rests on, and nothing else. A peer that is
-- not paired here cannot be reached, and a message that is not signed by the key
-- recorded here is not read.
--
-- `public_key` is the peer's Ed25519 verifying key as hex. `fingerprint` is the
-- SHA-256 of the key bytes, and it is unique across the installation: two peers with
-- one key would be one peer wearing two names, and a revocation that removed one row
-- would leave the other trusted.
--
-- The pairing key is public. A peer's *private* key never crosses the wire in either
-- direction, which is the whole reason the row is a verifying key and not a secret.
--
-- `peer_messages` exists to refuse a replay. A signed message carries a nonce, and the
-- nonce is written before the message is acted on: a second message with the same
-- nonce fails the unique constraint, so a replayed request is refused by the database
-- and not by a time window that a patient attacker can wait out.
--
-- Both tables keep rows rather than deleting them. A revoked peer is `revoked`, not
-- gone, because the audit chain points at it and the question "who was this" has an
-- answer only while the row exists.

CREATE TABLE peer_hubs (
    id           TEXT PRIMARY KEY,
    team_id      TEXT NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    endpoint     TEXT NOT NULL,
    public_key   TEXT NOT NULL,
    fingerprint  TEXT NOT NULL UNIQUE,
    paired_by    TEXT REFERENCES users (id),
    paired_at    INTEGER NOT NULL,
    state        TEXT NOT NULL CHECK (state IN ('active', 'revoked')),
    last_seen_at INTEGER
);

CREATE INDEX peer_hubs_team ON peer_hubs (team_id, state);

CREATE TABLE peer_messages (
    peer_hub_id TEXT NOT NULL REFERENCES peer_hubs (id) ON DELETE CASCADE,
    nonce       TEXT NOT NULL,
    received_at INTEGER NOT NULL,
    PRIMARY KEY (peer_hub_id, nonce)
);
