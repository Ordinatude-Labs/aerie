//! The squad supervisor: a deterministic dispatcher, and nothing more.
//!
//! §7.15 gives a squad exactly one supervisor and a board that can accumulate work nobody has
//! claimed. [ADR 0053](../../docs/decisions/0053-a-supervisor-assigns-it-never-approves.md) decides
//! what the loop does: once a minute, for each squad with a supervisor, an unowned `open` task whose
//! required role (or any role, when it names none) has an eligible member under its WIP limit is
//! assigned to the least-loaded such member, through [`aerie_store::board::assign`]. The reason on
//! the reassignment is `supervisor: least-loaded`, so a person reading the task's history sees both
//! who moved it and why.
//!
//! **What it never does.** It does not approve, change a role or a binding, grant a privilege,
//! change a budget, spawn or remove a bot, merge, or complete a task. There is no code path from
//! this module to any of those, which is the boundary the ADR draws.
//!
//! **Its bounds.** At most [`SQUAD_CAP`] assignments per squad per tick. A task no eligible member
//! can take stays `open` and is audited `supervisor.unfilled` once per task per hour, rather than on
//! every tick. A squad whose supervisor is empty runs nothing; that empty column is the squad's own
//! pause. The usage profile's `squads` toggle stops every squad, because a profile that hides squads
//! has no supervisor surface to act for.
//!
//! **A role still grants nothing.** The required role and a member's role are labels compared to
//! choose an assignee (ADR 0028, kept by ADR 0047). Nothing here reads a role when deciding what a
//! bot may do.

use std::time::Duration;

use aerie_core::{Result, now_unix};
use serde_json::json;
use sqlx::{AnyPool, Row as _};

/// How often the serving hub dispatches.
pub const PERIOD: Duration = Duration::from_secs(60);

/// The most assignments one squad gets in one tick.
pub const SQUAD_CAP: usize = 3;

/// How long a task may stay unfilled before it is reported again, in seconds.
pub const UNFILLED_WINDOW: i64 = 3_600;

/// The reason written on every reassignment the supervisor makes.
pub const REASON: &str = "supervisor: least-loaded";

/// What one pass did.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Summary {
    /// Tasks the supervisor assigned.
    pub assigned: usize,
    /// Tasks it reported as unfilled. A task reported within the last hour is not counted twice.
    pub unfilled: usize,
}

/// One member of the squad, with the work it holds now.
struct Candidate {
    id: String,
    name: String,
    active: i64,
    load: i64,
}

/// Assigns unowned work once and returns what it did.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the profile, a squad, a board, a task, a member, or an audit
/// row cannot be read or written. A single assignment that loses a race is skipped: the task stays
/// open and the next tick sees it.
pub async fn sweep(pool: &AnyPool, now: i64) -> Result<Summary> {
    if !aerie_store::profiles::current(pool).await?.squads {
        return Ok(Summary::default());
    }
    let mut summary = Summary::default();
    for squad in aerie_store::squads::every(pool).await? {
        let supervisor = aerie_store::membership::supervisor_of(pool, &squad.id).await?;
        if supervisor.is_empty() {
            continue;
        }
        let Some(board) = aerie_store::board::first_board(pool, &squad.id).await? else {
            continue;
        };
        assign_board(pool, &squad.id, &board.id, &supervisor, now, &mut summary).await?;
    }
    Ok(summary)
}

/// Assigns the open, unowned tasks of one board, up to the squad's cap.
async fn assign_board(
    pool: &AnyPool,
    squad: &str,
    board: &str,
    supervisor: &str,
    now: i64,
    summary: &mut Summary,
) -> Result<()> {
    let mut assigned_here = 0usize;
    let mut tasks = aerie_store::board::tasks(pool, board).await?;
    tasks.sort_by(priority_order);
    for task in tasks {
        if assigned_here >= SQUAD_CAP {
            break;
        }
        if task.owner.is_some() || task.state != aerie_store::board::OPEN {
            continue;
        }
        let Some(chosen) = choose(pool, squad, &task.required_role).await? else {
            if report_unfilled(pool, squad, &task, now).await? {
                summary.unfilled += 1;
            }
            continue;
        };
        if assign_one(pool, squad, supervisor, &task, &chosen).await? {
            assigned_here += 1;
            summary.assigned += 1;
        }
    }
    Ok(())
}

/// Deterministic priority: an urgent task is offered before a normal one, then the oldest.
///
/// The board's creation order returns after the same priority, and the id breaks a same-second
/// tie so two runs choose the same task.
fn priority_order(
    left: &aerie_store::board::Task,
    right: &aerie_store::board::Task,
) -> std::cmp::Ordering {
    priority_rank(&left.priority)
        .cmp(&priority_rank(&right.priority))
        .then(left.created_at.cmp(&right.created_at))
        .then(left.id.cmp(&right.id))
}

/// Audits a task nobody can take, at most once per task per hour.
///
/// Returns true when this pass wrote the row.
async fn report_unfilled(
    pool: &AnyPool,
    squad: &str,
    task: &aerie_store::board::Task,
    now: i64,
) -> Result<bool> {
    if unfilled_reported(pool, &task.id, now - UNFILLED_WINDOW).await? {
        return Ok(false);
    }
    aerie_store::append_audit(
        pool,
        None,
        None,
        "supervisor.unfilled",
        &json!({
            "squad": squad,
            "task": task.id,
            "title": task.title,
            "role": task.required_role,
        }),
    )
    .await?;
    Ok(true)
}

/// Assigns one task, returning false when another writer changed it first.
async fn assign_one(
    pool: &AnyPool,
    squad: &str,
    supervisor: &str,
    task: &aerie_store::board::Task,
    chosen: &Candidate,
) -> Result<bool> {
    // The store's `assign` is the rule: it refuses a non-member, a closed task, the current
    // owner, and an empty reason. This module only chooses the receiver.
    let Ok(assigned) =
        aerie_store::board::assign(pool, &task.id, &chosen.id, supervisor, REASON).await
    else {
        // Another writer changed the task between the read and the assignment. It is not an
        // unfilled task and not a failure of the pass: the next tick reads it again.
        return Ok(false);
    };
    aerie_store::append_audit(
        pool,
        None,
        None,
        "supervisor.assigned",
        &json!({
            "squad": squad,
            "task": assigned.id,
            "to": chosen.name,
            "role": assigned.required_role,
            "strategy": REASON,
        }),
    )
    .await?;
    Ok(true)
}

/// The order the supervisor offers unowned work: urgent first, then high, normal, low.
fn priority_rank(priority: &str) -> u8 {
    match priority {
        "urgent" => 0,
        "high" => 1,
        "normal" => 2,
        _ => 3,
    }
}

/// The least-loaded eligible member of a squad, or `None` when nobody can take the work.
///
/// "Eligible" is: enabled, in this squad, holding the task's required role when it names one, and
/// under its own role's WIP limit. "Least loaded" counts the tasks the bot holds in `assigned` or
/// `active`, so a bot already assigned work is passed over before one with none. Names break a tie,
/// which keeps the choice deterministic for a test and for a person reading two runs.
async fn choose(pool: &AnyPool, squad: &str, required_role: &str) -> Result<Option<Candidate>> {
    let rows = sqlx::query(
        "SELECT b.id, b.name, b.role, \
           (SELECT COUNT(*) FROM board_tasks t WHERE t.owner = b.id AND t.state = 'active') \
             AS active, \
           (SELECT COUNT(*) FROM board_tasks t WHERE t.owner = b.id \
             AND t.state IN ('assigned', 'active')) AS load \
         FROM bots b WHERE b.squad_id = $1 AND b.enabled = 1 ORDER BY b.name, b.id",
    )
    .bind(squad)
    .fetch_all(pool)
    .await?;
    let mut best: Option<Candidate> = None;
    for row in &rows {
        let role = row.get::<String, _>("role");
        if !required_role.is_empty() && role != required_role {
            continue;
        }
        let candidate = Candidate {
            id: row.get::<String, _>("id"),
            name: row.get::<String, _>("name"),
            active: row.get::<i64, _>("active"),
            load: row.get::<i64, _>("load"),
        };
        if candidate.active >= aerie_store::board::limit_for(pool, &role).await? {
            continue;
        }
        let better = best.as_ref().is_none_or(|best| {
            candidate.load < best.load
                || (candidate.load == best.load && candidate.name < best.name)
        });
        if better {
            best = Some(candidate);
        }
    }
    Ok(best)
}

/// Whether this task was already reported unfilled since `since`.
async fn unfilled_reported(pool: &AnyPool, task: &str, since: i64) -> Result<bool> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events \
         WHERE action = 'supervisor.unfilled' AND ts >= $1 AND detail_json LIKE $2",
    )
    .bind(since)
    .bind(format!("%\"task\":\"{task}\"%"))
    .fetch_one(pool)
    .await?;
    Ok(count > 0)
}

/// Runs [`sweep`] every `period` for as long as the process serves.
///
/// A failed pass is logged and the loop continues: the next tick sees the same work, and stopping
/// the loop would turn one database error into a board nobody dispatches again.
pub async fn run(pool: AnyPool, period: Duration) {
    let mut ticker = tokio::time::interval(period);
    loop {
        ticker.tick().await;
        match sweep(&pool, now_unix()).await {
            Ok(done) if done.assigned == 0 && done.unfilled == 0 => {}
            Ok(done) => tracing::info!(
                assigned = done.assigned,
                unfilled = done.unfilled,
                "the supervisor dispatched board work"
            ),
            Err(error) => {
                tracing::warn!(%error, "the supervisor sweep failed; the next pass retries")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    /// A store with squads and the board on, one squad with a supervisor, two workers, and a
    /// reviewer.
    async fn supervised() -> (Store, String, String) {
        let store = Store::open_memory().await.unwrap();
        let mut profile = aerie_store::profiles::current(store.pool()).await.unwrap();
        profile.squads = true;
        profile.board = true;
        aerie_store::profiles::set_toggles(store.pool(), &profile)
            .await
            .unwrap();
        let squad = aerie_store::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        let board = aerie_store::board::create_board(store.pool(), &squad, "board")
            .await
            .unwrap();
        for (name, role) in [
            ("Supervisor", "coordinator"),
            ("Worker A", "worker"),
            ("Worker B", "worker"),
            ("Verifier", "reviewer"),
        ] {
            aerie_store::bots::add(store.pool(), name, "", "")
                .await
                .unwrap();
            aerie_store::bots::set_role(store.pool(), name, role)
                .await
                .unwrap();
            aerie_store::membership::join(store.pool(), &squad, name)
                .await
                .unwrap();
        }
        aerie_store::membership::set_supervisor(store.pool(), &squad, "Supervisor")
            .await
            .unwrap();
        (store, squad, board)
    }

    async fn add(store: &Store, board: &str, title: &str, role: &str) -> String {
        aerie_store::board::add_task_with_role(store.pool(), board, title, "", "normal", "", role)
            .await
            .unwrap()
    }

    async fn audits(store: &Store, action: &str) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE action = $1")
            .bind(action)
            .fetch_one(store.pool())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn unowned_work_goes_to_the_least_loaded_member_of_its_role() {
        let (store, _squad, board) = supervised().await;
        let first = add(&store, &board, "work one", "worker").await;
        assert_eq!(sweep(store.pool(), 1_000).await.unwrap().assigned, 1);
        assert_eq!(
            aerie_store::board::get(store.pool(), &first)
                .await
                .unwrap()
                .owner_name,
            "Worker A",
            "the first worker task goes to the worker with no work"
        );
        // A second task of the same role goes to the other worker, because the first now holds one.
        let second = add(&store, &board, "work two", "worker").await;
        assert_eq!(sweep(store.pool(), 1_060).await.unwrap().assigned, 1);
        assert_eq!(
            aerie_store::board::get(store.pool(), &second)
                .await
                .unwrap()
                .owner_name,
            "Worker B"
        );
        // A role names who may take the work.
        let review = add(&store, &board, "review it", "reviewer").await;
        let done = sweep(store.pool(), 1_120).await.unwrap();
        assert_eq!(done.assigned, 1);
        assert_eq!(done.unfilled, 0);
        assert_eq!(
            aerie_store::board::get(store.pool(), &review)
                .await
                .unwrap()
                .owner_name,
            "Verifier"
        );
        // Every move carries the supervisor's reason and the supervisor as the mover.
        let history = aerie_store::board::history(store.pool(), &first)
            .await
            .unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].reason, REASON);
        assert_eq!(
            history[0].moved_by,
            aerie_store::bots::resolve(store.pool(), "Supervisor")
                .await
                .unwrap()
                .id
        );
        assert_eq!(audits(&store, "supervisor.assigned").await, 3);
    }

    #[tokio::test]
    async fn a_task_nobody_can_take_is_left_open_and_reported_once_an_hour() {
        let (store, _squad, board) = supervised().await;
        let task = add(&store, &board, "audit the release", "security").await;
        // The audit row is stamped with the wall clock by `append_audit`, so the pass times are too.
        let now = now_unix();
        let first = sweep(store.pool(), now).await.unwrap();
        assert_eq!(first.unfilled, 1);
        assert_eq!(first.assigned, 0);
        // Still open and unowned: a report is not a silent reassignment.
        let row = aerie_store::board::get(store.pool(), &task).await.unwrap();
        assert!(row.owner.is_none());
        assert_eq!(row.state, aerie_store::board::OPEN);
        // The same tick's next pass does not report it again.
        assert_eq!(sweep(store.pool(), now + 30).await.unwrap().unfilled, 0);
        assert_eq!(audits(&store, "supervisor.unfilled").await, 1);
        // Past the window it is reported again.
        assert_eq!(
            sweep(store.pool(), now + UNFILLED_WINDOW + 60)
                .await
                .unwrap()
                .unfilled,
            1
        );
        assert_eq!(audits(&store, "supervisor.unfilled").await, 2);
    }

    #[tokio::test]
    async fn one_tick_assigns_at_most_the_squad_cap() {
        let (store, _squad, board) = supervised().await;
        for index in 0..5 {
            add(&store, &board, &format!("task {index}"), "worker").await;
        }
        assert_eq!(
            sweep(store.pool(), 1_000).await.unwrap().assigned,
            SQUAD_CAP
        );
        let open = aerie_store::board::tasks(store.pool(), &board)
            .await
            .unwrap()
            .into_iter()
            .filter(|task| task.owner.is_none())
            .count();
        assert_eq!(open, 5 - SQUAD_CAP, "the rest wait for the next tick");
        assert_eq!(
            sweep(store.pool(), 1_060).await.unwrap().assigned,
            5 - SQUAD_CAP
        );
    }

    #[tokio::test]
    async fn an_urgent_task_is_offered_before_older_normal_work() {
        let (store, _squad, board) = supervised().await;
        for index in 0..3 {
            add(&store, &board, &format!("normal {index}"), "worker").await;
        }
        let urgent = aerie_store::board::add_task_with_role(
            store.pool(),
            &board,
            "the urgent one",
            "",
            "urgent",
            "",
            "worker",
        )
        .await
        .unwrap();
        // The cap is three, so one of four waits. Priority decides which three are offered, not
        // creation order.
        assert_eq!(
            sweep(store.pool(), 1_000).await.unwrap().assigned,
            SQUAD_CAP
        );
        assert!(
            aerie_store::board::get(store.pool(), &urgent)
                .await
                .unwrap()
                .owner
                .is_some(),
            "the urgent task is assigned first"
        );
        let open = aerie_store::board::tasks(store.pool(), &board)
            .await
            .unwrap()
            .into_iter()
            .filter(|task| task.owner.is_none())
            .count();
        assert_eq!(open, 1);
    }

    #[tokio::test]
    async fn a_squad_with_no_supervisor_and_a_profile_with_squads_off_run_nothing() {
        let (store, squad, board) = supervised().await;
        let task = add(&store, &board, "work one", "worker").await;
        // The profile's squads toggle is the outer bound.
        let mut profile = aerie_store::profiles::current(store.pool()).await.unwrap();
        profile.squads = false;
        aerie_store::profiles::set_toggles(store.pool(), &profile)
            .await
            .unwrap();
        assert_eq!(sweep(store.pool(), 1_000).await.unwrap().assigned, 0);
        // With the toggle on, an empty supervisor is the squad's own pause.
        let mut profile = aerie_store::profiles::current(store.pool()).await.unwrap();
        profile.squads = true;
        aerie_store::profiles::set_toggles(store.pool(), &profile)
            .await
            .unwrap();
        sqlx::query("UPDATE squads SET supervisor_bot_id = '' WHERE id = $1")
            .bind(&squad)
            .execute(store.pool())
            .await
            .unwrap();
        assert_eq!(sweep(store.pool(), 1_000).await.unwrap().assigned, 0);
        assert!(
            aerie_store::board::get(store.pool(), &task)
                .await
                .unwrap()
                .owner
                .is_none()
        );
    }
}
