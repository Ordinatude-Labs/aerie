//! The squad's task board, as the window reads and a person changes it.
//!
//! One loopback route, for the reason `/profile` is loopback (ADR 0037): the board belongs to the
//! installation, and the person at the machine the hub runs on is the one who owns it.
//!
//! - `GET /board` answers the selected squad's tasks, grouped by state, with the owner and the
//!   evidence each one carries. `?squad=<id>` names the squad; absent, the first squad is used.
//! - `POST /board` adds a task, or reports one of the board's transitions. Every write names the bot
//!   it acts for, because a route has no session and a board rule about owners needs one.
//!
//! **The profile's `board` toggle bounds the surface.** With it off a read answers no tasks and a
//! sentence saying the profile hides the board, and a write is refused in the same words. The toggle
//! hides and deletes nothing: the rows stay, and turning it back on brings them back.
//!
//! Nothing here reads a role to decide a thing. The rules — one owner, a reason for a reassignment,
//! a WIP limit, evidence before done, the owner alone completing — are in
//! [`aerie_store::board`], and they are the same for every caller.

use aerie_core::{AerieError, Result};
use sqlx::AnyPool;

use crate::admin_api::Answer;

/// The path that reads and changes a squad's board.
pub const PATH: &str = "/board";

/// The sentence a hidden board answers with, so a read and a write say the same thing.
pub const HIDDEN: &str = "The usage profile hides the board; Settings → How you work turns it back on. \
                          Nothing was deleted.";

/// Answers the board route: a read, or one write.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body is not an action the board has, when a write names
/// no bot, or when the profile hides the board; and [`AerieError::Storage`] when a row cannot be
/// read or written. A refusal from the board's own rules is returned in the same sentence the store
/// wrote.
pub async fn answer(pool: &AnyPool, target: &str, body: Option<&[u8]>) -> Result<Answer> {
    let on = aerie_store::profiles::current(pool).await?.board;
    let query = target.split_once('?').map_or("", |(_, query)| query);
    let squad = match squad_from(pool, query).await? {
        Some(squad) => squad,
        None => {
            return Ok(Answer {
                status: 200,
                body: serde_json::json!({
                    "on": on,
                    "hidden": !on,
                    "squad": serde_json::Value::Null,
                    "board": serde_json::Value::Null,
                    "tasks": Vec::<serde_json::Value>::new(),
                    "message": if on {
                        "There is no squad yet, so there is no board.".to_owned()
                    } else {
                        HIDDEN.to_owned()
                    },
                }),
            });
        }
    };
    let board = aerie_store::board::first_board(pool, &squad).await?;
    let Some(body) = body else {
        return read(pool, &squad, board.as_ref(), on).await;
    };
    if !on {
        return Err(AerieError::PolicyDenied(HIDDEN.to_owned()));
    }
    let Some(board) = board else {
        return Err(AerieError::Invalid(
            "this squad has no board yet; a board is made when the squad is".to_owned(),
        ));
    };
    let Ok(request) = serde_json::from_slice::<Request>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a board action: it needs an `action`".to_owned(),
        ));
    };
    write(pool, &board.id, &request).await?;
    // The answer is the board after the write, so the window redraws from one shape.
    read(pool, &squad, Some(&board), true).await
}

/// Answers the read: the tasks, their owners, and their evidence.
async fn read(
    pool: &AnyPool,
    squad: &str,
    board: Option<&aerie_store::board::Board>,
    on: bool,
) -> Result<Answer> {
    if !on {
        return Ok(Answer {
            status: 200,
            body: serde_json::json!({
                "on": false,
                "hidden": true,
                "squad": squad,
                "board": board.map(|board| board.id.clone()),
                "tasks": Vec::<serde_json::Value>::new(),
                "message": HIDDEN,
            }),
        });
    }
    let tasks = match board {
        Some(board) => aerie_store::board::tasks(pool, &board.id).await?,
        None => Vec::new(),
    };
    // A task's type resolves to a pack template when it is read, so switching a pack changes what a
    // task of that type is told to show without rewriting the row.
    let mut rows = Vec::with_capacity(tasks.len());
    for task in &tasks {
        let template = if task.task_type.is_empty() {
            None
        } else {
            aerie_store::packs::task_template(pool, &task.task_type).await?
        };
        rows.push(view(task, template.as_ref()));
    }
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "on": true,
            "hidden": false,
            "squad": squad,
            "board": board.map(|board| board.name.clone()),
            "states": aerie_store::board::STATES,
            "tasks": rows,
            "message": if tasks.is_empty() {
                "The board is empty.".to_owned()
            } else {
                String::new()
            },
        }),
    })
}

/// One task as the window reads it, with the template its declared type resolves to.
fn view(
    task: &aerie_store::board::Task,
    template: Option<&aerie_store::packs::TaskType>,
) -> serde_json::Value {
    serde_json::json!({
        "id": task.id,
        "title": task.title,
        "description": task.description,
        "state": task.state,
        "priority": task.priority,
        "owner": task.owner_name,
        "evidence": task.evidence,
        "blocker": task.blocker,
        "unblock_owner": task.unblock_owner_name,
        "needs_verification": task.needs_verification,
        "verified_by": task.verified_by_name,
        "task_type": task.task_type,
        "required_role": task.required_role,
        "type_title": template.map_or("", |template| template.title.as_str()),
        "required_evidence": template.map_or_else(Vec::new, |template| template.evidence.clone()),
    })
}

/// Runs one write. Every one names the bot it acts for, and the store's rule decides.
async fn write(pool: &AnyPool, board: &str, request: &Request) -> Result<()> {
    match request.action.trim() {
        "add" => {
            let task_type = request.task_type.as_deref().unwrap_or_default().trim();
            // A type that no enabled pack supplies is refused with a sentence instead of stored as a
            // word that resolves to nothing. An empty type is a task that declares nothing.
            if !task_type.is_empty()
                && aerie_store::packs::task_template(pool, task_type)
                    .await?
                    .is_none()
            {
                return Err(AerieError::Invalid(format!(
                    "no enabled pack supplies the task type {task_type:?}; enable one or declare no type"
                )));
            }
            aerie_store::board::add_task_with_role(
                pool,
                board,
                request.title.as_deref().unwrap_or_default(),
                request.description.as_deref().unwrap_or_default(),
                request.priority.as_deref().unwrap_or("normal"),
                task_type,
                request.required_role.as_deref().unwrap_or_default(),
            )
            .await?;
        }
        "claim" => {
            let task = required(&request.task, "claim", "task")?;
            let bot = required(&request.bot, "claim", "bot")?;
            aerie_store::board::claim(pool, task, bot).await?;
        }
        "assign" => {
            let task = required(&request.task, "assign", "task")?;
            let to = required(&request.to, "assign", "to")?;
            let by = required(&request.by, "assign", "by")?;
            let reason = request.reason.as_deref().unwrap_or_default();
            aerie_store::board::assign(pool, task, to, by, reason).await?;
        }
        "start" => {
            let task = required(&request.task, "start", "task")?;
            let bot = required(&request.bot, "start", "bot")?;
            aerie_store::board::start(pool, task, bot).await?;
        }
        "evidence" => {
            let task = required(&request.task, "evidence", "task")?;
            let bot = required(&request.bot, "evidence", "bot")?;
            let evidence = request.evidence.as_deref().unwrap_or_default();
            aerie_store::board::record_evidence(pool, task, bot, evidence).await?;
        }
        "block" => {
            let task = required(&request.task, "block", "task")?;
            let bot = required(&request.bot, "block", "bot")?;
            let blocker = request.blocker.as_deref().unwrap_or_default();
            let unblock = request.unblock_owner.as_deref().unwrap_or_default();
            aerie_store::board::block(pool, task, bot, blocker, unblock).await?;
        }
        "verify" => {
            let task = required(&request.task, "verify", "task")?;
            let bot = required(&request.bot, "verify", "bot")?;
            aerie_store::board::verify(pool, task, bot).await?;
        }
        "complete" => {
            let task = required(&request.task, "complete", "task")?;
            let bot = required(&request.bot, "complete", "bot")?;
            aerie_store::board::complete(pool, task, bot).await?;
        }
        other => {
            return Err(AerieError::Invalid(format!(
                "{other:?} is not a board action; the actions are add, claim, assign, start, \
                 evidence, block, verify, and complete"
            )));
        }
    }
    Ok(())
}

/// One named field, or the sentence saying the action needs it.
fn required<'a>(field: &'a Option<String>, action: &str, name: &str) -> Result<&'a str> {
    field
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| AerieError::Invalid(format!("{action} needs `{name}`")))
}

/// The squad a read names, or the installation's first squad.
async fn squad_from(pool: &AnyPool, query: &str) -> Result<Option<String>> {
    let named = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == "squad")
        .map(|(_, value)| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    if let Some(named) = named {
        let exists: Option<String> = sqlx::query_scalar("SELECT id FROM squads WHERE id = $1")
            .bind(&named)
            .fetch_optional(pool)
            .await?;
        if exists.is_none() {
            return Err(AerieError::Invalid(format!(
                "there is no squad with identifier {named:?}"
            )));
        }
        return Ok(Some(named));
    }
    aerie_store::board::first_squad(pool).await
}

/// One write as the window sends it. Every field is optional because the action decides which are
/// needed; [`required`] turns a missing one into a sentence rather than an empty write.
#[derive(serde::Deserialize)]
struct Request {
    action: String,
    #[serde(default)]
    task: Option<String>,
    #[serde(default)]
    bot: Option<String>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    by: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    priority: Option<String>,
    #[serde(default)]
    task_type: Option<String>,
    #[serde(default)]
    required_role: Option<String>,
    #[serde(default)]
    evidence: Option<String>,
    #[serde(default)]
    blocker: Option<String>,
    #[serde(default)]
    unblock_owner: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn setup() -> (aerie_store::Store, String, String) {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let squad = aerie_store::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        let board = aerie_store::board::create_board(store.pool(), &squad, "board")
            .await
            .unwrap();
        aerie_store::bots::add(store.pool(), "Worker", "", "")
            .await
            .unwrap();
        // A board only gives its work to the squad's bots (§7.15), so the fixture's bot joins it.
        aerie_store::membership::join(store.pool(), &squad, "Worker")
            .await
            .unwrap();
        (store, squad, board)
    }

    async fn json(pool: &AnyPool, target: &str, body: Option<&[u8]>) -> serde_json::Value {
        let answer = answer(pool, target, body).await.unwrap();
        assert_eq!(answer.status, 200);
        answer.body
    }

    #[tokio::test]
    async fn a_task_type_resolves_to_the_enabled_packs_template() {
        let (store, squad, board_id) = setup().await;
        aerie_store::profiles::apply(store.pool(), aerie_store::profiles::SMALL_TEAM)
            .await
            .unwrap();
        // The Generic pack supplies `change`; an installed but disabled pack does not.
        let row = crate::packs::install_built_in(store.pool(), crate::packs::GENERIC)
            .await
            .unwrap();
        aerie_store::packs::approve(store.pool(), &row.id, "owner")
            .await
            .unwrap();
        aerie_store::packs::set_enabled(store.pool(), &row.id, true)
            .await
            .unwrap();
        let board = aerie_store::board::board(store.pool(), &board_id)
            .await
            .unwrap();
        let request = |task_type: &str| Request {
            action: "add".to_owned(),
            task: None,
            bot: None,
            to: None,
            by: None,
            reason: None,
            title: Some("Change the parser".to_owned()),
            description: None,
            priority: None,
            task_type: Some(task_type.to_owned()),
            required_role: None,
            evidence: None,
            blocker: None,
            unblock_owner: None,
        };
        write(store.pool(), &board_id, &request("change"))
            .await
            .unwrap();
        let answer = read(store.pool(), &squad, Some(&board), true)
            .await
            .unwrap();
        let task = &answer.body["tasks"][0];
        assert_eq!(task["task_type"], "change");
        assert_eq!(task["type_title"], "Change");
        let evidence = task["required_evidence"].as_array().unwrap();
        assert!(
            evidence
                .iter()
                .any(|line| line == "a diff, or the state before and the state after"),
            "{evidence:?}"
        );

        // A type no enabled pack supplies is refused, not stored as a word that resolves to nothing.
        let refused = write(store.pool(), &board_id, &request("nonsense")).await;
        assert!(refused.is_err(), "an unknown type is refused");
    }

    #[tokio::test]
    async fn the_read_answers_by_state_with_owner_and_evidence() {
        let (store, _squad, board) = setup().await;
        aerie_store::profiles::apply(store.pool(), aerie_store::profiles::SMALL_TEAM)
            .await
            .unwrap();
        let task = aerie_store::board::add_task(store.pool(), &board, "Sort the logs", "", "high")
            .await
            .unwrap();
        aerie_store::board::claim(store.pool(), &task, "Worker")
            .await
            .unwrap();
        let body = json(store.pool(), "", None).await;
        assert_eq!(body["on"], true);
        assert_eq!(body["tasks"][0]["title"], "Sort the logs");
        assert_eq!(body["tasks"][0]["state"], "assigned");
        assert_eq!(body["tasks"][0]["owner"], "Worker");
        assert_eq!(body["tasks"][0]["evidence"], "");
        assert_eq!(body["states"].as_array().unwrap().len(), 6);
    }

    #[tokio::test]
    async fn the_profile_toggle_hides_the_board_and_refuses_a_write() {
        let (store, _squad, board) = setup().await;
        aerie_store::board::add_task(store.pool(), &board, "Sort the logs", "", "normal")
            .await
            .unwrap();
        // Solo is the default, and it has the board off.
        let body = json(store.pool(), "", None).await;
        assert_eq!(body["on"], false);
        assert_eq!(body["hidden"], true);
        assert_eq!(
            body["tasks"].as_array().unwrap().len(),
            0,
            "nothing is drawn"
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("hides the board")
        );
        let refused = answer(
            store.pool(),
            "",
            Some(br#"{"action":"add","title":"another"}"#),
        )
        .await
        .unwrap_err();
        assert!(refused.message().contains("hides the board"));
        // The row is still there: a toggle hides and deletes nothing.
        assert_eq!(
            aerie_store::board::tasks(store.pool(), &board)
                .await
                .unwrap()
                .len(),
            1
        );
        aerie_store::profiles::apply(store.pool(), aerie_store::profiles::SMALL_TEAM)
            .await
            .unwrap();
        let shown = json(store.pool(), "", None).await;
        assert_eq!(shown["on"], true);
        assert_eq!(shown["tasks"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_post_adds_and_reports_a_task_and_a_write_needs_its_bot() {
        let (store, squad, _board) = setup().await;
        aerie_store::profiles::apply(store.pool(), aerie_store::profiles::SMALL_TEAM)
            .await
            .unwrap();
        let body = json(
            store.pool(),
            &format!("?squad={squad}"),
            Some(
                br#"{"action":"add","title":"Sort the logs","priority":"high","required_role":"worker"}"#,
            ),
        )
        .await;
        assert_eq!(body["tasks"][0]["title"], "Sort the logs");
        assert_eq!(body["tasks"][0]["priority"], "high");
        assert_eq!(body["tasks"][0]["required_role"], "worker");
        let id = body["tasks"][0]["id"].as_str().unwrap().to_owned();
        let missing = answer(
            store.pool(),
            "",
            Some(format!(r#"{{"action":"claim","task":"{id}"}}"#).as_bytes()),
        )
        .await
        .unwrap_err();
        assert!(
            missing.message().contains("needs `bot`"),
            "{}",
            missing.message()
        );
        let claimed = json(
            store.pool(),
            "",
            Some(format!(r#"{{"action":"claim","task":"{id}","bot":"Worker"}}"#).as_bytes()),
        )
        .await;
        assert_eq!(claimed["tasks"][0]["state"], "assigned");
        assert_eq!(claimed["tasks"][0]["owner"], "Worker");
    }

    #[tokio::test]
    async fn a_bot_outside_the_squad_cannot_claim_or_be_assigned_its_work() {
        let (store, _squad, _board) = setup().await;
        aerie_store::profiles::apply(store.pool(), aerie_store::profiles::SMALL_TEAM)
            .await
            .unwrap();
        // A second squad, and a bot in it. The route asks the store, so the refusal is the store's
        // sentence and it names the squad the board belongs to.
        let other = aerie_store::squads::add(store.pool(), "owner", "beta")
            .await
            .unwrap();
        aerie_store::bots::add(store.pool(), "Outsider", "", "")
            .await
            .unwrap();
        aerie_store::membership::join(store.pool(), &other, "Outsider")
            .await
            .unwrap();
        let body = json(
            store.pool(),
            "",
            Some(br#"{"action":"add","title":"Sort the logs"}"#),
        )
        .await;
        let id = body["tasks"][0]["id"].as_str().unwrap().to_owned();
        let claimed = answer(
            store.pool(),
            "",
            Some(format!(r#"{{"action":"claim","task":"{id}","bot":"Outsider"}}"#).as_bytes()),
        )
        .await
        .unwrap_err();
        assert!(
            claimed.message().contains("not in squad"),
            "{}",
            claimed.message()
        );
        assert!(claimed.message().contains("alpha"), "{}", claimed.message());
        let assigned = answer(
            store.pool(),
            "",
            Some(
                format!(
                    r#"{{"action":"assign","task":"{id}","to":"Outsider","by":"Implementer","reason":"load"}}"#
                )
                .as_bytes(),
            ),
        )
        .await
        .unwrap_err();
        assert!(
            assigned.message().contains("alpha"),
            "{}",
            assigned.message()
        );
    }

    #[tokio::test]
    async fn an_unknown_action_and_an_unknown_squad_are_refused_by_name() {
        let (store, _squad, _board) = setup().await;
        aerie_store::profiles::apply(store.pool(), aerie_store::profiles::SMALL_TEAM)
            .await
            .unwrap();
        let refused = answer(store.pool(), "", Some(br#"{"action":"shuffle"}"#))
            .await
            .unwrap_err();
        assert!(refused.message().contains("is not a board action"));
        let squad = answer(store.pool(), "?squad=nowhere", None)
            .await
            .unwrap_err();
        assert!(squad.message().contains("no squad with identifier"));
    }
}
