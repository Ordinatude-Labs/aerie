-- Squad membership: which bots are in a squad, and which one supervises it.
--
-- §7.15: "A squad is a named set of bots that share a task board and a workspace." and "Each bot has
-- one role, its own conversation history, memory, capability grants, policy scopes, and budget."
--
-- # A column, not a membership table
--
-- A bot is in **one** squad and carries **one** role in it, so membership is `bots.squad_id` and the
-- role is `bots.role` (migration `0117`). A join table would let one bot sit in two squads with two
-- roles, which is a sentence §7.15 does not write, and it would put the role in a second place after
-- `bots.role` — two answers to "what is this bot's role" is how they drift apart. The empty string
-- is a real value: a bot in **no** squad is the solo planner, and that is the default product.
--
-- Membership decides **who may be assigned work**; it is never read to decide what a tool may do. A
-- role still grants nothing (ADR 0028, kept by ADR 0047), and the board's owner column remains the
-- only thing that decides an owner's rights.
--
-- # One supervisor per squad
--
-- §7.15: "A squad has exactly one supervisor bot." One column is the shape of that sentence: there
-- is nowhere for a second value to live. The empty string means the squad has none yet, and the
-- store refuses a second one in a sentence naming the bot already there
-- (`crates/store/src/membership.rs`).
--
-- # Existing bots are not left orphaned
--
-- An installation that has bots when this migration runs gets the default squad those bots belong
-- to, and every bot without a squad joins the installation's first squad. A fresh installation has
-- no bots, so it gets no squad: a squad row with nobody in it would be a row a person could not
-- explain, and the solo product never draws it. Later bots join a squad explicitly (the squad
-- panel), or through a profile that names a squad's bots, and a bot with no squad keeps working.
ALTER TABLE bots ADD COLUMN squad_id TEXT NOT NULL DEFAULT '';

CREATE INDEX bots_squad ON bots (squad_id, name);

ALTER TABLE squads ADD COLUMN supervisor_bot_id TEXT NOT NULL DEFAULT '';

-- The installation's default squad, only when there is a bot to belong to it and no squad yet. The
-- owner is the installation's owner when one exists; an installation with no owner yet (a store
-- opened before the first run) gets an empty owner, which is the same "nobody has claimed this yet"
-- the `squads` table already allows.
INSERT INTO squads (id, owner_user_id, name, created_at)
SELECT 'default',
       COALESCE(
           (SELECT id FROM users WHERE role = 'owner' AND disabled = 0 LIMIT 1),
           ''
       ),
       'Default',
       0
WHERE EXISTS (SELECT 1 FROM bots)
  AND NOT EXISTS (SELECT 1 FROM squads);

-- Every bot that has no squad joins the installation's first squad, which is the one the board route
-- already reads when no `?squad=` is given. A bot that already has one keeps it.
UPDATE bots
SET squad_id = (SELECT id FROM squads ORDER BY created_at, id LIMIT 1)
WHERE squad_id = ''
  AND EXISTS (SELECT 1 FROM squads);
