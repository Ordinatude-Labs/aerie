//! A bot's budget and the projects it may work on (§7.15).
//!
//! Two limits live beside a bot rather than in its row. A **budget** is a cap on
//! what the bot may spend: tokens in one UTC day and money in one UTC month. A
//! **project scope** is the list of projects its turns may be attributed to. Both
//! are decisions an owner changes without editing the persona, and both are read
//! from the one ledger ([`crate::usage_events`]) every model call already writes.
//!
//! Zero means no cap, and no scope rows mean every project. The absence of a row is
//! therefore the unbounded case: turning the last cap off deletes the row, and
//! clearing the last project deletes the scope, so "no limit" has one spelling.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row as _};

/// What one bot may spend, with zero meaning no cap.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Limits {
    /// Tokens, input and output together, allowed in one UTC day.
    pub daily_tokens: i64,
    /// Millionths of a dollar allowed in one UTC month.
    pub monthly_cost_micros: i64,
}

/// Returns one bot's limits, or the unbounded default when it has no row.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no bot has that name or id, and
/// [`AerieError::Storage`] when the row cannot be read.
pub async fn limits(pool: &AnyPool, bot: &str) -> Result<Limits> {
    let bot = crate::bots::resolve(pool, bot).await?;
    limits_of(pool, &bot.id).await
}

/// Sets one bot's limits, where zero turns a cap off.
///
/// Negative numbers are refused: a limit below zero allows nothing and cannot be
/// told apart from a mistake. Turning both caps off removes the row.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a negative number, [`AerieError::NotFound`]
/// when no bot has that name or id, and [`AerieError::Storage`] when the row cannot
/// be written.
pub async fn set_limits(
    pool: &AnyPool,
    bot: &str,
    daily_tokens: i64,
    monthly_cost_micros: i64,
) -> Result<Limits> {
    if daily_tokens < 0 {
        return Err(AerieError::Invalid(format!(
            "a daily token budget of {daily_tokens} is below zero; use 0 for no cap"
        )));
    }
    if monthly_cost_micros < 0 {
        return Err(AerieError::Invalid(format!(
            "a monthly cost budget of {monthly_cost_micros} micro-units is below zero; use 0 for \
             no cap"
        )));
    }
    let bot = crate::bots::resolve(pool, bot).await?;
    if daily_tokens == 0 && monthly_cost_micros == 0 {
        sqlx::query("DELETE FROM bot_limits WHERE bot_id = $1")
            .bind(&bot.id)
            .execute(pool)
            .await?;
        return Ok(Limits::default());
    }
    sqlx::query(
        "INSERT INTO bot_limits (bot_id, daily_tokens, monthly_cost_micros, updated_at) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (bot_id) DO UPDATE SET \
         daily_tokens = excluded.daily_tokens, \
         monthly_cost_micros = excluded.monthly_cost_micros, \
         updated_at = excluded.updated_at",
    )
    .bind(&bot.id)
    .bind(daily_tokens)
    .bind(monthly_cost_micros)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(Limits {
        daily_tokens,
        monthly_cost_micros,
    })
}

/// Returns the tokens one bot has spent since the start of the UTC day `now` is in.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no bot has that name or id, and
/// [`AerieError::Storage`] when the ledger cannot be read.
pub async fn spent_today(pool: &AnyPool, bot: &str, now: i64) -> Result<i64> {
    let bot = crate::bots::resolve(pool, bot).await?;
    tokens_between(pool, &bot.id, day_start(now), day_start(now) + SECS_PER_DAY).await
}

/// Returns the millionths of a dollar one bot has spent since the start of the UTC
/// month `now` is in.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no bot has that name or id, and
/// [`AerieError::Storage`] when the ledger cannot be read.
pub async fn spent_month(pool: &AnyPool, bot: &str, now: i64) -> Result<i64> {
    let bot = crate::bots::resolve(pool, bot).await?;
    cost_between(
        pool,
        &bot.id,
        month_start(now),
        month_start(month_start(now) + 32 * SECS_PER_DAY),
    )
    .await
}

/// Refuses a turn that has already reached one of the bot's caps.
///
/// The check is on what the ledger says the bot has spent, so the call that
/// crosses a cap is allowed and the next one is refused. The sentence names the
/// cap and the spend, because the answer to "who raised this" is the owner and not
/// a retry.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when a cap is reached, [`AerieError::NotFound`]
/// when no bot has that name or id, and [`AerieError::Storage`] when the limits or
/// the ledger cannot be read.
pub async fn check(pool: &AnyPool, bot: &str, now: i64) -> Result<()> {
    let bot = crate::bots::resolve(pool, bot).await?;
    let limits = limits_of(pool, &bot.id).await?;
    check_daily_tokens(pool, &bot, &limits, now).await?;
    check_monthly_cost(pool, &bot, &limits, now).await?;
    // The squad pool is the supervisor's budget. It is checked over every bot in
    // the squad, so the per-bot limits are allocations under it and not a way past
    // it. A bot in no squad has no pool.
    if !bot.squad.is_empty() {
        let squad = squad_limits_of(pool, &bot.squad).await?;
        check_squad_daily_tokens(pool, &bot, &squad, now).await?;
        check_squad_monthly_cost(pool, &bot, &squad, now).await?;
    }
    Ok(())
}

/// Refuses the turn when the bot's daily token cap is reached.
async fn check_daily_tokens(
    pool: &AnyPool,
    bot: &crate::bots::Bot,
    limits: &Limits,
    now: i64,
) -> Result<()> {
    if limits.daily_tokens <= 0 {
        return Ok(());
    }
    let spent =
        tokens_between(pool, &bot.id, day_start(now), day_start(now) + SECS_PER_DAY).await?;
    if spent >= limits.daily_tokens {
        return Err(AerieError::PolicyDenied(format!(
            "the bot {} has spent {spent} of its {} daily tokens; the cap is reached and the \
             turn was refused",
            bot.name, limits.daily_tokens
        )));
    }
    Ok(())
}

/// Refuses the turn when the bot's monthly cost cap is reached.
async fn check_monthly_cost(
    pool: &AnyPool,
    bot: &crate::bots::Bot,
    limits: &Limits,
    now: i64,
) -> Result<()> {
    if limits.monthly_cost_micros <= 0 {
        return Ok(());
    }
    let spent = cost_between(
        pool,
        &bot.id,
        month_start(now),
        month_start(month_start(now) + 32 * SECS_PER_DAY),
    )
    .await?;
    if spent >= limits.monthly_cost_micros {
        return Err(AerieError::PolicyDenied(format!(
            "the bot {} has spent {spent} of its {} monthly cost micro-units; the cap is \
             reached and the turn was refused",
            bot.name, limits.monthly_cost_micros
        )));
    }
    Ok(())
}

/// Refuses the turn when the squad's daily token pool is reached.
async fn check_squad_daily_tokens(
    pool: &AnyPool,
    bot: &crate::bots::Bot,
    squad: &Limits,
    now: i64,
) -> Result<()> {
    if squad.daily_tokens <= 0 {
        return Ok(());
    }
    let spent = squad_tokens_between(
        pool,
        &bot.squad,
        day_start(now),
        day_start(now) + SECS_PER_DAY,
    )
    .await?;
    if spent >= squad.daily_tokens {
        return Err(AerieError::PolicyDenied(format!(
            "the squad has spent {spent} of its {} daily tokens; the supervisor's pool is \
             reached and the turn was refused",
            squad.daily_tokens
        )));
    }
    Ok(())
}

/// Refuses the turn when the squad's monthly cost pool is reached.
async fn check_squad_monthly_cost(
    pool: &AnyPool,
    bot: &crate::bots::Bot,
    squad: &Limits,
    now: i64,
) -> Result<()> {
    if squad.monthly_cost_micros <= 0 {
        return Ok(());
    }
    let spent = squad_cost_between(
        pool,
        &bot.squad,
        month_start(now),
        month_start(month_start(now) + 32 * SECS_PER_DAY),
    )
    .await?;
    if spent >= squad.monthly_cost_micros {
        return Err(AerieError::PolicyDenied(format!(
            "the squad has spent {spent} of its {} monthly cost micro-units; the \
             supervisor's pool is reached and the turn was refused",
            squad.monthly_cost_micros
        )));
    }
    Ok(())
}

/// Returns the squad's budget, or the unbounded default when it has no row.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no squad has that name or id, and
/// [`AerieError::Storage`] when the row cannot be read.
pub async fn squad_limits(pool: &AnyPool, squad: &str) -> Result<Limits> {
    let squad = squad_id(pool, squad).await?;
    squad_limits_of(pool, &squad).await
}

/// Sets the squad's budget, where zero turns a cap off.
///
/// The supervisor holds the pool; the per-bot [`Limits`] are what it hands out.
/// The pool is checked over every bot in the squad, so allocations that add up past
/// it stop at the pool rather than being a second, larger cap.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a negative number, [`AerieError::NotFound`]
/// when no squad has that name or id, and [`AerieError::Storage`] when the row
/// cannot be written.
pub async fn set_squad_limits(
    pool: &AnyPool,
    squad: &str,
    daily_tokens: i64,
    monthly_cost_micros: i64,
) -> Result<Limits> {
    if daily_tokens < 0 || monthly_cost_micros < 0 {
        return Err(AerieError::Invalid(
            "a squad budget is not negative; use 0 for no cap".to_owned(),
        ));
    }
    let squad = squad_id(pool, squad).await?;
    if daily_tokens == 0 && monthly_cost_micros == 0 {
        sqlx::query("DELETE FROM squad_budgets WHERE squad_id = $1")
            .bind(&squad)
            .execute(pool)
            .await?;
        return Ok(Limits::default());
    }
    sqlx::query(
        "INSERT INTO squad_budgets (squad_id, daily_tokens, monthly_cost_micros, updated_at) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (squad_id) DO UPDATE SET daily_tokens = excluded.daily_tokens, \
         monthly_cost_micros = excluded.monthly_cost_micros, updated_at = excluded.updated_at",
    )
    .bind(&squad)
    .bind(daily_tokens)
    .bind(monthly_cost_micros)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(Limits {
        daily_tokens,
        monthly_cost_micros,
    })
}

/// Returns the tokens every bot in a squad has spent since the start of the UTC
/// day `now` is in.
///
/// The pool is checked over the whole squad, so this is the number the supervisor's
/// daily cap is compared with.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no squad has that name or id, and
/// [`AerieError::Storage`] when the ledger cannot be read.
pub async fn squad_spent_today(pool: &AnyPool, squad: &str, now: i64) -> Result<i64> {
    let squad = squad_id(pool, squad).await?;
    squad_tokens_between(pool, &squad, day_start(now), day_start(now) + SECS_PER_DAY).await
}

/// Returns the millionths of a dollar every bot in a squad has spent since the
/// start of the UTC month `now` is in.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no squad has that name or id, and
/// [`AerieError::Storage`] when the ledger cannot be read.
pub async fn squad_spent_month(pool: &AnyPool, squad: &str, now: i64) -> Result<i64> {
    let squad = squad_id(pool, squad).await?;
    squad_cost_between(
        pool,
        &squad,
        month_start(now),
        month_start(month_start(now) + 32 * SECS_PER_DAY),
    )
    .await
}

/// Returns the tools one bot is narrowed to; an empty list means every tool.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no bot has that name or id, and
/// [`AerieError::Storage`] when the rows cannot be read.
pub async fn tools(pool: &AnyPool, bot: &str) -> Result<Vec<String>> {
    let bot = crate::bots::resolve(pool, bot).await?;
    let rows = sqlx::query("SELECT tool FROM bot_tools WHERE bot_id = $1 ORDER BY tool")
        .bind(&bot.id)
        .fetch_all(pool)
        .await?;
    Ok(rows
        .iter()
        .map(|row| row.get::<String, _>("tool"))
        .collect())
}

/// Narrows one bot to the named tools, or clears the allowlist when empty.
///
/// This never grants a tool: the gate still decides whether a permitted call may
/// run. It only says which of the offered tools this bot may ask for.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty or control-bearing name,
/// [`AerieError::NotFound`] when the bot does not exist, and [`AerieError::Storage`]
/// when the rows cannot be written.
pub async fn set_tools(pool: &AnyPool, bot: &str, tools: &[&str]) -> Result<()> {
    let bot = crate::bots::resolve(pool, bot).await?;
    let mut names = Vec::new();
    for tool in tools {
        let tool = tool.trim();
        if tool.is_empty() {
            continue;
        }
        if tool.chars().any(char::is_control) {
            return Err(AerieError::Invalid(format!(
                "the tool name {tool:?} holds a control character"
            )));
        }
        if !names.iter().any(|name| name == tool) {
            names.push(tool.to_owned());
        }
    }
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM bot_tools WHERE bot_id = $1")
        .bind(&bot.id)
        .execute(&mut *tx)
        .await?;
    for name in names {
        sqlx::query("INSERT INTO bot_tools (bot_id, tool) VALUES ($1, $2)")
            .bind(&bot.id)
            .bind(name)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Whether one bot may ask for one tool under its narrowing allowlist.
///
/// An empty allowlist permits every tool the bot was offered.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no bot has that name or id, and
/// [`AerieError::Storage`] when the rows cannot be read.
pub async fn permits_tool(pool: &AnyPool, bot: &str, tool: &str) -> Result<bool> {
    let tools = tools(pool, bot).await?;
    Ok(tools.is_empty() || tools.iter().any(|name| name == tool))
}

/// Returns the projects one bot may work on, by name.
///
/// An empty list means no scope was set, which allows every project.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no bot has that name or id, and
/// [`AerieError::Storage`] when the rows cannot be read.
pub async fn projects(pool: &AnyPool, bot: &str) -> Result<Vec<String>> {
    let bot = crate::bots::resolve(pool, bot).await?;
    let rows = sqlx::query(
        "SELECT p.name FROM bot_projects bp JOIN projects p ON p.id = bp.project_id \
         WHERE bp.bot_id = $1 ORDER BY p.name, p.id",
    )
    .bind(&bot.id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| row.get::<String, _>("name"))
        .collect())
}

/// Narrows one bot to the projects it names, or clears the scope when empty.
///
/// Each entry may be a project's identifier or its name. An empty list removes
/// every row, which restores "every project is allowed". A project that does not
/// exist is refused rather than stored as an identifier nobody can resolve.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the bot or one of the projects does not
/// exist, and [`AerieError::Storage`] when the rows cannot be written.
pub async fn set_projects(pool: &AnyPool, bot: &str, projects: &[&str]) -> Result<()> {
    let bot = crate::bots::resolve(pool, bot).await?;
    let mut ids = Vec::with_capacity(projects.len());
    for name_or_id in projects {
        let name_or_id = name_or_id.trim();
        if name_or_id.is_empty() {
            continue;
        }
        let id: String = sqlx::query_scalar("SELECT id FROM projects WHERE id = $1 OR name = $1")
            .bind(name_or_id)
            .fetch_optional(pool)
            .await?
            .ok_or_else(|| AerieError::NotFound(format!("no project called {name_or_id:?}")))?;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM bot_projects WHERE bot_id = $1")
        .bind(&bot.id)
        .execute(&mut *tx)
        .await?;
    for id in ids {
        sqlx::query("INSERT INTO bot_projects (bot_id, project_id) VALUES ($1, $2)")
            .bind(&bot.id)
            .bind(&id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// True when one bot may work on a project.
///
/// No scope rows allow every project, including no project at all. A non-empty
/// scope allows only the projects it lists, by id or name, and refuses a turn that
/// names no project: a narrowed bot with nowhere to attribute its work has not been
/// given one of the projects it was allowed.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no bot has that name or id, and
/// [`AerieError::Storage`] when the scope cannot be read.
pub async fn permits_project(pool: &AnyPool, bot: &str, project: Option<&str>) -> Result<bool> {
    let bot = crate::bots::resolve(pool, bot).await?;
    let scoped: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bot_projects WHERE bot_id = $1")
        .bind(&bot.id)
        .fetch_one(pool)
        .await?;
    if scoped == 0 {
        return Ok(true);
    }
    let Some(project) = project.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(false);
    };
    let allowed: Option<String> = sqlx::query_scalar(
        "SELECT bp.project_id FROM bot_projects bp JOIN projects p ON p.id = bp.project_id \
         WHERE bp.bot_id = $1 AND (bp.project_id = $2 OR p.name = $2)",
    )
    .bind(&bot.id)
    .bind(project)
    .fetch_optional(pool)
    .await?;
    Ok(allowed.is_some())
}

/// The seconds in one day, used for the half-open window of a UTC day.
const SECS_PER_DAY: i64 = 24 * 60 * 60;

/// Resolves a squad by identifier or name.
async fn squad_id(pool: &AnyPool, squad: &str) -> Result<String> {
    sqlx::query_scalar("SELECT id FROM squads WHERE id = $1 OR name = $1")
        .bind(squad.trim())
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("no squad called {squad:?}")))
}

/// Reads the squad budget row, or the unbounded default.
async fn squad_limits_of(pool: &AnyPool, squad_id: &str) -> Result<Limits> {
    let row = sqlx::query(
        "SELECT daily_tokens, monthly_cost_micros FROM squad_budgets WHERE squad_id = $1",
    )
    .bind(squad_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map_or_else(Limits::default, |row| Limits {
        daily_tokens: row.get::<i64, _>("daily_tokens"),
        monthly_cost_micros: row.get::<i64, _>("monthly_cost_micros"),
    }))
}

/// Sums tokens across every bot in a squad in a half-open window.
async fn squad_tokens_between(pool: &AnyPool, squad: &str, from: i64, to: i64) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(SUM(u.input_tokens + u.output_tokens), 0) FROM usage_events u \
         JOIN bots b ON b.id = u.bot_id \
         WHERE b.squad_id = $1 AND u.started_at >= $2 AND u.started_at < $3",
    )
    .bind(squad)
    .bind(from)
    .bind(to)
    .fetch_one(pool)
    .await?)
}

/// Sums cost across every bot in a squad in a half-open window.
async fn squad_cost_between(pool: &AnyPool, squad: &str, from: i64, to: i64) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(SUM(u.cost_micros), 0) FROM usage_events u \
         JOIN bots b ON b.id = u.bot_id \
         WHERE b.squad_id = $1 AND u.started_at >= $2 AND u.started_at < $3",
    )
    .bind(squad)
    .bind(from)
    .bind(to)
    .fetch_one(pool)
    .await?)
}

/// Reads the limits row for a known bot identifier.
async fn limits_of(pool: &AnyPool, bot_id: &str) -> Result<Limits> {
    let row =
        sqlx::query("SELECT daily_tokens, monthly_cost_micros FROM bot_limits WHERE bot_id = $1")
            .bind(bot_id)
            .fetch_optional(pool)
            .await?;
    Ok(row.map_or_else(Limits::default, |row| Limits {
        daily_tokens: row.get::<i64, _>("daily_tokens"),
        monthly_cost_micros: row.get::<i64, _>("monthly_cost_micros"),
    }))
}

/// Sums input and output tokens for a bot in a half-open window.
async fn tokens_between(pool: &AnyPool, bot_id: &str, from: i64, to: i64) -> Result<i64> {
    let total: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(input_tokens + output_tokens), 0) FROM usage_events \
         WHERE bot_id = $1 AND started_at >= $2 AND started_at < $3",
    )
    .bind(bot_id)
    .bind(from)
    .bind(to)
    .fetch_one(pool)
    .await?;
    Ok(total)
}

/// Sums cost in a half-open window.
async fn cost_between(pool: &AnyPool, bot_id: &str, from: i64, to: i64) -> Result<i64> {
    let total: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(cost_micros), 0) FROM usage_events \
         WHERE bot_id = $1 AND started_at >= $2 AND started_at < $3",
    )
    .bind(bot_id)
    .bind(from)
    .bind(to)
    .fetch_one(pool)
    .await?;
    Ok(total)
}

/// The first second of the UTC day `now` is in.
fn day_start(now: i64) -> i64 {
    now.div_euclid(SECS_PER_DAY) * SECS_PER_DAY
}

/// The first second of the UTC month `now` is in.
fn month_start(now: i64) -> i64 {
    let (year, month, _) = civil_from_days(now.div_euclid(SECS_PER_DAY));
    days_from_civil(year, month, 1) * SECS_PER_DAY
}

/// Converts days since 1970-01-01 into a civil date.
///
/// Howard Hinnant's `civil_from_days`, exact for every date this build can see and
/// needing no table.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month, day)
}

/// Converts a civil date into days since 1970-01-01, the inverse of [`civil_from_days`].
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_prime = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    async fn store() -> Store {
        Store::open_memory().await.unwrap()
    }

    /// 2026-12-03T12:00:00Z, a fixed "now" that is not near a day or month edge.
    const NOW: i64 = 1_796_299_200;

    async fn spend(pool: &AnyPool, bot: &str, started_at: i64, tokens: i64, cost: i64) {
        let mut event = crate::usage_events::New {
            run_id: Some("run"),
            task_id: None,
            conversation_id: None,
            bot_id: Some(bot),
            user_id: Some("owner"),
            project_id: None,
            provider_id: None,
            provider: "main",
            model: "qwen",
            kind: "chat",
            input_tokens: tokens / 2,
            output_tokens: tokens - tokens / 2,
            cost_micros: cost,
            estimated: false,
            started_at,
            finished_at: Some(started_at),
            status: "done",
        };
        event.finished_at = Some(started_at + 1);
        crate::usage_events::record(pool, &event).await.unwrap();
    }

    #[tokio::test]
    async fn a_cap_refuses_with_the_cap_and_the_spend_in_the_sentence() {
        let store = store().await;
        let bot = crate::bots::default_bot(store.pool()).await.unwrap();
        set_limits(store.pool(), &bot.name, 100, 0).await.unwrap();
        spend(store.pool(), &bot.id, NOW - 60, 100, 0).await;
        let error = check(store.pool(), &bot.name, NOW).await.unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        assert!(error.message().contains("100"), "{}", error.message());
        assert!(
            error.message().contains("daily tokens"),
            "{}",
            error.message()
        );

        // The cost cap is read on its own, so a bot under its tokens can still be stopped by money.
        set_limits(store.pool(), &bot.name, 0, 50).await.unwrap();
        spend(store.pool(), &bot.id, NOW - 60, 0, 50).await;
        let error = check(store.pool(), &bot.name, NOW).await.unwrap_err();
        assert!(
            error.message().contains("monthly cost"),
            "{}",
            error.message()
        );
        assert!(error.message().contains("50"), "{}", error.message());
        store.close().await;
    }

    #[tokio::test]
    async fn zero_and_no_row_both_mean_no_cap() {
        let store = store().await;
        let bot = crate::bots::default_bot(store.pool()).await.unwrap();
        spend(store.pool(), &bot.id, NOW, 10_000_000, 10_000_000).await;
        // No row at all.
        assert_eq!(
            limits(store.pool(), &bot.name).await.unwrap(),
            Limits::default()
        );
        assert!(check(store.pool(), &bot.name, NOW).await.is_ok());
        // A row of zeros is the same answer, and clearing the last cap removes it.
        set_limits(store.pool(), &bot.name, 1, 1).await.unwrap();
        assert!(check(store.pool(), &bot.name, NOW).await.is_err());
        set_limits(store.pool(), &bot.name, 0, 0).await.unwrap();
        assert_eq!(
            limits(store.pool(), &bot.name).await.unwrap(),
            Limits::default()
        );
        assert!(check(store.pool(), &bot.name, NOW).await.is_ok());
        // A negative cap is a mistake, not "below zero".
        let error = set_limits(store.pool(), &bot.name, -1, 0)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("below zero"), "{error}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_spend_is_counted_in_the_utc_day_and_month_it_started() {
        let store = store().await;
        let bot = crate::bots::default_bot(store.pool()).await.unwrap();
        // The second before this day and the first second of the previous month must not count.
        spend(store.pool(), &bot.id, day_start(NOW) - 1, 1_000, 0).await;
        spend(store.pool(), &bot.id, month_start(NOW) - 1, 1_000, 1_000).await;
        spend(store.pool(), &bot.id, NOW, 40, 7).await;
        assert_eq!(spent_today(store.pool(), &bot.name, NOW).await.unwrap(), 40);
        assert_eq!(
            spent_month(store.pool(), &bot.name, NOW).await.unwrap(),
            7,
            "the previous month's cost is outside this month's window"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_empty_scope_allows_every_project_and_a_scope_lists_only_its_own() {
        let store = store().await;
        let bot = crate::bots::default_bot(store.pool()).await.unwrap();
        let work = crate::projects::create(store.pool(), "Work").await.unwrap();
        let personal = crate::projects::create(store.pool(), "Personal")
            .await
            .unwrap();

        // No rows: every project, and no project at all.
        assert!(projects(store.pool(), &bot.name).await.unwrap().is_empty());
        assert!(
            permits_project(store.pool(), &bot.name, Some(&personal.name))
                .await
                .unwrap()
        );
        assert!(
            permits_project(store.pool(), &bot.name, None)
                .await
                .unwrap()
        );

        // A name is resolved to its id when the scope is written.
        set_projects(store.pool(), &bot.name, &[&work.name])
            .await
            .unwrap();
        assert_eq!(
            projects(store.pool(), &bot.name).await.unwrap(),
            vec!["Work".to_owned()]
        );
        assert!(
            permits_project(store.pool(), &bot.name, Some(&work.id))
                .await
                .unwrap()
        );
        assert!(
            permits_project(store.pool(), &bot.name, Some("Work"))
                .await
                .unwrap()
        );
        assert!(
            !permits_project(store.pool(), &bot.name, Some(&personal.name))
                .await
                .unwrap()
        );
        assert!(
            !permits_project(store.pool(), &bot.name, None)
                .await
                .unwrap(),
            "a narrowed bot with no project has not named one of its own"
        );

        // Emptying the list is the way back to every project.
        set_projects(store.pool(), &bot.name, &[]).await.unwrap();
        assert!(projects(store.pool(), &bot.name).await.unwrap().is_empty());
        assert!(
            permits_project(store.pool(), &bot.name, Some(&personal.name))
                .await
                .unwrap()
        );
        // A project that is not there is refused rather than stored.
        assert!(
            set_projects(store.pool(), &bot.name, &["Missing"])
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_squad_pool_stops_every_bot_and_tools_narrow_a_bot() {
        let store = store().await;
        let squad = crate::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        let bot = crate::bots::default_bot(store.pool()).await.unwrap();
        crate::membership::join(store.pool(), &squad, &bot.name)
            .await
            .unwrap();
        set_squad_limits(store.pool(), &squad, 100, 0)
            .await
            .unwrap();
        spend(store.pool(), &bot.id, NOW - 60, 100, 0).await;
        // A read of the pool's spend is the number its cap is compared with.
        assert_eq!(
            squad_spent_today(store.pool(), &squad, NOW).await.unwrap(),
            100
        );
        assert_eq!(
            squad_spent_month(store.pool(), &squad, NOW).await.unwrap(),
            0
        );
        let error = check(store.pool(), &bot.name, NOW).await.unwrap_err();
        assert!(
            error.message().contains("supervisor's pool"),
            "{}",
            error.message()
        );
        // The bot's own cap is absent, so the pool is the only thing that stopped it.
        assert_eq!(
            limits(store.pool(), &bot.name).await.unwrap(),
            Limits::default()
        );
        // Clearing the pool restores the bot.
        set_squad_limits(store.pool(), &squad, 0, 0).await.unwrap();
        assert!(check(store.pool(), &bot.name, NOW).await.is_ok());

        // A tool allowlist narrows what the bot may ask for, and empty means every tool.
        assert_eq!(
            tools(store.pool(), &bot.name).await.unwrap(),
            Vec::<String>::new()
        );
        assert!(
            permits_tool(store.pool(), &bot.name, "read_messages")
                .await
                .unwrap()
        );
        set_tools(store.pool(), &bot.name, &["read_messages", "board_list"])
            .await
            .unwrap();
        assert_eq!(
            tools(store.pool(), &bot.name).await.unwrap(),
            vec!["board_list".to_owned(), "read_messages".to_owned()]
        );
        assert!(
            permits_tool(store.pool(), &bot.name, "read_messages")
                .await
                .unwrap()
        );
        assert!(
            !permits_tool(store.pool(), &bot.name, "run_host")
                .await
                .unwrap()
        );
        set_tools(store.pool(), &bot.name, &[]).await.unwrap();
        assert!(
            permits_tool(store.pool(), &bot.name, "run_host")
                .await
                .unwrap()
        );
        store.close().await;
    }

    #[test]
    fn the_month_starts_on_the_first_second_of_its_first_day() {
        // 2026-12-03T12:00:00Z is inside December, which starts at 2026-12-01T00:00:00Z.
        assert_eq!(month_start(NOW), 1_796_083_200);
        assert_eq!(day_start(NOW), 1_796_083_200 + 2 * SECS_PER_DAY);
        // A leap February is why this uses a calendar and not a fixed month length.
        assert_eq!(month_start(1_709_164_800), 1_706_745_600); // 2024-02-29 -> 2024-02-01
    }
}
