-- A named set of bots inside one squad, so a message can be addressed to all of them.
--
-- §7.26's group is a squad-scoped label: a group belongs to exactly one squad, and its members are
-- bots in that squad. The name is unique inside the squad and not across the installation, because
-- "reviewers" is a useful name in every squad. `crates/store/src/mailbox_groups.rs` refuses a group
-- that belongs to another squad, and a bot that is not a member of the squad.
CREATE TABLE mailbox_groups (
    id         TEXT PRIMARY KEY,
    squad_id   TEXT NOT NULL,
    name       TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    UNIQUE (squad_id, name)
);

CREATE INDEX mailbox_groups_squad ON mailbox_groups (squad_id, created_at);

-- Which bots are in a group. The pair is the row: a bot is in a group once, and a group has no
-- second copy of the same member. Removing a bot from its squad leaves this row; a send resolves
-- members against the squad and skips a bot that is no longer in it.
CREATE TABLE mailbox_group_members (
    group_id TEXT NOT NULL,
    bot_id   TEXT NOT NULL,
    PRIMARY KEY (group_id, bot_id)
);
