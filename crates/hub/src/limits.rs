//! The budgets and narrowing permissions in the window (§7.15).
//!
//! `GET /window/limits` is what Settings → Budgets and permissions draws: each bot's
//! budget, project scope, tool allowlist, and what it has spent; each squad's pool and
//! what the squad has spent; and the catalogue's tool names for the picker. `POST` is
//! the one place a budget or a narrowing list moves.
//!
//! Both are loopback only, like the window's other surfaces, and both are audited: the
//! read is a `limits.read` row and each write reuses the command line's action names
//! (`bot.budget_changed`, `bot.scope_changed`, `bot.tools_changed`,
//! `squad.budget_changed`). The store validates every number and every name and its
//! sentence is the answer, so the window cannot store a limit the command line refuses.

use std::net::SocketAddr;

use aerie_core::AerieError;
use aerie_openai_api::ApiErrorCode;
use sqlx::AnyPool;

use crate::admin_api::Answer as HttpAnswer;

/// The path the Settings card reads and writes.
pub const PATH: &str = "/window/limits";

/// The sentence Settings shows under the controls.
const MEANING: &str = "Zero tokens or micro-units means no cap; an empty project or tool list allows \
                       every project or every tool the bot was offered.";

/// Answers one read or one change.
pub async fn answer(
    pool: &AnyPool,
    method: &str,
    headers: &[&str],
    body: &[u8],
    peer: SocketAddr,
) -> HttpAnswer {
    if !peer.ip().is_loopback() {
        return crate::collaboration::refusal(
            ApiErrorCode::PolicyDenied,
            "budgets and permissions are read and changed at the machine the hub runs on",
        );
    }
    match method {
        "GET" => read(pool).await,
        "POST" => change(pool, headers, body).await,
        other => crate::collaboration::refusal(
            ApiErrorCode::MethodNotAllowed,
            format!("use GET or POST for budgets and permissions, not {other}"),
        ),
    }
}

/// Reads every bot, every squad, and the catalogue, then records the read.
async fn read(pool: &AnyPool) -> HttpAnswer {
    match snapshot(pool).await {
        Ok(board) => {
            if let Ok(owner) = aerie_store::bootstrap::current_owner(pool).await {
                let _ = aerie_store::append_audit(
                    pool,
                    Some(&owner.user_id.to_string()),
                    None,
                    "limits.read",
                    &serde_json::json!({
                        "bots": board["bots"].as_array().map_or(0, Vec::len),
                        "squads": board["squads"].as_array().map_or(0, Vec::len),
                    }),
                )
                .await;
            }
            HttpAnswer {
                status: 200,
                body: board,
            }
        }
        Err(error) => crate::collaboration::store_refusal(&error),
    }
}

/// Applies one budget or narrowing change, audits it, and answers with the read.
async fn change(pool: &AnyPool, headers: &[&str], body: &[u8]) -> HttpAnswer {
    // A bearer credential is a bot, not the owner at the window (ADR 0032). A bot
    // does not get to raise its own cap or widen its own scope.
    if headers.iter().any(|line| {
        line.split_once(':')
            .is_some_and(|(name, _)| name.trim().eq_ignore_ascii_case("authorization"))
    }) {
        return crate::collaboration::refusal(
            ApiErrorCode::PolicyDenied,
            "budgets and permissions are changed by the owner at the window; an API key cannot change them",
        );
    }
    #[derive(serde::Deserialize)]
    struct Request {
        action: String,
        #[serde(default)]
        bot: String,
        #[serde(default)]
        squad: String,
        #[serde(default)]
        daily_tokens: i64,
        #[serde(default)]
        monthly_cost_micros: i64,
        #[serde(default)]
        projects: Vec<String>,
        #[serde(default)]
        tools: Vec<String>,
    }
    let Ok(request) = serde_json::from_slice::<Request>(body) else {
        return crate::collaboration::refusal(
            ApiErrorCode::InvalidRequest,
            "the body is not a limits change: it needs an action and the bot or squad it names",
        );
    };
    let Ok(owner) = aerie_store::bootstrap::current_owner(pool).await else {
        return crate::collaboration::refusal(
            ApiErrorCode::PolicyDenied,
            "this hub has no owner, so no one may change a budget or a permission",
        );
    };
    let actor = owner.user_id.to_string();
    let audit = match request.action.trim() {
        "bot-budget" => {
            match aerie_store::bot_limits::set_limits(
                pool,
                &request.bot,
                request.daily_tokens,
                request.monthly_cost_micros,
            )
            .await
            {
                Ok(limits) => (
                    "bot.budget_changed",
                    serde_json::json!({
                        "bot": request.bot,
                        "daily_tokens": limits.daily_tokens,
                        "monthly_cost_micros": limits.monthly_cost_micros,
                    }),
                ),
                Err(error) => return crate::collaboration::store_refusal(&error),
            }
        }
        "bot-projects" => {
            let refs: Vec<&str> = request.projects.iter().map(String::as_str).collect();
            if let Err(error) =
                aerie_store::bot_limits::set_projects(pool, &request.bot, &refs).await
            {
                return crate::collaboration::store_refusal(&error);
            }
            match aerie_store::bot_limits::projects(pool, &request.bot).await {
                Ok(projects) => (
                    "bot.scope_changed",
                    serde_json::json!({ "bot": request.bot, "projects": projects }),
                ),
                Err(error) => return crate::collaboration::store_refusal(&error),
            }
        }
        "bot-tools" => {
            let refs: Vec<&str> = request.tools.iter().map(String::as_str).collect();
            if let Err(error) = aerie_store::bot_limits::set_tools(pool, &request.bot, &refs).await
            {
                return crate::collaboration::store_refusal(&error);
            }
            match aerie_store::bot_limits::tools(pool, &request.bot).await {
                Ok(tools) => (
                    "bot.tools_changed",
                    serde_json::json!({ "bot": request.bot, "tools": tools }),
                ),
                Err(error) => return crate::collaboration::store_refusal(&error),
            }
        }
        "squad-budget" => {
            match aerie_store::bot_limits::set_squad_limits(
                pool,
                &request.squad,
                request.daily_tokens,
                request.monthly_cost_micros,
            )
            .await
            {
                Ok(limits) => (
                    "squad.budget_changed",
                    serde_json::json!({
                        "squad": request.squad,
                        "daily_tokens": limits.daily_tokens,
                        "monthly_cost_micros": limits.monthly_cost_micros,
                    }),
                ),
                Err(error) => return crate::collaboration::store_refusal(&error),
            }
        }
        other => {
            return crate::collaboration::refusal(
                ApiErrorCode::InvalidRequest,
                format!(
                    "{other:?} is not a limits change; use bot-budget, bot-projects, bot-tools, or \
                     squad-budget"
                ),
            );
        }
    };
    if let Err(error) = aerie_store::append_audit(pool, Some(&actor), None, audit.0, &audit.1).await
    {
        return crate::collaboration::store_refusal(&AerieError::Storage(format!(
            "the change was stored but its audit row was not: {error}"
        )));
    }
    read(pool).await
}

/// Builds the whole board from the store.
async fn snapshot(pool: &AnyPool) -> aerie_core::Result<serde_json::Value> {
    let now = aerie_core::now_unix();
    let mut bots = Vec::new();
    for bot in aerie_store::bots::list(pool).await? {
        let limits = aerie_store::bot_limits::limits(pool, &bot.id).await?;
        let spent_today = aerie_store::bot_limits::spent_today(pool, &bot.id, now).await?;
        let spent_month = aerie_store::bot_limits::spent_month(pool, &bot.id, now).await?;
        let projects = aerie_store::bot_limits::projects(pool, &bot.id).await?;
        let tools = aerie_store::bot_limits::tools(pool, &bot.id).await?;
        bots.push(serde_json::json!({
            "id": bot.id,
            "name": bot.name,
            "squad": bot.squad,
            "daily_tokens": limits.daily_tokens,
            "monthly_cost_micros": limits.monthly_cost_micros,
            "spent_today_tokens": spent_today,
            "spent_month_micros": spent_month,
            "projects": projects,
            "tools": tools,
        }));
    }
    let mut squads = Vec::new();
    for squad in aerie_store::squads::every(pool).await? {
        let limits = aerie_store::bot_limits::squad_limits(pool, &squad.id).await?;
        let spent_today = aerie_store::bot_limits::squad_spent_today(pool, &squad.id, now).await?;
        let spent_month = aerie_store::bot_limits::squad_spent_month(pool, &squad.id, now).await?;
        squads.push(serde_json::json!({
            "id": squad.id,
            "name": squad.name,
            "daily_tokens": limits.daily_tokens,
            "monthly_cost_micros": limits.monthly_cost_micros,
            "spent_today_tokens": spent_today,
            "spent_month_micros": spent_month,
        }));
    }
    let mut tools: Vec<String> = crate::tools::catalogue_with_plugins(pool)
        .await
        .into_iter()
        .map(|tool| tool.name)
        .collect();
    tools.sort();
    Ok(serde_json::json!({
        "bots": bots,
        "squads": squads,
        "tools": tools,
        "meaning": MEANING,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    fn loopback() -> SocketAddr {
        "127.0.0.1:41235".parse().unwrap()
    }

    fn elsewhere() -> SocketAddr {
        "192.0.2.10:41235".parse().unwrap()
    }

    async fn reply(pool: &AnyPool, method: &str, body: &[u8], peer: SocketAddr) -> HttpAnswer {
        super::answer(pool, method, &[], body, peer).await
    }

    /// A store with an owner, a bot, and a squad the bot belongs to.
    async fn fixture() -> (Store, String) {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let bot = aerie_store::bots::default_bot(store.pool()).await.unwrap();
        let squad = aerie_store::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        aerie_store::membership::join(store.pool(), &squad, &bot.name)
            .await
            .unwrap();
        let _ = aerie_store::projects::create(store.pool(), "Work")
            .await
            .unwrap();
        (store, bot.name)
    }

    #[tokio::test]
    async fn the_route_is_loopback_only() {
        let (store, _) = fixture().await;
        let answer = reply(store.pool(), "GET", b"", elsewhere()).await;
        assert_eq!(answer.status, 403);
        assert!(
            answer.body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("machine the hub runs on"),
            "{}",
            answer.body
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_read_holds_every_bot_the_squad_and_the_catalogue() {
        let (store, bot) = fixture().await;
        let answer = reply(store.pool(), "GET", b"", loopback()).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        assert_eq!(answer.body["bots"][0]["name"], bot.as_str());
        assert_eq!(answer.body["bots"][0]["daily_tokens"], 0);
        assert!(!answer.body["bots"][0]["squad"].as_str().unwrap().is_empty());
        assert_eq!(answer.body["squads"][0]["name"], "alpha");
        assert!(
            answer.body["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool == "run")
        );
        assert!(
            answer.body["meaning"]
                .as_str()
                .unwrap()
                .contains("Zero tokens or micro-units means no cap")
        );
        store.close().await;
    }

    #[tokio::test]
    async fn every_write_is_stored_audited_and_reflected_in_the_answer() {
        let (store, bot) = fixture().await;
        let change = serde_json::json!({
            "action": "bot-budget",
            "bot": bot,
            "daily_tokens": 100,
            "monthly_cost_micros": 50,
        });
        let answer = reply(
            store.pool(),
            "POST",
            serde_json::to_vec(&change).unwrap().as_slice(),
            loopback(),
        )
        .await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        assert_eq!(answer.body["bots"][0]["daily_tokens"], 100);
        assert_eq!(answer.body["bots"][0]["monthly_cost_micros"], 50);

        let change = serde_json::json!({
            "action": "bot-projects",
            "bot": bot,
            "projects": ["Work"],
        });
        let answer = reply(
            store.pool(),
            "POST",
            serde_json::to_vec(&change).unwrap().as_slice(),
            loopback(),
        )
        .await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        assert_eq!(answer.body["bots"][0]["projects"][0], "Work");

        let change = serde_json::json!({
            "action": "bot-tools",
            "bot": bot,
            "tools": ["read_messages", "board_list"],
        });
        let answer = reply(
            store.pool(),
            "POST",
            serde_json::to_vec(&change).unwrap().as_slice(),
            loopback(),
        )
        .await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        assert_eq!(answer.body["bots"][0]["tools"][0], "board_list");

        let change = serde_json::json!({
            "action": "squad-budget",
            "squad": "alpha",
            "daily_tokens": 800,
            "monthly_cost_micros": 200,
        });
        let answer = reply(
            store.pool(),
            "POST",
            serde_json::to_vec(&change).unwrap().as_slice(),
            loopback(),
        )
        .await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        assert_eq!(answer.body["squads"][0]["daily_tokens"], 800);

        let actions: Vec<String> =
            sqlx::query_scalar("SELECT action FROM audit_events ORDER BY ts, id")
                .fetch_all(store.pool())
                .await
                .unwrap();
        for expected in [
            "bot.budget_changed",
            "bot.scope_changed",
            "bot.tools_changed",
            "squad.budget_changed",
        ] {
            assert!(
                actions.iter().any(|action| action == expected),
                "{expected} is missing from {actions:?}"
            );
        }
        store.close().await;
    }

    #[tokio::test]
    async fn a_refusal_is_the_stores_sentence_and_writes_nothing() {
        let (store, bot) = fixture().await;
        let change = serde_json::json!({
            "action": "bot-budget",
            "bot": bot,
            "daily_tokens": -1,
            "monthly_cost_micros": 0,
        });
        let answer = reply(
            store.pool(),
            "POST",
            serde_json::to_vec(&change).unwrap().as_slice(),
            loopback(),
        )
        .await;
        assert_eq!(answer.status, 400);
        assert!(
            answer.body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("below zero"),
            "{}",
            answer.body
        );
        // A project the store does not have is refused, not stored.
        let change = serde_json::json!({
            "action": "bot-projects",
            "bot": bot,
            "projects": ["Missing"],
        });
        let answer = reply(
            store.pool(),
            "POST",
            serde_json::to_vec(&change).unwrap().as_slice(),
            loopback(),
        )
        .await;
        assert_eq!(answer.status, 404);
        assert!(
            answer.body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("no project called")
        );
        store.close().await;
    }
}
