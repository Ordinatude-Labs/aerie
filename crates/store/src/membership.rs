//! Squad membership: which bots are in a squad, and which one supervises it.
//!
//! §7.15's squad is "a named set of bots that share a task board and a workspace", and each bot has
//! **one** role in **its** squad. That is why membership is one column on the bot (`bots.squad_id`,
//! migration `0120`) and not a join table, and why there is one `squads.supervisor_bot_id` rather
//! than a flag on each member: "exactly one supervisor" is the shape of a column, not a rule a
//! caller has to remember.
//!
//! **What membership decides.** It decides who may be *given the squad's work*: [`crate::board`]
//! refuses a claim or an assignment whose owner is not in the board's squad, in a sentence naming
//! the squad. It decides nothing else. It is never read when a tool is deciding what it may do — a
//! role grants no capability (ADR 0028, kept by ADR 0047), and the gate, the risk classes, and the
//! container boundary do not know this module exists.
//!
//! **A bot with no squad is not a broken bot.** Solo is one planner and no squad, and every write
//! here can be undone by [`remove`], which leaves the bot working with an empty `squad_id`. The
//! refusal a squad's board gives an unassigned bot is the board's rule, not a failure of the bot.
//!
//! **Removing the last member says what happens to the squad.** A squad with no bots is a row with
//! nobody to own its board, so [`remove`] removes it — and refuses when the board still holds tasks,
//! naming the count, rather than deleting work a person has not closed.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row as _};

/// One bot in a squad, with the role it carries there and whether it supervises the squad.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Member {
    /// The bot's identifier.
    pub id: String,
    /// Its name, which is what a person types.
    pub name: String,
    /// Its §7.15 role, or empty for a bot a profile did not name one for.
    pub role: String,
    /// Whether this bot is the squad's supervisor (§7.15: exactly one per squad).
    pub supervisor: bool,
}

/// Returns one squad's bots, in name order, with its supervisor marked.
///
/// An identifier no squad has answers no bots rather than an error: a caller that has to be told
/// "there is no such squad" asks [`crate::squads::first`] or the route's own check, which names it.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn members(pool: &AnyPool, squad: &str) -> Result<Vec<Member>> {
    let supervisor = supervisor_of(pool, squad).await?;
    let rows = sqlx::query("SELECT id, name, role FROM bots WHERE squad_id = $1 ORDER BY name, id")
        .bind(squad.trim())
        .fetch_all(pool)
        .await?;
    Ok(rows
        .iter()
        .map(|row| {
            let id = row.get::<String, _>("id");
            Member {
                supervisor: !supervisor.is_empty() && supervisor == id,
                id,
                name: row.get::<String, _>("name"),
                role: row.get::<String, _>("role"),
            }
        })
        .collect())
}

/// Returns the identifier of a squad's supervisor, or empty when it has none.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn supervisor_of(pool: &AnyPool, squad: &str) -> Result<String> {
    Ok(
        sqlx::query_scalar("SELECT supervisor_bot_id FROM squads WHERE id = $1")
            .bind(squad.trim())
            .fetch_optional(pool)
            .await?
            .unwrap_or_default(),
    )
}

/// The squad a bot is in, or `None` for the solo case.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no such bot exists, and [`AerieError::Storage`] when the
/// row cannot be read.
pub async fn squad_of(pool: &AnyPool, bot: &str) -> Result<Option<String>> {
    let squad: Option<String> =
        sqlx::query_scalar("SELECT squad_id FROM bots WHERE name = $1 OR id = $1")
            .bind(bot.trim())
            .fetch_optional(pool)
            .await?
            .ok_or_else(|| AerieError::NotFound(format!("no bot called {:?}", bot.trim())))?;
    Ok(squad.filter(|squad| !squad.is_empty()))
}

/// Whether one bot is in one squad. This is the question the board asks before it gives work out.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn is_member(pool: &AnyPool, squad: &str, bot: &str) -> Result<bool> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM bots WHERE squad_id = $1 AND (id = $2 OR name = $2)",
    )
    .bind(squad.trim())
    .bind(bot.trim())
    .fetch_one(pool)
    .await?;
    Ok(count > 0)
}

/// The squad's name, for a sentence that has to name it.
async fn name_of(pool: &AnyPool, squad: &str) -> Result<String> {
    sqlx::query_scalar("SELECT name FROM squads WHERE id = $1")
        .bind(squad.trim())
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| {
            AerieError::NotFound(format!(
                "there is no squad with identifier {:?} to put a bot in",
                squad.trim()
            ))
        })
}

/// Puts one bot in one squad, moving it when it was in another.
///
/// Moving is an update of one column and never creates a squad, so the cap is not spent by moving
/// bots around: the squad count does not change.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the squad or the bot does not exist, and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn join(pool: &AnyPool, squad: &str, bot: &str) -> Result<Member> {
    let squad = squad.trim();
    name_of(pool, squad).await?;
    let bot = crate::bots::resolve(pool, bot).await?;
    if bot.squad != squad {
        let now = now_unix();
        let mut tx = pool.begin().await?;
        // A bot that leaves a squad it supervised cannot keep supervising it: the column would name
        // a bot that is no longer a member, which is the one thing §7.15's sentence forbids.
        sqlx::query(
            "UPDATE squads SET supervisor_bot_id = '' WHERE id = $1 AND supervisor_bot_id = $2",
        )
        .bind(&bot.squad)
        .bind(&bot.id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE bots SET squad_id = $2, updated_at = $3 WHERE id = $1")
            .bind(&bot.id)
            .bind(squad)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    let supervisor = supervisor_of(pool, squad).await?;
    Ok(Member {
        supervisor: supervisor == bot.id,
        id: bot.id,
        name: bot.name,
        role: bot.role,
    })
}

/// Changes one member's role in its squad.
///
/// The role is stored on the bot (`bots.role`), because a bot has one role and one squad. A bot that
/// is not in the squad is refused: a role in a squad belongs to a member.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an unknown role or a bot that is not in the squad, and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn set_role(pool: &AnyPool, squad: &str, bot: &str, role: &str) -> Result<()> {
    let squad_name = name_of(pool, squad).await?;
    if !is_member(pool, squad, bot).await? {
        return Err(AerieError::Invalid(format!(
            "{:?} is not in squad {squad_name:?}, so it has no role there; add it to the squad first",
            bot.trim()
        )));
    }
    crate::bots::set_role(pool, bot, role).await
}

/// Makes one member the squad's supervisor.
///
/// # Refusing a second one
///
/// §7.15 says a squad has **exactly one** supervisor. A squad that already has one refuses a second
/// in a sentence naming the bot already there, because "already set" leaves a person looking for
/// what to change. Moving the supervisor out of the squad (or removing it) clears the column, which
/// is the only way it becomes unset.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when another bot already supervises the squad, naming it;
/// [`AerieError::Invalid`] when the bot is not a member; and [`AerieError::Storage`] when the row
/// cannot be written.
pub async fn set_supervisor(pool: &AnyPool, squad: &str, bot: &str) -> Result<Member> {
    let squad_name = name_of(pool, squad).await?;
    let bot = crate::bots::resolve(pool, bot).await?;
    if bot.squad != squad.trim() {
        return Err(AerieError::Invalid(format!(
            "{} is not in squad {squad_name:?}, so it cannot supervise it; add it to the squad first",
            bot.name
        )));
    }
    let current = supervisor_of(pool, squad).await?;
    if !current.is_empty() && current != bot.id {
        let name: String = sqlx::query_scalar("SELECT name FROM bots WHERE id = $1")
            .bind(&current)
            .fetch_optional(pool)
            .await?
            .unwrap_or(current);
        return Err(AerieError::PolicyDenied(format!(
            "squad {squad_name:?} already has a supervisor, {name}; a squad has exactly one, so \
             move {name} out of the squad before setting another"
        )));
    }
    sqlx::query("UPDATE squads SET supervisor_bot_id = $2 WHERE id = $1")
        .bind(squad.trim())
        .bind(&bot.id)
        .execute(pool)
        .await?;
    Ok(Member {
        supervisor: true,
        id: bot.id,
        name: bot.name,
        role: bot.role,
    })
}

/// Takes one bot out of its squad, and says what happened to the squad.
///
/// Removing the **last** member removes the squad rather than leaving a row with nobody in it: a
/// squad exists to hold bots and a board, and an empty one is a row a person cannot act on. Its
/// empty board goes with it. A board that still holds tasks is not deleted — the call refuses and
/// names the count, because a membership change must not destroy work — and the bot stays in the
/// squad until those tasks are closed or cancelled.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the bot is the last member and the squad's board still
/// holds tasks, naming the count; [`AerieError::Invalid`] when the bot is not in that squad; and
/// [`AerieError::Storage`] when a row cannot be read or written.
pub async fn remove(pool: &AnyPool, squad: &str, bot: &str) -> Result<String> {
    let squad = squad.trim();
    let squad_name = name_of(pool, squad).await?;
    let bot = crate::bots::resolve(pool, bot).await?;
    if bot.squad != squad {
        return Err(AerieError::Invalid(format!(
            "{} is not in squad {squad_name:?}; nothing was changed",
            bot.name
        )));
    }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bots WHERE squad_id = $1")
        .bind(squad)
        .fetch_one(pool)
        .await?;
    let now = now_unix();
    if count > 1 {
        let mut tx = pool.begin().await?;
        sqlx::query(
            "UPDATE squads SET supervisor_bot_id = '' WHERE id = $1 AND supervisor_bot_id = $2",
        )
        .bind(squad)
        .bind(&bot.id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE bots SET squad_id = '', updated_at = $2 WHERE id = $1")
            .bind(&bot.id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        let left = count - 1;
        let supervised = if supervisor_of(pool, squad).await?.is_empty() {
            " The squad has no supervisor now."
        } else {
            ""
        };
        return Ok(format!(
            "{} left squad {squad_name:?}, which still has {left} bot{}.{supervised}",
            bot.name,
            if left == 1 { "" } else { "s" }
        ));
    }
    let tasks: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM board_tasks t JOIN boards b ON b.id = t.board_id \
         WHERE b.squad_id = $1",
    )
    .bind(squad)
    .fetch_one(pool)
    .await?;
    if tasks > 0 {
        return Err(AerieError::PolicyDenied(format!(
            "{} is the last bot in squad {squad_name:?}; removing it would leave a squad with nobody \
             in it, and its board still holds {tasks} task{}. Close or cancel them first. Nothing \
             was changed.",
            bot.name,
            if tasks == 1 { "" } else { "s" }
        )));
    }
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM boards WHERE squad_id = $1")
        .bind(squad)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM squads WHERE id = $1")
        .bind(squad)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE bots SET squad_id = '', updated_at = $2 WHERE id = $1")
        .bind(&bot.id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(format!(
        "{} was the last bot in squad {squad_name:?}, so the squad and its empty board were \
         removed; {} is now a bot with no squad.",
        bot.name, bot.name
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::any::AnyPoolOptions;

    async fn store() -> crate::Store {
        crate::Store::open_memory().await.unwrap()
    }

    async fn bot(store: &crate::Store, name: &str) -> String {
        crate::bots::add(store.pool(), name, "", "").await.unwrap()
    }

    #[tokio::test]
    async fn a_bot_joins_a_squad_and_the_squad_lists_it() {
        let store = store().await;
        let squad = crate::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        bot(&store, "Worker").await;
        join(store.pool(), &squad, "Worker").await.unwrap();
        let listed = members(store.pool(), &squad).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "Worker");
        assert!(!listed[0].supervisor);
        // Joining twice changes nothing and is not an error: a person clicking twice is not two
        // members.
        join(store.pool(), &squad, "Worker").await.unwrap();
        assert_eq!(members(store.pool(), &squad).await.unwrap().len(), 1);
        // A bot in no squad is the solo case, and it reports no squad rather than an empty-name one.
        assert_eq!(
            squad_of(store.pool(), "Worker").await.unwrap().as_deref(),
            Some(squad.as_str())
        );
    }

    #[tokio::test]
    async fn a_second_supervisor_is_refused_and_the_first_is_named() {
        let store = store().await;
        let squad = crate::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        bot(&store, "Boss").await;
        bot(&store, "Other").await;
        bot(&store, "Stranger").await;
        join(store.pool(), &squad, "Boss").await.unwrap();
        join(store.pool(), &squad, "Other").await.unwrap();
        let first = set_supervisor(store.pool(), &squad, "Boss").await.unwrap();
        assert!(first.supervisor);
        let refused = set_supervisor(store.pool(), &squad, "Other")
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("Boss"),
            "the sentence names the supervisor already there: {}",
            refused.message()
        );
        assert!(refused.message().contains("exactly one"));
        // A bot outside the squad is refused by the same rule, in a different sentence.
        let outside = set_supervisor(store.pool(), &squad, "Stranger")
            .await
            .unwrap_err();
        assert!(outside.message().contains("not in squad"));
        // The supervisor is marked in the list and nobody else is.
        let members = members(store.pool(), &squad).await.unwrap();
        assert_eq!(members.iter().filter(|member| member.supervisor).count(), 1);
    }

    #[tokio::test]
    async fn a_role_belongs_to_a_member_and_is_a_label() {
        let store = store().await;
        let squad = crate::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        bot(&store, "Worker").await;
        join(store.pool(), &squad, "Worker").await.unwrap();
        set_role(store.pool(), &squad, "Worker", "verifier")
            .await
            .unwrap();
        let members = members(store.pool(), &squad).await.unwrap();
        assert_eq!(
            members[0].role, "reviewer",
            "the alias is stored as the role"
        );
        let outside = set_role(store.pool(), &squad, "Nobody", "worker")
            .await
            .unwrap_err();
        assert!(outside.message().contains("not in squad"));
        assert!(
            set_role(store.pool(), &squad, "Worker", "wizard")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn moving_a_bot_between_squads_makes_no_fourth_squad() {
        let store = store().await;
        let first = crate::squads::add(store.pool(), "owner", "one")
            .await
            .unwrap();
        let second = crate::squads::add(store.pool(), "owner", "two")
            .await
            .unwrap();
        let third = crate::squads::add(store.pool(), "owner", "three")
            .await
            .unwrap();
        bot(&store, "Worker").await;
        join(store.pool(), &first, "Worker").await.unwrap();
        join(store.pool(), &second, "Worker").await.unwrap();
        join(store.pool(), &third, "Worker").await.unwrap();
        join(store.pool(), &first, "Worker").await.unwrap();
        assert_eq!(
            crate::squads::list(store.pool(), "owner")
                .await
                .unwrap()
                .len(),
            3,
            "moving a bot is an update, never an insert"
        );
        // The cap still refuses the fourth squad, because moving spent none of it.
        let refused = crate::squads::add(store.pool(), "owner", "four")
            .await
            .unwrap_err();
        assert!(refused.message().contains('3'), "{}", refused.message());
    }

    #[tokio::test]
    async fn a_bot_that_leaves_a_squad_stops_supervising_it() {
        let store = store().await;
        let first = crate::squads::add(store.pool(), "owner", "one")
            .await
            .unwrap();
        let second = crate::squads::add(store.pool(), "owner", "two")
            .await
            .unwrap();
        bot(&store, "Boss").await;
        join(store.pool(), &first, "Boss").await.unwrap();
        join(store.pool(), &second, "Boss").await.unwrap();
        set_supervisor(store.pool(), &second, "Boss").await.unwrap();
        join(store.pool(), &first, "Boss").await.unwrap();
        assert!(
            supervisor_of(store.pool(), &second)
                .await
                .unwrap()
                .is_empty(),
            "a squad cannot be supervised by a bot that left it"
        );
        assert_eq!(
            squad_of(store.pool(), "Boss").await.unwrap().as_deref(),
            Some(first.as_str())
        );
    }

    #[tokio::test]
    async fn removing_the_last_member_removes_the_empty_squad_and_says_so() {
        let store = store().await;
        let squad = crate::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        crate::board::create_board(store.pool(), &squad, "board")
            .await
            .unwrap();
        bot(&store, "Worker").await;
        join(store.pool(), &squad, "Worker").await.unwrap();
        let said = remove(store.pool(), &squad, "Worker").await.unwrap();
        assert!(said.contains("last bot"), "{said}");
        assert!(said.contains("removed"), "{said}");
        assert!(
            crate::squads::list(store.pool(), "owner")
                .await
                .unwrap()
                .is_empty(),
            "an empty squad is not left behind"
        );
        assert!(
            crate::board::boards(store.pool(), &squad)
                .await
                .unwrap()
                .is_empty(),
            "its empty board goes with it"
        );
        assert_eq!(
            squad_of(store.pool(), "Worker").await.unwrap(),
            None,
            "the bot still works, with no squad"
        );
    }

    #[tokio::test]
    async fn removing_the_last_member_refuses_while_the_board_holds_tasks() {
        let store = store().await;
        let squad = crate::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        let board = crate::board::create_board(store.pool(), &squad, "board")
            .await
            .unwrap();
        crate::board::add_task(store.pool(), &board, "Sort the logs", "", "normal")
            .await
            .unwrap();
        bot(&store, "Worker").await;
        join(store.pool(), &squad, "Worker").await.unwrap();
        let refused = remove(store.pool(), &squad, "Worker").await.unwrap_err();
        assert!(
            refused.message().contains("1 task"),
            "{}",
            refused.message()
        );
        assert_eq!(
            crate::squads::list(store.pool(), "owner")
                .await
                .unwrap()
                .len(),
            1,
            "nothing was removed"
        );
        assert!(is_member(store.pool(), &squad, "Worker").await.unwrap());
    }

    #[tokio::test]
    async fn removing_one_of_several_says_how_many_remain_and_clears_the_supervisor() {
        let store = store().await;
        let squad = crate::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        bot(&store, "Boss").await;
        bot(&store, "Worker").await;
        join(store.pool(), &squad, "Boss").await.unwrap();
        join(store.pool(), &squad, "Worker").await.unwrap();
        set_supervisor(store.pool(), &squad, "Boss").await.unwrap();
        let said = remove(store.pool(), &squad, "Boss").await.unwrap();
        assert!(said.contains("still has 1 bot"), "{said}");
        assert!(said.contains("no supervisor"), "{said}");
        assert!(
            supervisor_of(store.pool(), &squad)
                .await
                .unwrap()
                .is_empty()
        );
    }

    /// The migration puts bots that existed before membership into the default squad.
    ///
    /// A store is opened at version `0119`, a bot is put in it the way the previous build would
    /// have, and the rest of the migrations run. The bot must not be left orphaned: a bot with no
    /// squad cannot be given the squad's work, and a migration that silently skipped it would make
    /// every existing install's bots refuse their first board task.
    #[tokio::test]
    async fn a_bot_that_existed_before_membership_lands_in_the_default_squad() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("membership-upgrade.db");
        let url = format!("sqlite://{}?mode=rwc", path.display());
        sqlx::any::install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .unwrap();
        let up_to_119 = sqlx::migrate::Migrator {
            migrations: std::borrow::Cow::Owned(
                crate::pool::MIGRATIONS
                    .iter()
                    .filter(|migration| migration.version < 120)
                    .cloned()
                    .collect(),
            ),
            ignore_missing: false,
            locking: true,
            no_tx: false,
            table_name: std::borrow::Cow::Borrowed("_sqlx_migrations"),
            create_schemas: std::borrow::Cow::Borrowed(&[]),
        };
        up_to_119.run(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, role, disabled, created_at) \
             VALUES ('u1', 'owner', 'x', 'owner', 0, 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO bots (id, name, created_at, updated_at) VALUES ('b1', 'Aerie', 2, 2)",
        )
        .execute(&pool)
        .await
        .unwrap();

        crate::pool::MIGRATIONS.run(&pool).await.unwrap();

        let squad: String = sqlx::query_scalar("SELECT squad_id FROM bots WHERE id = 'b1'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(squad, "default");
        let owner: String = sqlx::query_scalar("SELECT owner_user_id FROM squads WHERE id = $1")
            .bind(&squad)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            owner, "u1",
            "the default squad belongs to the installation's owner"
        );
        pool.close().await;
    }
}
