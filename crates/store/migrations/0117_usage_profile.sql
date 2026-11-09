-- The installation's usage profile, and the surfaces its feature toggles govern.
--
-- §7.15 asks one question at the first run — "How do you work?" — and the answer sets the starting
-- configuration: solo, small team, release squad, or custom. The answer is a **template**, not a
-- lock. It is stored so the window knows which surfaces to draw, and the bots it names are ordinary
-- bot rows created through the same call a person's "new bot" uses.
--
-- # One row, columns for the toggles
--
-- There is exactly one installation and therefore exactly one profile, so this is one row and the
-- `CHECK` on the key is what says so. The toggles are columns rather than a key/value table because
-- six named booleans are typed, defaulted, and read in one statement; a key/value pair would be six
-- rows to parse and six rows to forget. A seventh surface is one more `ALTER TABLE … ADD COLUMN`,
-- which SQLite does support; a widened `CHECK` it does not, so `profile` is validated in
-- `crates/store/src/profiles.rs` (the same rule migrations `0114` and `0115` learned).
--
-- The toggles hide a surface and delete nothing. A toggle that is off says "do not draw this", not
-- "remove what it held".
CREATE TABLE usage_profile (
    -- The only row. The key is fixed so a second profile row cannot be written by mistake.
    singleton     INTEGER PRIMARY KEY CHECK (singleton = 1),
    -- `solo`, `small_team`, `release_squad`, or `custom`. Validated in code.
    profile       TEXT NOT NULL DEFAULT 'solo',
    -- Squads: the bot list and the squad surfaces. Off for a solo user, who has one planner.
    squads        INTEGER NOT NULL DEFAULT 0,
    -- The task board. Off until the board exists; the toggle is recorded now so the board slice
    -- reads the answer a person already gave.
    board         INTEGER NOT NULL DEFAULT 0,
    -- Routines: the schedules the window draws today.
    routines      INTEGER NOT NULL DEFAULT 0,
    -- The shared workspace. Off until the shared workspace exists.
    workspace     INTEGER NOT NULL DEFAULT 0,
    -- Lab topology and exclusive locks. Off until the lab surface exists.
    lab           INTEGER NOT NULL DEFAULT 0,
    -- Connectors and the integrator's outbound writes. Off until that surface exists.
    integrations  INTEGER NOT NULL DEFAULT 0,
    updated_at    BIGINT NOT NULL DEFAULT 0
);

-- A fresh installation is Solo: one planner, and every optional surface off (§7.15's default).
INSERT INTO usage_profile (singleton, profile) VALUES (1, 'solo');

-- A bot's role, as §7.15 names it: `coordinator`, `planner`, `worker`, `reviewer`, `support`,
-- `security`, `integrator`, or empty for a bot a person made without one.
--
-- It is a **label**, not a grant. Nothing about the gate, the risk classes, or the container reads
-- it; ADR 0028's sentence — a role never grants a capability — is what keeps it that way. The column
-- exists because a profile creates bots "with their roles", and a role that was only ever in the
-- instructions text could not be shown or counted.
--
-- Validated in code for the same reason `profile` is: SQLite cannot widen a `CHECK`.
ALTER TABLE bots ADD COLUMN role TEXT NOT NULL DEFAULT '';

-- A squad: a named set of bots one person owns.
--
-- §7.15 caps squads per user, three by default. The cap is enforced where a squad is created
-- (`crates/store/src/squads.rs`), against the `squad_cap` value in `settings`, so the refusal is one
-- sentence a person can read rather than a constraint with no words.
--
-- The bots a squad holds are the next slice; this row exists now because the cap must be enforced
-- where squads are created, and a cap with no rows to count is not enforced at all.
CREATE TABLE squads (
    id            TEXT PRIMARY KEY,
    -- The person who owns it. Squads are per user, and the cap is per user for that reason.
    owner_user_id TEXT NOT NULL,
    name          TEXT NOT NULL,
    created_at    BIGINT NOT NULL,
    UNIQUE (owner_user_id, name)
);

CREATE INDEX squads_owner ON squads (owner_user_id, created_at);
