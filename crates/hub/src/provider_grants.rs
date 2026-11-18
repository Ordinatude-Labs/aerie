//! Provider grants, as the window reads and changes them.
//!
//! §7.45.7 is the design: sharing a provider grants use of it, never a copy of the key. The store
//! already holds the grant and the router already asks [`aerie_store::grants::permits`] before a
//! call; this route is the surface a person uses to make, see, and revoke one. Until it existed, a
//! grant could only be made with `aerie-hub provider grant`, which is not a screen anybody keeps
//! open.
//!
//! Everything here is loopback, like the provider page it belongs to: the grantor is the owner at
//! the machine the hub runs on, and a bearer credential is refused because a bot may not grant
//! itself another person's provider.
//!
//! The answer never contains a credential, a sealed value, or a provider response body: a grant is
//! a permission, and the key behind it stays where it was sealed.

use std::net::SocketAddr;

use aerie_core::AerieError;
use aerie_openai_api::{ApiError, ApiErrorCode};
use aerie_store::grants::{Caps, Grantee, NewGrant, Purpose};
use sqlx::AnyPool;

use crate::admin_api::Answer;

/// The path that reads and changes provider grants.
pub const PATH: &str = "/providers/grants";

/// The path that reads and changes grants shared with paired installations (ADR 0050).
pub const PEER_PATH: &str = "/providers/peer-grants";

/// The shortest and longest lifetime the window may ask for, in days.
const MIN_DAYS: i64 = 1;
/// A grant nobody revisits is the thing the store refuses; this is the window's own ceiling so a
/// mistyped year does not become a century.
const MAX_DAYS: i64 = 3650;

/// Answers a read or a change.
///
/// # Errors
///
/// Refusals are [`Answer`] values rather than Rust errors: the caller writes one HTTP response
/// either way.
pub async fn answer(pool: &AnyPool, method: &str, body: &[u8], peer: SocketAddr) -> Answer {
    let owner = match owner_for(pool, peer, "provider grants").await {
        Ok(owner) => owner,
        Err(answer) => return answer,
    };
    match method {
        "GET" => match board(pool, &owner).await {
            Ok(answer) => answer,
            Err(error) => store_refusal(&error),
        },
        "POST" => match change(pool, &owner, body).await {
            Ok(answer) => answer,
            Err(error) => store_refusal(&error),
        },
        other => refusal(
            ApiErrorCode::MethodNotAllowed,
            format!("use GET or POST for provider grants, not {other}"),
        ),
    }
}

/// Answers a peer-grant read or change.
///
/// The token a mint returns is the one value in this module that is a credential; it is in the
/// answer exactly once, and the listing shape has no field for it.
pub async fn peer_answer(pool: &AnyPool, method: &str, body: &[u8], peer: SocketAddr) -> Answer {
    let owner = match owner_for(pool, peer, "peer grants").await {
        Ok(owner) => owner,
        Err(answer) => return answer,
    };
    match method {
        "GET" => match peer_board(pool, &owner, None).await {
            Ok(answer) => answer,
            Err(error) => store_refusal(&error),
        },
        "POST" => match peer_change(pool, &owner, body).await {
            Ok(answer) => answer,
            Err(error) => store_refusal(&error),
        },
        other => refusal(
            ApiErrorCode::MethodNotAllowed,
            format!("use GET or POST for peer grants, not {other}"),
        ),
    }
}

/// The owner a grant route acts as, or the refusal it earned.
async fn owner_for(
    pool: &AnyPool,
    peer: SocketAddr,
    what: &str,
) -> std::result::Result<String, Answer> {
    if !peer.ip().is_loopback() {
        return Err(refusal(
            ApiErrorCode::PolicyDenied,
            format!("{what} are read and changed at the machine the hub runs on"),
        ));
    }
    match aerie_store::bootstrap::current_owner(pool).await {
        Ok(owner) => Ok(owner.user_id.to_string()),
        Err(error) => {
            tracing::warn!(%error, "a grant route has no owner");
            Err(refusal(ApiErrorCode::NotFound, "this hub has no owner yet"))
        }
    }
}

/// One requested peer-grant change.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct PeerChange {
    /// `mint` or `revoke`.
    action: String,
    /// The paired peer, by identifier or signing-key fingerprint.
    peer: String,
    /// The provider's name.
    provider: String,
    /// The models it allows.
    models: Vec<String>,
    /// The purposes it allows; empty allows every purpose.
    purposes: Vec<String>,
    /// Tokens per UTC day.
    tokens_per_day: Option<i64>,
    /// Tokens per month.
    tokens_per_month: Option<i64>,
    /// Micro-dollars per month.
    micros_per_month: Option<i64>,
    /// The lifetime in days.
    days: Option<i64>,
    /// The grant a revoke names.
    grant: String,
}

async fn peer_change(pool: &AnyPool, owner: &str, body: &[u8]) -> aerie_core::Result<Answer> {
    let Ok(request) = serde_json::from_slice::<PeerChange>(body) else {
        return Ok(refusal(
            ApiErrorCode::InvalidRequest,
            "the body is not a peer-grant change",
        ));
    };
    match request.action.as_str() {
        "mint" => {
            let peer = resolve_peer(pool, request.peer.trim()).await?;
            let purposes: Option<Vec<Purpose>> = request
                .purposes
                .iter()
                .map(|purpose| Purpose::parse(purpose.trim()))
                .collect();
            let purposes = purposes.ok_or_else(|| {
                AerieError::Invalid(
                    "a purpose is verification, cheap-subtask, summarization, or general"
                        .to_owned(),
                )
            })?;
            let days = request.days.unwrap_or(30).clamp(MIN_DAYS, MAX_DAYS);
            let (id, token) = aerie_store::peer_grants::mint(
                pool,
                &aerie_store::peer_grants::NewGrant {
                    grantor: owner,
                    peer_hub_id: &peer.id,
                    peer_fingerprint: &peer.fingerprint,
                    peer_member: "",
                    provider_name: request.provider.trim(),
                    models: &request.models,
                    purposes: &purposes,
                    caps: Caps {
                        tokens_per_day: positive(request.tokens_per_day),
                        tokens_per_month: positive(request.tokens_per_month),
                        micros_per_month: positive(request.micros_per_month),
                    },
                    expires_at: aerie_core::now_unix() + days * 86_400,
                },
            )
            .await?;
            let _ = aerie_store::append_audit(
                pool,
                Some(owner),
                None,
                "provider.peer_granted",
                &serde_json::json!({
                    "grant": id,
                    "peer": peer.id,
                    "fingerprint": peer.fingerprint,
                    "provider": request.provider.trim(),
                    "models": request.models,
                    "days": days,
                }),
            )
            .await;
            return peer_board(pool, owner, Some(token)).await;
        }
        "revoke" => {
            let grant = request.grant.trim();
            if grant.is_empty() {
                return Ok(refusal(
                    ApiErrorCode::InvalidRequest,
                    "a revocation names the peer grant it takes back",
                ));
            }
            aerie_store::peer_grants::revoke(pool, owner, grant).await?;
            let _ = aerie_store::append_audit(
                pool,
                Some(owner),
                None,
                "provider.peer_grant.revoked",
                &serde_json::json!({ "grant": grant }),
            )
            .await;
            return peer_board(pool, owner, None).await;
        }
        other => Ok(refusal(
            ApiErrorCode::InvalidRequest,
            format!("the peer-grant action {other:?} is not mint or revoke"),
        )),
    }
}

/// The owner's providers by identifier, and the enabled names a form can offer.
async fn provider_names(
    pool: &AnyPool,
    owner: &str,
) -> aerie_core::Result<(std::collections::BTreeMap<String, String>, Vec<String>)> {
    let providers = aerie_store::providers::list(pool, Some(owner)).await?;
    let names = providers
        .iter()
        .map(|provider| (provider.id.clone(), provider.name.clone()))
        .collect();
    let options = providers
        .iter()
        .filter(|provider| provider.enabled)
        .map(|provider| provider.name.clone())
        .collect();
    Ok((names, options))
}

/// Reads the owner's peer grants; a token is present only in a mint's answer.
async fn peer_board(
    pool: &AnyPool,
    owner: &str,
    token: Option<String>,
) -> aerie_core::Result<Answer> {
    let (names, providers) = provider_names(pool, owner).await?;
    let now = aerie_core::now_unix();
    let grants = aerie_store::peer_grants::granted(pool, owner).await?;
    let rows: Vec<serde_json::Value> = grants
        .iter()
        .map(|grant| {
            serde_json::json!({
                "id": grant.id,
                "peer_hub_id": grant.peer_hub_id,
                "fingerprint": grant.peer_fingerprint,
                "provider": names.get(&grant.provider_id).map(String::as_str).unwrap_or(""),
                "models": grant.models,
                "purposes": grant.purposes,
                "tokens_per_day": grant.caps.tokens_per_day,
                "tokens_per_month": grant.caps.tokens_per_month,
                "micros_per_month": grant.caps.micros_per_month,
                "expires_at": grant.expires_at,
                "revoked": grant.revoked,
                "expired": grant.expires_at <= now,
            })
        })
        .collect();
    let mut body = serde_json::json!({
        "grants": rows,
        "providers": providers,
    });
    if let Some(token) = token {
        body["token"] = serde_json::Value::String(token);
    }
    Ok(Answer { status: 200, body })
}

/// Resolves a paired peer by identifier or fingerprint.
async fn resolve_peer(
    pool: &AnyPool,
    peer_or_fingerprint: &str,
) -> aerie_core::Result<aerie_store::federation::Peer> {
    if peer_or_fingerprint.is_empty() {
        return Err(AerieError::Invalid(
            "a peer grant names the installation it was paired with".to_owned(),
        ));
    }
    if let Ok(peer) = aerie_store::federation::peer(pool, peer_or_fingerprint).await {
        return Ok(peer);
    }
    aerie_store::federation::peer_by_fingerprint(pool, peer_or_fingerprint).await
}

/// One requested change.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct Change {
    /// `grant` or `revoke`.
    action: String,
    /// The provider's name.
    provider: String,
    /// `team` or `member`.
    grantee_kind: String,
    /// The team's name or the member's username.
    grantee: String,
    /// The models the grant allows.
    models: Vec<String>,
    /// The purposes it allows; empty allows every purpose.
    purposes: Vec<String>,
    /// Tokens per UTC day; `None` or zero means no daily cap.
    tokens_per_day: Option<i64>,
    /// Tokens per month; `None` or zero means no monthly token cap.
    tokens_per_month: Option<i64>,
    /// Micro-dollars per month; `None` or zero means no cost cap.
    micros_per_month: Option<i64>,
    /// The lifetime in days.
    days: Option<i64>,
    /// The grant a revoke names.
    grant: String,
}

/// Applies one change and answers with the board as it now stands.
async fn change(pool: &AnyPool, owner: &str, body: &[u8]) -> aerie_core::Result<Answer> {
    let Ok(request) = serde_json::from_slice::<Change>(body) else {
        return Ok(refusal(
            ApiErrorCode::InvalidRequest,
            "the body is not a provider-grant change",
        ));
    };
    match request.action.as_str() {
        "grant" => {
            let id = grant(pool, owner, &request).await?;
            let _ = aerie_store::append_audit(
                pool,
                Some(owner),
                None,
                "provider.granted",
                &serde_json::json!({
                    "grant": id,
                    "provider": request.provider.trim(),
                    "grantee_kind": request.grantee_kind.trim(),
                    "grantee": request.grantee.trim(),
                    "models": request.models,
                    "purposes": request.purposes,
                    "days": request.days.unwrap_or(30),
                }),
            )
            .await;
        }
        "revoke" => {
            let grant = request.grant.trim();
            if grant.is_empty() {
                return Ok(refusal(
                    ApiErrorCode::InvalidRequest,
                    "a revocation names the grant it takes back",
                ));
            }
            aerie_store::grants::revoke(pool, owner, grant).await?;
            let _ = aerie_store::append_audit(
                pool,
                Some(owner),
                None,
                "provider.grant.revoked",
                &serde_json::json!({ "grant": grant }),
            )
            .await;
        }
        other => {
            return Ok(refusal(
                ApiErrorCode::InvalidRequest,
                format!("the provider-grant action {other:?} is not grant or revoke"),
            ));
        }
    }
    board(pool, owner).await
}

/// Adds one grant from the window's form.
async fn grant(pool: &AnyPool, owner: &str, request: &Change) -> aerie_core::Result<String> {
    let provider = request.provider.trim();
    if provider.is_empty() {
        return Err(AerieError::Invalid(
            "a grant names the provider it shares".to_owned(),
        ));
    }
    let grantee = request.grantee.trim();
    if grantee.is_empty() {
        return Err(AerieError::Invalid(
            "a grant names the team or member it is for".to_owned(),
        ));
    }
    // The bounds are checked before the names are resolved, so an uncapped grant is refused for
    // being uncapped rather than for a team that was going to be created next.
    if request.models.is_empty() {
        return Err(AerieError::Invalid(
            "a grant names at least one model".to_owned(),
        ));
    }
    if positive(request.tokens_per_day).is_none()
        && positive(request.tokens_per_month).is_none()
        && positive(request.micros_per_month).is_none()
    {
        return Err(AerieError::Invalid(
            "a grant needs at least one cap; an uncapped grant is a decision nobody revisits"
                .to_owned(),
        ));
    }
    let grantee = match request.grantee_kind.trim() {
        "team" => Grantee::Team(&aerie_store::teams::resolve(pool, grantee).await?),
        "member" => Grantee::Member(&active_member(pool, grantee).await?),
        other => {
            return Err(AerieError::Invalid(format!(
                "the grantee kind {other:?} is not team or member"
            )));
        }
    };
    let mut purposes = Vec::with_capacity(request.purposes.len());
    for purpose in &request.purposes {
        let purpose = purpose.trim();
        if purpose.is_empty() {
            continue;
        }
        purposes.push(Purpose::parse(purpose).ok_or_else(|| {
            AerieError::Invalid(format!(
                "{purpose:?} is not a purpose; use verification, cheap-subtask, summarization, or \
                 general"
            ))
        })?);
    }
    let caps = Caps {
        tokens_per_day: positive(request.tokens_per_day),
        tokens_per_month: positive(request.tokens_per_month),
        micros_per_month: positive(request.micros_per_month),
    };
    let days = request.days.unwrap_or(30).clamp(MIN_DAYS, MAX_DAYS);
    let expires_at = aerie_core::now_unix() + days * 86_400;
    aerie_store::grants::grant(
        pool,
        &NewGrant {
            grantor: owner,
            provider_name: provider,
            grantee,
            models: &request.models,
            purposes: &purposes,
            caps,
            expires_at,
        },
    )
    .await
}

/// Turns a form field into a cap: zero and absent both mean "no cap of this kind".
fn positive(value: Option<i64>) -> Option<i64> {
    value.filter(|value| *value > 0)
}

/// Resolves an active member by identifier or username.
async fn active_member(pool: &AnyPool, name_or_id: &str) -> aerie_core::Result<String> {
    let found: Option<String> = sqlx::query_scalar(
        "SELECT m.id FROM team_members m JOIN users u ON u.id = m.user_id \
         WHERE m.status = 'active' AND (m.id = $1 OR u.username = $1) \
         ORDER BY m.joined_at LIMIT 1",
    )
    .bind(name_or_id)
    .fetch_optional(pool)
    .await?;
    found.ok_or_else(|| {
        AerieError::Invalid(format!(
            "{name_or_id:?} is not an active member of any team"
        ))
    })
}

/// Reads the owner's grants, the providers they can share, and the people they can share with.
async fn board(pool: &AnyPool, owner: &str) -> aerie_core::Result<Answer> {
    let day = crate::cli::utc_day(aerie_core::now_unix());
    let now = aerie_core::now_unix();
    let (names, providers) = provider_names(pool, owner).await?;
    let grants = aerie_store::grants::granted(pool, owner).await?;
    let mut rows = Vec::with_capacity(grants.len());
    for grant in &grants {
        let usage = aerie_store::grants::usage(pool, &grant.id, &day).await?;
        let (grantee_kind, grantee) = grantee_name(pool, grant).await?;
        rows.push(serde_json::json!({
            "id": grant.id,
            "provider": names.get(&grant.provider_id).map(String::as_str).unwrap_or(""),
            "grantee_kind": grantee_kind,
            "grantee": grantee,
            "models": grant.models,
            "purposes": grant.purposes,
            "tokens_per_day": grant.caps.tokens_per_day,
            "tokens_per_month": grant.caps.tokens_per_month,
            "micros_per_month": grant.caps.micros_per_month,
            "expires_at": grant.expires_at,
            "revoked": grant.revoked,
            "expired": grant.expires_at <= now,
            "usage": {
                "tokens_today": usage.tokens_today,
                "tokens_this_month": usage.tokens_this_month,
                "micros_this_month": usage.micros_this_month,
            },
        }));
    }
    let teams = aerie_store::teams::overview(pool).await?;
    let mut members: Vec<String> = Vec::new();
    let mut team_names: Vec<String> = Vec::new();
    for team in &teams {
        team_names.push(team.team.name.clone());
        for member in &team.members {
            if member.status != "active" {
                continue;
            }
            let name = aerie_store::users::get_by_id(pool, &member.user_id)
                .await
                .ok()
                .flatten()
                .map(|user| user.username);
            if let Some(name) = name.filter(|name| !members.contains(name)) {
                members.push(name);
            }
        }
    }
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "grants": rows,
            "providers": providers,
            "teams": team_names,
            "members": members,
        }),
    })
}

/// The name a grant is drawn with, and whether it is for a team or one person.
async fn grantee_name(
    pool: &AnyPool,
    grant: &aerie_store::grants::Grant,
) -> aerie_core::Result<(&'static str, String)> {
    if let Some(team) = grant.grantee_team_id.as_deref() {
        let name: Option<String> = sqlx::query_scalar("SELECT name FROM teams WHERE id = $1")
            .bind(team)
            .fetch_optional(pool)
            .await?;
        return Ok(("team", name.unwrap_or_else(|| team.to_owned())));
    }
    if let Some(member) = grant.grantee_member_id.as_deref() {
        let name: Option<String> = sqlx::query_scalar(
            "SELECT u.username FROM team_members m JOIN users u ON u.id = m.user_id \
             WHERE m.id = $1",
        )
        .bind(member)
        .fetch_optional(pool)
        .await?;
        return Ok(("member", name.unwrap_or_else(|| member.to_owned())));
    }
    Ok(("", String::new()))
}

/// Turns a storage or validation error into the API's error shape.
fn store_refusal(error: &AerieError) -> Answer {
    let code = match error.code() {
        "invalid" => ApiErrorCode::InvalidRequest,
        "policy_denied" => ApiErrorCode::PolicyDenied,
        "not_found" => ApiErrorCode::NotFound,
        _ => {
            tracing::error!(%error, "a provider-grant request failed");
            ApiErrorCode::Internal
        }
    };
    refusal(code, error.message())
}

/// Builds one refusal.
fn refusal(code: ApiErrorCode, message: impl Into<String>) -> Answer {
    let body = serde_json::to_value(ApiError::new(code, message))
        .unwrap_or_else(|_| serde_json::json!({"error": {"message": "the request failed"}}));
    Answer {
        status: code.http_status(),
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    fn loopback() -> SocketAddr {
        "127.0.0.1:41234".parse().unwrap()
    }

    async fn store_with_owner() -> (Store, String) {
        let store = Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        (store, owner.user_id.to_string())
    }

    async fn ask(store: &Store, method: &str, body: &[u8]) -> Answer {
        answer(store.pool(), method, body, loopback()).await
    }

    #[tokio::test]
    async fn a_grant_is_made_listed_with_usage_and_revoked() {
        let (store, owner) = store_with_owner().await;
        aerie_store::teams::create(store.pool(), "Lab", "lab", &owner)
            .await
            .unwrap();
        aerie_store::providers::add(
            store.pool(),
            Some(&owner),
            "local",
            aerie_store::providers::Kind::OpenAICompatible,
            "http://127.0.0.1:11434",
            "",
            &["qwen3-coder".to_owned()],
        )
        .await
        .unwrap();

        let created = ask(
            &store,
            "POST",
            br#"{"action":"grant","provider":"local","grantee_kind":"team","grantee":"Lab",
                 "models":["qwen3-coder"],"purposes":["verification"],
                 "tokens_per_day":1000,"days":30}"#,
        )
        .await;
        assert_eq!(created.status, 200, "{:?}", created.body);
        assert_eq!(created.body["grants"][0]["provider"], "local");
        assert_eq!(created.body["grants"][0]["grantee"], "Lab");
        assert_eq!(created.body["grants"][0]["grantee_kind"], "team");
        assert_eq!(created.body["grants"][0]["models"][0], "qwen3-coder");
        assert_eq!(created.body["grants"][0]["usage"]["tokens_today"], 0);
        assert_eq!(created.body["providers"][0], "local");
        assert_eq!(created.body["teams"][0], "Lab");
        let id = created.body["grants"][0]["id"].as_str().unwrap().to_owned();

        let read = ask(&store, "GET", b"").await;
        assert_eq!(read.status, 200, "{:?}", read.body);
        assert_eq!(read.body["grants"].as_array().unwrap().len(), 1);

        let revoked = ask(
            &store,
            "POST",
            format!(r#"{{"action":"revoke","grant":"{id}"}}"#).as_bytes(),
        )
        .await;
        assert_eq!(revoked.status, 200, "{:?}", revoked.body);
        assert_eq!(revoked.body["grants"][0]["revoked"], true);
        store.close().await;
    }

    #[tokio::test]
    async fn an_uncapped_or_unknown_request_is_refused_without_writing() {
        let (store, owner) = store_with_owner().await;
        aerie_store::providers::add(
            store.pool(),
            Some(&owner),
            "local",
            aerie_store::providers::Kind::OpenAICompatible,
            "http://127.0.0.1:11434",
            "",
            &["small".to_owned()],
        )
        .await
        .unwrap();
        aerie_store::teams::create(store.pool(), "Lab", "lab", &owner)
            .await
            .unwrap();
        let uncapped = ask(
            &store,
            "POST",
            br#"{"action":"grant","provider":"local","grantee_kind":"team","grantee":"Lab",
                 "models":["small"]}"#,
        )
        .await;
        assert_eq!(uncapped.status, 400);
        let unknown_purpose = ask(
            &store,
            "POST",
            br#"{"action":"grant","provider":"local","grantee_kind":"team","grantee":"Lab",
                 "models":["small"],"purposes":["chat"],"tokens_per_day":10}"#,
        )
        .await;
        assert_eq!(unknown_purpose.status, 400);
        let model = ask(
            &store,
            "POST",
            br#"{"action":"grant","provider":"local","grantee_kind":"team","grantee":"Lab",
                 "models":["large"],"tokens_per_day":10}"#,
        )
        .await;
        assert_eq!(model.status, 400);
        let read = ask(&store, "GET", b"").await;
        assert_eq!(read.body["grants"].as_array().unwrap().len(), 0);
        store.close().await;
    }

    #[tokio::test]
    async fn a_remote_peer_cannot_read_or_change() {
        let (store, _owner) = store_with_owner().await;
        let remote: SocketAddr = "192.0.2.9:4000".parse().unwrap();
        let read = answer(store.pool(), "GET", b"", remote).await;
        assert_eq!(read.status, 403);
        let write = answer(store.pool(), "POST", b"{}", remote).await;
        assert_eq!(write.status, 403);
        store.close().await;
    }
}
