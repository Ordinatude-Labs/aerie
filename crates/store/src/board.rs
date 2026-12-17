//! The squad's task board: a task one bot can claim, work, and leave a result for.
//!
//! §7.15's board is a different thing from the `tasks` table in [`crate::tasks`], which is a job
//! handed to a machine. This is a unit of work a squad talks about: one title, one owner, one state,
//! the evidence it produced, and a named blocker when it is stuck. The table is `board_tasks` for
//! that reason; migration `0118` says so in its own comment.
//!
//! The rules are code here, because they are the whole point of a board:
//!
//!   * **One owner per task.** [`claim`] takes a task that has none, and [`assign`] is the only way
//!     an owner changes. Both write one owner column; a change of owner is one history row in
//!     `board_reassignments`, carrying who moved it, to whom, when, and **why**. [`assign`] refuses
//!     an empty reason, and a trigger refuses an update or delete of a history row.
//!   * **A WIP limit per role.** [`limit_for`] reads `wip_limit.<role>` (falling back to `wip_limit`,
//!     then [`DEFAULT_WIP`]) so an administrator can change it; [`claim`] and [`start`] refuse past
//!     it in a sentence naming the limit and the bot.
//!   * **Assignment never starts work.** [`claim`] and [`assign`] leave the task `assigned`; only
//!     [`start`], called by the owner, makes it `active`.
//!   * **No `done` without evidence.** [`complete`] refuses a task whose evidence is empty.
//!   * **Only the owner completes.** [`complete`] compares the caller with the owner and refuses
//!     anyone else — a supervisor or coordinator included — in a sentence saying whose task it is.
//!     A task with `needs_verification` also needs [`verify`] by a reviewer who is not the owner.
//!   * **A blocked task names its blocker and its unblock owner.** [`block`] refuses a task that
//!     names neither, or names an owner for the unblock that is not a bot.
//!
//! # A role is never read to decide anything
//!
//! [`limit_for`] reads a bot's **role** to find which WIP limit applies, and that is the only read
//! of a role in this module. It does not grant a permission: it picks a number that the same
//! settings table would have given any bot. Nothing here reads a role to decide whether a caller
//! may claim, assign, start, or complete — that is decided by the owner column, which is the board's
//! own state (ADR 0047).

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row as _};

/// On the board, and nobody has it.
pub const OPEN: &str = "open";
/// One owner, and work has not started. Assignment alone never moves a task past this.
pub const ASSIGNED: &str = "assigned";
/// The owner reported work started. A task in this state counts against the WIP limit.
pub const ACTIVE: &str = "active";
/// Stuck, with a named blocker and a named owner for the unblock.
pub const BLOCKED: &str = "blocked";
/// Finished, with evidence.
pub const DONE: &str = "done";
/// Closed without a result.
pub const CANCELLED: &str = "cancelled";

/// Every state a board task can be in, in the order the window draws them.
pub const STATES: [&str; 6] = [OPEN, ASSIGNED, ACTIVE, BLOCKED, DONE, CANCELLED];

/// The priorities a task can carry, lowest first.
pub const PRIORITIES: [&str; 4] = ["low", "normal", "high", "urgent"];

/// The `settings` key holding the default WIP limit.
pub const WIP_KEY: &str = "wip_limit";

/// The active tasks one bot may hold when no administrator says otherwise.
pub const DEFAULT_WIP: i64 = 2;

/// The longest title a task may have, in characters.
pub const MAX_TITLE: usize = 200;

/// One board.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Board {
    /// The identifier.
    pub id: String,
    /// The squad that works from it.
    pub squad: String,
    /// Its name, unique inside the squad.
    pub name: String,
    /// When it was made, in Unix seconds.
    pub created_at: i64,
}

/// One task, with the names a person reads.
///
/// `owner` and the other bot columns are identifiers, because a rename must not orphan a task;
/// `owner_name` and its siblings are the join the window draws.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Task {
    /// The identifier.
    pub id: String,
    /// The board it belongs to.
    pub board: String,
    /// What the task is.
    pub title: String,
    /// What the owner is being asked for.
    pub description: String,
    /// The owner's bot identifier, or `None` while the task is [`OPEN`].
    pub owner: Option<String>,
    /// The owner's name, or empty.
    pub owner_name: String,
    /// One of [`STATES`].
    pub state: String,
    /// One of [`PRIORITIES`].
    pub priority: String,
    /// What the task produced. Empty until the owner leaves something.
    pub evidence: String,
    /// The named blocker, when [`BLOCKED`].
    pub blocker: String,
    /// The bot expected to clear it, as an identifier.
    pub unblock_owner: Option<String>,
    /// The unblock owner's name, or empty.
    pub unblock_owner_name: String,
    /// Whether a reviewer must confirm before the task can be [`DONE`].
    pub needs_verification: bool,
    /// The reviewer who confirmed it, as an identifier.
    pub verified_by: Option<String>,
    /// The reviewer's name, or empty.
    pub verified_by_name: String,
    /// When it was made, in Unix seconds.
    pub created_at: i64,
    /// When it last changed, in Unix seconds.
    pub updated_at: i64,
    /// The pack task type the task declares, or empty. The template is resolved when it is read, so
    /// this row holds the declaration and not a copy of the rule.
    pub task_type: String,
    /// The role the task needs, or empty when any squad member may take it (ADR 0053).
    ///
    /// The role is a label and never a grant. It is read only to decide who is eligible for the
    /// work, by a person assigning it or by the supervisor's loop.
    pub required_role: String,
}

/// One reassignment event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reassignment {
    /// The identifier.
    pub id: String,
    /// The task that moved.
    pub task: String,
    /// The bot it left, or empty when it was unowned.
    pub from: String,
    /// The bot it went to.
    pub to: String,
    /// The bot that moved it.
    pub moved_by: String,
    /// Why, in the mover's words. Never empty.
    pub reason: String,
    /// When, in Unix seconds.
    pub moved_at: i64,
}

/// The columns a [`Task`] is built from, with the names joined in.
const TASK_COLUMNS: &str = "t.id, t.board_id, t.title, t.description, t.owner, t.state, t.priority, \
     t.evidence, t.blocker, t.unblock_owner, t.needs_verification, t.verified_by, t.created_at, \
     t.updated_at, t.task_type, t.required_role, COALESCE(owner_bot.name, '') AS owner_name, \
     COALESCE(unblock_bot.name, '') AS unblock_owner_name, \
     COALESCE(verified_bot.name, '') AS verified_by_name";

/// The joins those columns need.
const TASK_JOINS: &str = "FROM board_tasks t \
     LEFT JOIN bots owner_bot ON owner_bot.id = t.owner \
     LEFT JOIN bots unblock_bot ON unblock_bot.id = t.unblock_owner \
     LEFT JOIN bots verified_bot ON verified_bot.id = t.verified_by";

/// Returns the canonical spelling of a state, or an error naming the ones that exist.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a name the board does not have.
pub fn parse_state(state: &str) -> Result<&'static str> {
    let normalised = state.trim().to_ascii_lowercase();
    STATES
        .iter()
        .find(|known| **known == normalised)
        .copied()
        .ok_or_else(|| {
            AerieError::Invalid(format!(
                "{:?} is not a board state; the states are {}",
                state.trim(),
                STATES.join(", ")
            ))
        })
}

/// Returns the canonical spelling of a priority, or an error naming the ones that exist.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a name the board does not have.
pub fn parse_priority(priority: &str) -> Result<&'static str> {
    let normalised = priority.trim().to_ascii_lowercase();
    PRIORITIES
        .iter()
        .find(|known| **known == normalised)
        .copied()
        .ok_or_else(|| {
            AerieError::Invalid(format!(
                "{:?} is not a board priority; the priorities are {}",
                priority.trim(),
                PRIORITIES.join(", ")
            ))
        })
}

/// The WIP limit that applies to one bot.
///
/// The limit is per role (§7.15): `wip_limit.<role>` when an administrator set one, else
/// `wip_limit`, else [`DEFAULT_WIP`]. A value that is not a positive number is the default, for the
/// same reason [`crate::squads::cap`] treats one that way: a limit nobody can parse must not become
/// "no limit".
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the settings cannot be read.
pub async fn limit_for(pool: &AnyPool, role: &str) -> Result<i64> {
    let role = role.trim();
    if !role.is_empty() {
        let key = format!("{WIP_KEY}.{role}");
        if let Some(limit) = parsed(pool, &key).await? {
            return Ok(limit);
        }
    }
    Ok(parsed(pool, WIP_KEY).await?.unwrap_or(DEFAULT_WIP))
}

async fn parsed(pool: &AnyPool, key: &str) -> Result<Option<i64>> {
    Ok(crate::settings::value(pool, key)
        .await?
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|limit| *limit > 0))
}

/// Sets the default WIP limit an administrator chose.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a limit below one — zero would be the board nobody can work
/// from — and [`AerieError::Storage`] when the write fails.
pub async fn set_limit(pool: &AnyPool, limit: i64) -> Result<()> {
    if limit < 1 {
        return Err(AerieError::Invalid(
            "the WIP limit is at least one; a board with no work in progress is not a limit"
                .to_owned(),
        ));
    }
    crate::settings::set_value(pool, WIP_KEY, &limit.to_string()).await
}

/// Creates a board for one squad.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty or repeated name, and [`AerieError::Storage`] when
/// the row cannot be written.
pub async fn create_board(pool: &AnyPool, squad: &str, name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AerieError::Invalid("a board needs a name".to_owned()));
    }
    let squad = squad.trim();
    let exists: Option<String> = sqlx::query_scalar("SELECT id FROM squads WHERE id = $1")
        .bind(squad)
        .fetch_optional(pool)
        .await?;
    if exists.is_none() {
        return Err(AerieError::Invalid(format!(
            "there is no squad with identifier {squad:?} to give a board"
        )));
    }
    let taken: Option<String> =
        sqlx::query_scalar("SELECT id FROM boards WHERE squad_id = $1 AND name = $2")
            .bind(squad)
            .bind(name)
            .fetch_optional(pool)
            .await?;
    if taken.is_some() {
        return Err(AerieError::Invalid(format!(
            "this squad already has a board called {name:?}"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO boards (id, squad_id, name, created_at) VALUES ($1, $2, $3, $4)")
        .bind(&id)
        .bind(squad)
        .bind(name)
        .bind(now_unix())
        .execute(pool)
        .await?;
    Ok(id)
}

/// Returns a squad's boards, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn boards(pool: &AnyPool, squad: &str) -> Result<Vec<Board>> {
    let rows = sqlx::query(
        "SELECT id, squad_id, name, created_at FROM boards WHERE squad_id = $1 \
         ORDER BY created_at, id",
    )
    .bind(squad.trim())
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| Board {
            id: row.get::<String, _>("id"),
            squad: row.get::<String, _>("squad_id"),
            name: row.get::<String, _>("name"),
            created_at: row.get::<i64, _>("created_at"),
        })
        .collect())
}

/// Returns one board by identifier.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no such board exists, and [`AerieError::Storage`] when the
/// row cannot be read.
pub async fn board(pool: &AnyPool, id: &str) -> Result<Board> {
    let row = sqlx::query("SELECT id, squad_id, name, created_at FROM boards WHERE id = $1")
        .bind(id.trim())
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("no board with identifier {id:?}")))?;
    Ok(Board {
        id: row.get::<String, _>("id"),
        squad: row.get::<String, _>("squad_id"),
        name: row.get::<String, _>("name"),
        created_at: row.get::<i64, _>("created_at"),
    })
}

/// Returns a squad's first board, or `None` when it has none.
///
/// "The board" a window draws is this one; a squad with several boards gets the oldest, and a
/// person who wants another names it.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn first_board(pool: &AnyPool, squad: &str) -> Result<Option<Board>> {
    Ok(boards(pool, squad).await?.into_iter().next())
}

/// Returns the installation's first squad, or `None` before a squad exists.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn first_squad(pool: &AnyPool) -> Result<Option<String>> {
    crate::squads::first(pool).await
}

/// Puts one task on a board.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty title, a title that is too long, or a priority the
/// board does not have; and [`AerieError::Storage`] when the row cannot be written.
pub async fn add_task(
    pool: &AnyPool,
    board: &str,
    title: &str,
    description: &str,
    priority: &str,
) -> Result<String> {
    add_task_typed(pool, board, title, description, priority, "").await
}

/// Puts one task on a board, declaring the pack task type it is.
///
/// An empty type is a task that declares nothing, which is valid. A non-empty one is only stored:
/// whether an enabled pack supplies it is the hub's check, because the store does not know which
/// packs are on and a row that could not be read because a pack was switched off would be worse than
/// a type that resolves to nothing.
///
/// # Errors
///
/// The same as [`add_task`], plus a type word that is not letters, digits, `-`, or `_`.
pub async fn add_task_typed(
    pool: &AnyPool,
    board: &str,
    title: &str,
    description: &str,
    priority: &str,
    task_type: &str,
) -> Result<String> {
    add_task_with_role(pool, board, title, description, priority, task_type, "").await
}

/// Puts one task on a board, declaring the task type and the role it needs.
///
/// The role is stored in its canonical spelling ([`crate::bots::resolve_role`]), built-in or custom,
/// and an empty role is a task any squad member may take. A role grants nothing: it is read only to
/// choose an assignee (ADR 0053).
///
/// # Errors
///
/// The same as [`add_task_typed`], plus a role that is neither a built-in role nor a defined custom
/// role.
pub async fn add_task_with_role(
    pool: &AnyPool,
    board: &str,
    title: &str,
    description: &str,
    priority: &str,
    task_type: &str,
    required_role: &str,
) -> Result<String> {
    let title = title.trim();
    if title.is_empty() {
        return Err(AerieError::Invalid("a task needs a title".to_owned()));
    }
    if title.chars().count() > MAX_TITLE {
        return Err(AerieError::Invalid(format!(
            "a task title is at most {MAX_TITLE} characters"
        )));
    }
    let task_type = task_type.trim().to_ascii_lowercase();
    if !task_type.is_empty()
        && !task_type
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(AerieError::Invalid(format!(
            "the task type {task_type:?} is not one; use letters, digits, - and _"
        )));
    }
    let required_role = if required_role.trim().is_empty() {
        String::new()
    } else {
        crate::bots::resolve_role(pool, required_role).await?
    };
    let priority = parse_priority(priority)?;
    let exists: Option<String> = sqlx::query_scalar("SELECT id FROM boards WHERE id = $1")
        .bind(board.trim())
        .fetch_optional(pool)
        .await?;
    if exists.is_none() {
        return Err(AerieError::Invalid(format!(
            "there is no board with identifier {:?}",
            board.trim()
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    sqlx::query(
        "INSERT INTO board_tasks (id, board_id, title, description, state, priority, task_type, \
         required_role, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9)",
    )
    .bind(&id)
    .bind(board.trim())
    .bind(title)
    .bind(description)
    .bind(OPEN)
    .bind(priority)
    .bind(task_type)
    .bind(required_role)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Returns one task by identifier.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no such task exists.
pub async fn get(pool: &AnyPool, id: &str) -> Result<Task> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} {TASK_JOINS} WHERE t.id = $1"
    )))
    .bind(id.trim())
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AerieError::NotFound(format!("no board task with identifier {id:?}")))?;
    Ok(row_to_task(&row))
}

/// Returns a board's tasks, oldest first. The window groups them by state.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn tasks(pool: &AnyPool, board: &str) -> Result<Vec<Task>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} {TASK_JOINS} WHERE t.board_id = $1 ORDER BY t.created_at, t.id"
    )))
    .bind(board.trim())
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(row_to_task).collect())
}

/// Returns a task's reassignment history, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn history(pool: &AnyPool, task: &str) -> Result<Vec<Reassignment>> {
    let rows = sqlx::query(
        "SELECT id, task_id, from_owner, to_owner, moved_by, reason, moved_at \
         FROM board_reassignments WHERE task_id = $1 ORDER BY moved_at, id",
    )
    .bind(task.trim())
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| Reassignment {
            id: row.get::<String, _>("id"),
            task: row.get::<String, _>("task_id"),
            from: row.get::<String, _>("from_owner"),
            to: row.get::<String, _>("to_owner"),
            moved_by: row.get::<String, _>("moved_by"),
            reason: row.get::<String, _>("reason"),
            moved_at: row.get::<i64, _>("moved_at"),
        })
        .collect())
}

/// Returns how many tasks one bot has [`ACTIVE`].
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the count cannot be read.
pub async fn active_count(pool: &AnyPool, owner: &str) -> Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT COUNT(*) FROM board_tasks WHERE owner = $1 AND state = $2")
            .bind(owner.trim())
            .bind(ACTIVE)
            .fetch_one(pool)
            .await?,
    )
}

/// Refuses when a bot is at its role's WIP limit, in a sentence naming the limit and the bot.
async fn check_wip(pool: &AnyPool, bot: &crate::bots::Bot) -> Result<()> {
    let limit = limit_for(pool, &bot.role).await?;
    let active = active_count(pool, &bot.id).await?;
    if active >= limit {
        return Err(AerieError::PolicyDenied(format!(
            "{} already has {active} active tasks, which is the WIP limit of {limit} for its role; \
             finish one or an administrator raises it in the {WIP_KEY} setting",
            bot.name
        )));
    }
    Ok(())
}

/// Refuses an owner that is not in the board's squad, naming the squad.
///
/// §7.15's squad is "a named set of bots that share a task board"; a board that gave its work to a
/// bot outside the squad would be a board any bot could take work from. The comparison is by
/// **membership**, not by role: no role is read here, and none grants anything.
///
/// A bot in no squad is not a member of this board's squad, so it is refused too. That is right:
/// the solo product has the board off, and a bot that a person wants on a squad's board is put on
/// the squad (`crates/store/src/membership.rs`).
async fn check_member(pool: &AnyPool, board: &str, bot: &crate::bots::Bot) -> Result<()> {
    let row = sqlx::query(
        "SELECT s.id, s.name FROM boards b JOIN squads s ON s.id = b.squad_id WHERE b.id = $1",
    )
    .bind(board)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AerieError::NotFound(format!("no board with identifier {board:?}")))?;
    let squad_id = row.get::<String, _>("id");
    if bot.squad != squad_id {
        let name = row.get::<String, _>("name");
        return Err(AerieError::PolicyDenied(format!(
            "{} is not in squad {name:?}, and a squad's board only gives its work to its own bots; \
             add {} to the squad first",
            bot.name, bot.name
        )));
    }
    Ok(())
}

/// Claims an unowned task for one bot.
///
/// The task becomes [`ASSIGNED`], never [`ACTIVE`]: §7.15 says a task moves to active only when
/// the owner reports work started, and this is the claim, not the report.
///
/// The claiming bot must be **in the board's squad**: the squad's bots are the only owners its
/// board accepts, and [`check_member`] refuses anyone else in a sentence naming the squad.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the bot is not in the board's squad, when the task
/// already has an owner, when it is not [`OPEN`], or when the bot is at its WIP limit;
/// [`AerieError::NotFound`] when the bot or the task does not exist.
pub async fn claim(pool: &AnyPool, task_id: &str, bot_name: &str) -> Result<Task> {
    let bot = crate::bots::resolve(pool, bot_name).await?;
    let task = get(pool, task_id).await?;
    check_member(pool, &task.board, &bot).await?;
    if let Some(owner) = task.owner.as_deref() {
        let name = if task.owner_name.is_empty() {
            owner.to_owned()
        } else {
            task.owner_name.clone()
        };
        return Err(AerieError::PolicyDenied(format!(
            "{} is already owned by {name}; a task has one owner, and a change of owner is a \
             reassignment with a reason",
            task.title
        )));
    }
    if task.state != OPEN {
        return Err(AerieError::PolicyDenied(format!(
            "{} is {} and cannot be claimed; only an open task can be",
            task.title, task.state
        )));
    }
    check_wip(pool, &bot).await?;
    let changed = sqlx::query(
        "UPDATE board_tasks SET owner = $2, state = $3, updated_at = $4 \
         WHERE id = $1 AND owner IS NULL AND state = $5",
    )
    .bind(&task.id)
    .bind(&bot.id)
    .bind(ASSIGNED)
    .bind(now_unix())
    .bind(OPEN)
    .execute(pool)
    .await?
    .rows_affected();
    if changed == 0 {
        // Another claim won the race between the read above and this write.
        return Err(AerieError::PolicyDenied(format!(
            "{} was claimed by someone else first; nothing was changed",
            task.title
        )));
    }
    get(pool, &task.id).await
}

/// Moves a task to another owner, with a reason, and records the event.
///
/// This is the only way an owner changes. The reason is required: a reassignment without one is a
/// silent handoff, and §7.15 asks for an explicit event.
///
/// The **new owner** must be in the board's squad, for the same reason a claim must be: a squad's
/// board only gives its work to its own bots. The bot that moves it is the caller and is not
/// required to be a member — a supervisor reassigning out of the squad is the sentence §7.15 asks
/// for, and it is the operator's problem to put the work somewhere it can be done.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the new owner is not in the board's squad or already
/// owns the task, [`AerieError::Invalid`] for an empty reason or a task that is already closed,
/// and [`AerieError::NotFound`] when a bot or the task does not exist.
pub async fn assign(
    pool: &AnyPool,
    task_id: &str,
    to_name: &str,
    moved_by: &str,
    reason: &str,
) -> Result<Task> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(AerieError::Invalid(
            "a reassignment needs a reason; a task does not change hands without one".to_owned(),
        ));
    }
    let to = crate::bots::resolve(pool, to_name).await?;
    let mover = crate::bots::resolve(pool, moved_by).await?;
    let task = get(pool, task_id).await?;
    check_member(pool, &task.board, &to).await?;
    if task.state == DONE || task.state == CANCELLED {
        return Err(AerieError::Invalid(format!(
            "{} is {} and is not reassigned; a closed task stays with what it did",
            task.title, task.state
        )));
    }
    if task.owner.as_deref() == Some(to.id.as_str()) {
        return Err(AerieError::PolicyDenied(format!(
            "{} already belongs to {}; a reassignment names a different owner",
            task.title, to.name
        )));
    }
    // The target is the new owner and the task goes back to `assigned`: a reassignment is not a
    // report that work started, and the receiving bot says that for itself.
    if task.state == ACTIVE {
        check_wip(pool, &to).await?;
    }
    let now = now_unix();
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE board_tasks SET owner = $2, state = $3, updated_at = $4 WHERE id = $1")
        .bind(&task.id)
        .bind(&to.id)
        .bind(ASSIGNED)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO board_reassignments (id, task_id, from_owner, to_owner, moved_by, reason, \
         moved_at) VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(&task.id)
    .bind(task.owner.clone().unwrap_or_default())
    .bind(&to.id)
    .bind(&mover.id)
    .bind(reason)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    get(pool, &task.id).await
}

/// Reports that the owner started work, which is the only thing that makes a task [`ACTIVE`].
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the caller is not the owner, when the task is not
/// [`ASSIGNED`], or when the owner is at its WIP limit.
pub async fn start(pool: &AnyPool, task_id: &str, actor: &str) -> Result<Task> {
    let bot = crate::bots::resolve(pool, actor).await?;
    let task = get(pool, task_id).await?;
    owner_is(&task, &bot, "report that work started")?;
    if task.state != ASSIGNED {
        return Err(AerieError::PolicyDenied(format!(
            "{} is {}; only an assigned task can be started",
            task.title, task.state
        )));
    }
    check_wip(pool, &bot).await?;
    let changed = sqlx::query(
        "UPDATE board_tasks SET state = $2, updated_at = $3 WHERE id = $1 AND owner = $4",
    )
    .bind(&task.id)
    .bind(ACTIVE)
    .bind(now_unix())
    .bind(&bot.id)
    .execute(pool)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(AerieError::PolicyDenied(format!(
            "{} is no longer owned by {}; nothing was changed",
            task.title, bot.name
        )));
    }
    get(pool, &task.id).await
}

/// Leaves the evidence a task produced.
///
/// The evidence is a reference, not a blob: a test result's path, a command log, a screenshot, or a
/// review record's identifier. It is required before the task can be [`DONE`].
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the caller is not the owner, and
/// [`AerieError::Invalid`] for empty evidence.
pub async fn record_evidence(
    pool: &AnyPool,
    task_id: &str,
    actor: &str,
    evidence: &str,
) -> Result<Task> {
    let bot = crate::bots::resolve(pool, actor).await?;
    let task = get(pool, task_id).await?;
    owner_is(&task, &bot, "leave evidence")?;
    let evidence = evidence.trim();
    if evidence.is_empty() {
        return Err(AerieError::Invalid(
            "evidence is a reference to what the task produced, and this one is empty".to_owned(),
        ));
    }
    sqlx::query("UPDATE board_tasks SET evidence = $2, updated_at = $3 WHERE id = $1")
        .bind(&task.id)
        .bind(evidence)
        .bind(now_unix())
        .execute(pool)
        .await?;
    get(pool, &task.id).await
}

/// Marks a task [`BLOCKED`], naming the blocker and the bot expected to clear it.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the caller is not the owner,
/// [`AerieError::Invalid`] when either the blocker or the unblock owner is missing or the unblock
/// owner is not a bot, and [`AerieError::NotFound`] when the task does not exist.
pub async fn block(
    pool: &AnyPool,
    task_id: &str,
    actor: &str,
    blocker: &str,
    unblock_owner: &str,
) -> Result<Task> {
    let bot = crate::bots::resolve(pool, actor).await?;
    let task = get(pool, task_id).await?;
    owner_is(&task, &bot, "mark it blocked")?;
    let blocker = blocker.trim();
    if blocker.is_empty() {
        return Err(AerieError::Invalid(
            "a blocked task names its blocker; an unnamed blocker is not a blocker".to_owned(),
        ));
    }
    let unblock = crate::bots::resolve(pool, unblock_owner.trim())
        .await
        .map_err(|_| {
            AerieError::Invalid(format!(
                "a blocked task names the bot that will unblock it; {:?} is not a bot on this hub",
                unblock_owner.trim()
            ))
        })?;
    if task.state == DONE || task.state == CANCELLED {
        return Err(AerieError::Invalid(format!(
            "{} is {} and cannot become blocked",
            task.title, task.state
        )));
    }
    sqlx::query(
        "UPDATE board_tasks SET state = $2, blocker = $3, unblock_owner = $4, updated_at = $5 \
         WHERE id = $1",
    )
    .bind(&task.id)
    .bind(BLOCKED)
    .bind(blocker)
    .bind(&unblock.id)
    .bind(now_unix())
    .execute(pool)
    .await?;
    get(pool, &task.id).await
}

/// Confirms a task a reviewer checked, which is what a task that needs verification also requires.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the reviewer is the owner, [`AerieError::Invalid`] when
/// the task does not need verification, and [`AerieError::NotFound`] when the bot does not exist.
pub async fn verify(pool: &AnyPool, task_id: &str, reviewer: &str) -> Result<Task> {
    let bot = crate::bots::resolve(pool, reviewer).await?;
    let task = get(pool, task_id).await?;
    if task.owner.as_deref() == Some(bot.id.as_str()) {
        return Err(AerieError::PolicyDenied(format!(
            "{} did the work on {}; a reviewer confirming a task cannot be its owner",
            bot.name, task.title
        )));
    }
    if !task.needs_verification {
        return Err(AerieError::Invalid(format!(
            "{} does not need verification; only a task that asks for a reviewer is confirmed",
            task.title
        )));
    }
    sqlx::query("UPDATE board_tasks SET verified_by = $2, updated_at = $3 WHERE id = $1")
        .bind(&task.id)
        .bind(&bot.id)
        .bind(now_unix())
        .execute(pool)
        .await?;
    get(pool, &task.id).await
}

/// Marks a task [`DONE`], if the caller is its owner and it has what §7.15 requires.
///
/// Three refusals, each a sentence:
///
///   * the caller is not the owner — a supervisor or coordinator included, because "the supervisor
///     cannot mark a task `Done`" is a rule about identity and not about a role;
///   * the task has no evidence;
///   * the task needs verification and no reviewer has confirmed it.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] for each of those, and [`AerieError::NotFound`] when the
/// task or the bot does not exist.
pub async fn complete(pool: &AnyPool, task_id: &str, actor: &str) -> Result<Task> {
    let bot = crate::bots::resolve(pool, actor).await?;
    let task = get(pool, task_id).await?;
    if task.owner.as_deref() != Some(bot.id.as_str()) {
        let owner = if task.owner_name.is_empty() {
            "nobody".to_owned()
        } else {
            task.owner_name.clone()
        };
        return Err(AerieError::PolicyDenied(format!(
            "{} cannot mark {} done: only its owner ({owner}) can, and a supervisor or coordinator \
             is not the owner",
            bot.name, task.title
        )));
    }
    if task.evidence.trim().is_empty() {
        return Err(AerieError::PolicyDenied(format!(
            "{} cannot be done without evidence; leave a test result, a command log, a screenshot, \
             or a review record first",
            task.title
        )));
    }
    if task.needs_verification && task.verified_by.is_none() {
        return Err(AerieError::PolicyDenied(format!(
            "{} needs a reviewer's confirmation before it can be done, and none has confirmed it",
            task.title
        )));
    }
    sqlx::query("UPDATE board_tasks SET state = $2, updated_at = $3 WHERE id = $1")
        .bind(&task.id)
        .bind(DONE)
        .bind(now_unix())
        .execute(pool)
        .await?;
    get(pool, &task.id).await
}

/// Records whether a task needs a reviewer's confirmation before it can be done.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the task does not exist; [`AerieError::Storage`] when the
/// row cannot be written.
pub async fn require_verification(pool: &AnyPool, task_id: &str, needed: bool) -> Result<Task> {
    let changed = sqlx::query(
        "UPDATE board_tasks SET needs_verification = $2, updated_at = $3 WHERE id = $1",
    )
    .bind(task_id.trim())
    .bind(i64::from(needed))
    .bind(now_unix())
    .execute(pool)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(format!(
            "no board task with identifier {task_id:?}"
        )));
    }
    get(pool, task_id).await
}

/// Returns a squad's open tasks that the named planner does not own.
///
/// "Open" is every state but [`DONE`] and [`CANCELLED`], and an unowned task counts as not the
/// planner's. This is the read [`crate::profiles::collapse`] makes before it lets a squad go back to
/// one bot (§7.15).
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn open_tasks_not_owned_by(
    pool: &AnyPool,
    squad: &str,
    planner: &str,
) -> Result<Vec<Task>> {
    // The planner is named the way a caller knows it — a bot's name or its identifier — and the
    // owner column holds the identifier, so the comparison has to be against the resolved one.
    let planner = crate::bots::resolve(pool, planner).await?;
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} {TASK_JOINS} \
         JOIN boards board ON board.id = t.board_id \
         WHERE board.squad_id = $1 AND t.state NOT IN ($3, $4) \
           AND (t.owner IS NULL OR t.owner <> $2) \
         ORDER BY t.created_at, t.id"
    )))
    .bind(squad.trim())
    .bind(&planner.id)
    .bind(DONE)
    .bind(CANCELLED)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(row_to_task).collect())
}

/// Refuses a write by anyone but the task's owner, in a sentence naming whose task it is.
fn owner_is(task: &Task, bot: &crate::bots::Bot, what: &str) -> Result<()> {
    if task.owner.as_deref() == Some(bot.id.as_str()) {
        return Ok(());
    }
    let owner = if task.owner_name.is_empty() {
        "nobody".to_owned()
    } else {
        task.owner_name.clone()
    };
    Err(AerieError::PolicyDenied(format!(
        "{} cannot {what} on {}: its owner is {owner}, and a task is worked by its owner",
        bot.name, task.title
    )))
}

fn row_to_task(row: &sqlx::any::AnyRow) -> Task {
    Task {
        id: row.get::<String, _>("id"),
        board: row.get::<String, _>("board_id"),
        title: row.get::<String, _>("title"),
        description: row.get::<String, _>("description"),
        owner: row.get::<Option<String>, _>("owner"),
        owner_name: row.get::<String, _>("owner_name"),
        state: row.get::<String, _>("state"),
        priority: row.get::<String, _>("priority"),
        evidence: row.get::<String, _>("evidence"),
        blocker: row.get::<String, _>("blocker"),
        unblock_owner: row.get::<Option<String>, _>("unblock_owner"),
        unblock_owner_name: row.get::<String, _>("unblock_owner_name"),
        needs_verification: row.get::<i64, _>("needs_verification") != 0,
        verified_by: row.get::<Option<String>, _>("verified_by"),
        verified_by_name: row.get::<String, _>("verified_by_name"),
        created_at: row.get::<i64, _>("created_at"),
        updated_at: row.get::<i64, _>("updated_at"),
        task_type: row.get::<String, _>("task_type"),
        required_role: row.get::<String, _>("required_role"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A store with a squad, two bots, a board, and one open task.
    async fn setup() -> (crate::Store, String, String) {
        let store = crate::Store::open_memory().await.unwrap();
        let squad = crate::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        let board = create_board(store.pool(), &squad, "board").await.unwrap();
        (store, squad, board)
    }

    async fn bot(store: &crate::Store, name: &str, role: &str) -> String {
        crate::bots::add(store.pool(), name, "", "").await.unwrap();
        if !role.is_empty() {
            crate::bots::set_role(store.pool(), name, role)
                .await
                .unwrap();
        }
        // A board only gives its work to the squad's bots (§7.15), so every bot these tests make
        // joins the one squad the fixture made.
        let squad = crate::squads::first(store.pool())
            .await
            .unwrap()
            .expect("the fixture makes a squad");
        crate::membership::join(store.pool(), &squad, name)
            .await
            .unwrap();
        crate::bots::resolve(store.pool(), name).await.unwrap().id
    }

    #[tokio::test]
    async fn a_task_carries_the_role_it_needs_or_none() {
        let (store, _squad, board) = setup().await;
        let typed = add_task_with_role(
            store.pool(),
            &board,
            "Verify the release",
            "",
            "normal",
            "",
            "verifier",
        )
        .await
        .unwrap();
        // The alias is stored as the canonical role, so a reader compares one spelling.
        assert_eq!(
            get(store.pool(), &typed).await.unwrap().required_role,
            "reviewer"
        );
        let open = add_task(store.pool(), &board, "Sort the logs", "", "normal")
            .await
            .unwrap();
        assert_eq!(get(store.pool(), &open).await.unwrap().required_role, "");
        let refused = add_task_with_role(
            store.pool(),
            &board,
            "Do the impossible",
            "",
            "normal",
            "",
            "wizard",
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("is not a bot role"),
            "{}",
            refused.message()
        );
    }

    #[tokio::test]
    async fn a_claim_assigns_and_never_starts_the_work() {
        let (store, _squad, board) = setup().await;
        bot(&store, "worker-a", "worker").await;
        let task = add_task(store.pool(), &board, "Sort the logs", "", "normal")
            .await
            .unwrap();
        let claimed = claim(store.pool(), &task, "worker-a").await.unwrap();
        assert_eq!(
            claimed.state, ASSIGNED,
            "a claim is not a report of work started"
        );
        assert_eq!(claimed.owner_name, "worker-a");
        // A second bot cannot take it: one owner.
        bot(&store, "worker-b", "worker").await;
        let refused = claim(store.pool(), &task, "worker-b").await.unwrap_err();
        assert!(refused.message().contains("already owned by worker-a"));
        // And the owner's report is what moves it.
        let started = start(store.pool(), &task, "worker-a").await.unwrap();
        assert_eq!(started.state, ACTIVE);
    }

    #[tokio::test]
    async fn a_reassignment_needs_a_reason_and_is_recorded_forever() {
        let (store, _squad, board) = setup().await;
        bot(&store, "worker-a", "worker").await;
        bot(&store, "worker-b", "worker").await;
        bot(&store, "coordinator", "coordinator").await;
        let task = add_task(store.pool(), &board, "Sort the logs", "", "normal")
            .await
            .unwrap();
        claim(store.pool(), &task, "worker-a").await.unwrap();
        let refused = assign(store.pool(), &task, "worker-b", "coordinator", "  ")
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("needs a reason"),
            "{}",
            refused.message()
        );
        assign(
            store.pool(),
            &task,
            "worker-b",
            "coordinator",
            "a is on leave",
        )
        .await
        .unwrap();
        let history = history(store.pool(), &task).await.unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].reason, "a is on leave");
        assert_eq!(
            history[0].from,
            crate::bots::resolve(store.pool(), "worker-a")
                .await
                .unwrap()
                .id
        );
        assert_eq!(
            history[0].to,
            crate::bots::resolve(store.pool(), "worker-b")
                .await
                .unwrap()
                .id
        );
        assert_eq!(
            history[0].moved_by,
            crate::bots::resolve(store.pool(), "coordinator")
                .await
                .unwrap()
                .id
        );
        // The table is append-only, and the database says so rather than the code.
        let rewritten = sqlx::query("UPDATE board_reassignments SET reason = 'changed my mind'")
            .execute(store.pool())
            .await;
        assert!(rewritten.is_err(), "a history row cannot be rewritten");
    }

    #[tokio::test]
    async fn a_claim_past_the_wip_limit_is_refused_naming_the_limit_and_the_bot() {
        let (store, _squad, board) = setup().await;
        bot(&store, "worker-a", "worker").await;
        for title in ["first", "second"] {
            let task = add_task(store.pool(), &board, title, "", "normal")
                .await
                .unwrap();
            claim(store.pool(), &task, "worker-a").await.unwrap();
            start(store.pool(), &task, "worker-a").await.unwrap();
        }
        let third = add_task(store.pool(), &board, "third", "", "normal")
            .await
            .unwrap();
        let refused = claim(store.pool(), &third, "worker-a").await.unwrap_err();
        let said = refused.message();
        assert!(
            said.contains("worker-a"),
            "the sentence names the bot: {said}"
        );
        assert!(
            said.contains("2 active tasks"),
            "the sentence names the limit: {said}"
        );
        assert_eq!(
            limit_for(store.pool(), "worker").await.unwrap(),
            DEFAULT_WIP
        );
        // The limit is per role, and a role can be given its own.
        bot(&store, "verifier", "reviewer").await;
        crate::settings::set_value(store.pool(), "wip_limit.reviewer", "5")
            .await
            .unwrap();
        assert_eq!(limit_for(store.pool(), "reviewer").await.unwrap(), 5);
        assert_eq!(
            limit_for(store.pool(), "worker").await.unwrap(),
            DEFAULT_WIP
        );
    }

    #[tokio::test]
    async fn a_task_cannot_be_done_without_evidence() {
        let (store, _squad, board) = setup().await;
        bot(&store, "worker-a", "worker").await;
        let task = add_task(store.pool(), &board, "Sort the logs", "", "normal")
            .await
            .unwrap();
        claim(store.pool(), &task, "worker-a").await.unwrap();
        start(store.pool(), &task, "worker-a").await.unwrap();
        let refused = complete(store.pool(), &task, "worker-a").await.unwrap_err();
        assert!(
            refused.message().contains("without evidence"),
            "{}",
            refused.message()
        );
        record_evidence(store.pool(), &task, "worker-a", "evidence/logs.txt")
            .await
            .unwrap();
        let done = complete(store.pool(), &task, "worker-a").await.unwrap();
        assert_eq!(done.state, DONE);
    }

    #[tokio::test]
    async fn a_coordinator_cannot_complete_someone_elses_task_and_a_reviewer_must_confirm() {
        let (store, _squad, board) = setup().await;
        bot(&store, "worker-a", "worker").await;
        bot(&store, "coordinator", "coordinator").await;
        bot(&store, "verifier", "reviewer").await;
        let task = add_task(store.pool(), &board, "Sort the logs", "", "normal")
            .await
            .unwrap();
        require_verification(store.pool(), &task, true)
            .await
            .unwrap();
        claim(store.pool(), &task, "worker-a").await.unwrap();
        start(store.pool(), &task, "worker-a").await.unwrap();
        record_evidence(store.pool(), &task, "worker-a", "evidence/logs.txt")
            .await
            .unwrap();
        let refused = complete(store.pool(), &task, "coordinator")
            .await
            .unwrap_err();
        let said = refused.message();
        assert!(said.contains("only its owner"), "{said}");
        assert!(said.contains("supervisor or coordinator"), "{said}");
        // The owner cannot finish it until the verifier confirms.
        let unconfirmed = complete(store.pool(), &task, "worker-a").await.unwrap_err();
        assert!(
            unconfirmed.message().contains("reviewer"),
            "{}",
            unconfirmed.message()
        );
        let own = verify(store.pool(), &task, "worker-a").await.unwrap_err();
        assert!(own.message().contains("cannot be its owner"));
        verify(store.pool(), &task, "verifier").await.unwrap();
        let done = complete(store.pool(), &task, "worker-a").await.unwrap();
        assert_eq!(done.verified_by_name, "verifier");
        assert_eq!(done.state, DONE);
    }

    #[tokio::test]
    async fn a_blocked_task_names_its_blocker_and_an_owner_for_the_unblock() {
        let (store, _squad, board) = setup().await;
        bot(&store, "worker-a", "worker").await;
        bot(&store, "planner", "planner").await;
        let task = add_task(store.pool(), &board, "Sort the logs", "", "normal")
            .await
            .unwrap();
        claim(store.pool(), &task, "worker-a").await.unwrap();
        let unnamed = block(store.pool(), &task, "worker-a", " ", "planner")
            .await
            .unwrap_err();
        assert!(unnamed.message().contains("names its blocker"));
        let no_owner = block(store.pool(), &task, "worker-a", "the log disk is full", "")
            .await
            .unwrap_err();
        assert!(no_owner.message().contains("names the bot"));
        let blocked = block(
            store.pool(),
            &task,
            "worker-a",
            "the log disk is full",
            "planner",
        )
        .await
        .unwrap();
        assert_eq!(blocked.state, BLOCKED);
        assert_eq!(blocked.blocker, "the log disk is full");
        assert_eq!(blocked.unblock_owner_name, "planner");
    }

    #[tokio::test]
    async fn the_collapse_read_names_the_tasks_the_planner_does_not_own() {
        let (store, squad, board) = setup().await;
        bot(&store, "planner", "planner").await;
        bot(&store, "worker-a", "worker").await;
        let mine = add_task(store.pool(), &board, "mine", "", "normal")
            .await
            .unwrap();
        claim(store.pool(), &mine, "planner").await.unwrap();
        let theirs = add_task(store.pool(), &board, "theirs", "", "normal")
            .await
            .unwrap();
        claim(store.pool(), &theirs, "worker-a").await.unwrap();
        let open = open_tasks_not_owned_by(store.pool(), &squad, "planner")
            .await
            .unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].title, "theirs");
        record_evidence(store.pool(), &theirs, "worker-a", "evidence/x")
            .await
            .unwrap();
        complete(store.pool(), &theirs, "worker-a").await.unwrap();
        assert!(
            open_tasks_not_owned_by(store.pool(), &squad, "planner")
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_bot_from_another_squad_cannot_claim_or_be_assigned_this_boards_work() {
        let (store, _squad, board) = setup().await;
        bot(&store, "coordinator", "coordinator").await;
        bot(&store, "worker-a", "worker").await;
        // A second squad, and a bot in it. Nothing about the bot is wrong; it is simply not in
        // this board's squad.
        let other = crate::squads::add(store.pool(), "owner", "beta")
            .await
            .unwrap();
        crate::bots::add(store.pool(), "outsider", "", "")
            .await
            .unwrap();
        crate::membership::join(store.pool(), &other, "outsider")
            .await
            .unwrap();
        let task = add_task(store.pool(), &board, "Sort the logs", "", "normal")
            .await
            .unwrap();
        let refused = claim(store.pool(), &task, "outsider").await.unwrap_err();
        let said = refused.message();
        assert!(said.contains("not in squad"), "{said}");
        assert!(
            said.contains("alpha"),
            "the sentence names the board's squad: {said}"
        );
        let moved = assign(
            store.pool(),
            &task,
            "outsider",
            "coordinator",
            "the other squad has capacity",
        )
        .await
        .unwrap_err();
        assert!(
            moved.message().contains("not in squad"),
            "{}",
            moved.message()
        );
        assert!(moved.message().contains("alpha"), "{}", moved.message());
        // The refusal changed nothing: the task is still open and unowned.
        assert_eq!(get(store.pool(), &task).await.unwrap().owner, None);
        // A bot that is in the squad is accepted, which is what makes the refusal about membership
        // and not about the bot.
        claim(store.pool(), &task, "worker-a").await.unwrap();
    }
}
