-- An explicit permission for a message to cross from one squad to another.
--
-- §7.26 keeps a squad's traffic inside the squad. A direct message to a bot in another squad is
-- allowed only when a person has granted that one pair of squads, and the grant is visible to both
-- squad owners: `mailbox_grants::list` returns a grant when either side names the squad.
--
-- The grant names a direction. `from_squad` may send to `to_squad`; the reverse needs its own row.
-- Revoking keeps the row with `state = 'revoked'`, so the history of who was allowed and when is not
-- deleted. A live grant is unique per ordered pair, and a revoked one can be replaced.
CREATE TABLE mailbox_squad_grants (
    id          TEXT PRIMARY KEY,
    from_squad  TEXT NOT NULL,
    to_squad    TEXT NOT NULL,
    created_by  TEXT NOT NULL,
    created_at  BIGINT NOT NULL,
    revoked_by  TEXT NOT NULL DEFAULT '',
    revoked_at  BIGINT,
    state       TEXT NOT NULL CHECK (state IN ('active', 'revoked')),
    CHECK (from_squad <> to_squad)
);

CREATE UNIQUE INDEX mailbox_squad_grants_live
    ON mailbox_squad_grants (from_squad, to_squad) WHERE state = 'active';
CREATE INDEX mailbox_squad_grants_from ON mailbox_squad_grants (from_squad, state);
CREATE INDEX mailbox_squad_grants_to ON mailbox_squad_grants (to_squad, state);

-- The grant a message was sent under. Empty for a message inside one squad, to the person, or from
-- a relay. The row keeps the grant after it is revoked: the message happened under it, and the
-- grant row still names the pair and the person who made it.
ALTER TABLE mailbox_messages ADD COLUMN grant_id TEXT NOT NULL DEFAULT '';
