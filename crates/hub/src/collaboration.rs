//! Access requests, as the window reads and answers them (§7.45.8).
//!
//! A request is made by the account that needs something and answered by the account that has it.
//! This route is loopback, like the window's other surfaces: on a shared hub the window signs in as
//! the owner, so the owner is the one who sees requests made to them and who can answer. A
//! requester names themselves when their own agent calls the route on the same machine; in the
//! federated model the same request arrives as a signed message instead, and the store is unchanged.
//!
//! No answer carries a secret, a provider credential, or a response body. A provider allowance
//! creates a bounded provider grant, which is the permission the router already checks.

use std::net::SocketAddr;

use aerie_core::AerieError;
use aerie_openai_api::{ApiError, ApiErrorCode};
use aerie_store::collaboration::{Answer, Decision, Kind, NewRequest, REQUEST_TTL_SECS};
use aerie_store::grants::{Caps, Purpose};
use sqlx::AnyPool;

use crate::admin_api::Answer as HttpAnswer;

/// The path that reads and answers access requests.
pub const PATH: &str = "/collaboration/requests";

/// The path that asks a paired installation for a provider, and lists the tokens this hub holds.
pub const PEER_PATH: &str = "/collaboration/peer-requests";

/// How many requests one read returns.
const LIST_LIMIT: i64 = 50;

/// Resolves a paired peer by identifier or signing-key fingerprint.
async fn resolve_peer(
    pool: &AnyPool,
    peer_or_fingerprint: &str,
) -> aerie_core::Result<aerie_store::federation::Peer> {
    if peer_or_fingerprint.is_empty() {
        return Err(AerieError::Invalid(
            "an ask names the installation it asks".to_owned(),
        ));
    }
    if let Ok(peer) = aerie_store::federation::peer(pool, peer_or_fingerprint).await {
        return Ok(peer);
    }
    aerie_store::federation::peer_by_fingerprint(pool, peer_or_fingerprint).await
}

/// Answers a peer-request read or one ask.
///
/// A read lists the tokens this hub holds for paired installations, never a sealed value. An ask
/// signs one `access.request` with this hub's key and sends it to the peer named by fingerprint; the
/// peer's decision comes back later on `/federation/message` and stores the token.
pub async fn peer_answer(
    pool: &AnyPool,
    method: &str,
    body: &[u8],
    peer: SocketAddr,
    data_dir: Option<&std::path::Path>,
) -> HttpAnswer {
    if !peer.ip().is_loopback() {
        return refusal(
            ApiErrorCode::PolicyDenied,
            "a peer request is made from the machine the hub runs on",
        );
    }
    let owner = match aerie_store::bootstrap::current_owner(pool).await {
        Ok(owner) => owner.user_id.to_string(),
        Err(error) => {
            tracing::warn!(%error, "the peer-request route has no owner");
            return refusal(ApiErrorCode::NotFound, "this hub has no owner yet");
        }
    };
    match method {
        "GET" => match aerie_store::peer_tokens::active(pool, aerie_core::now_unix()).await {
            Ok(tokens) => HttpAnswer {
                status: 200,
                body: serde_json::json!({
                    "tokens": tokens.iter().map(|token| serde_json::json!({
                        "provider": token.provider,
                        "models": token.models,
                        "purposes": token.purposes,
                        "expires_at": token.expires_at,
                        "peer": token.peer_fingerprint,
                        "grant": token.grant_id,
                    })).collect::<Vec<_>>(),
                    // The peers a window can offer as the one to ask, so a fingerprint is
                    // chosen rather than typed from memory.
                    "peers": peers_json(pool).await.unwrap_or_default(),
                }),
            },
            Err(error) => store_refusal(&error),
        },
        "POST" => match ask_peer(pool, &owner, body, data_dir).await {
            Ok(answer) => answer,
            Err(error) => store_refusal(&error),
        },
        other => refusal(
            ApiErrorCode::MethodNotAllowed,
            format!("use GET or POST for peer requests, not {other}"),
        ),
    }
}

/// The paired peers a window may choose from, in identifier order.
async fn peers_json(pool: &AnyPool) -> aerie_core::Result<Vec<serde_json::Value>> {
    Ok(aerie_store::federation::paired(pool)
        .await?
        .iter()
        .map(|peer| {
            serde_json::json!({
                "id": peer.id,
                "fingerprint": peer.fingerprint,
                "endpoint": peer.endpoint,
            })
        })
        .collect())
}

/// Sends one signed access request to a paired installation.
pub(crate) async fn ask_peer(
    pool: &AnyPool,
    owner: &str,
    body: &[u8],
    data_dir: Option<&std::path::Path>,
) -> aerie_core::Result<HttpAnswer> {
    #[derive(serde::Deserialize)]
    struct Ask {
        peer: String,
        provider: String,
        #[serde(default)]
        models: Vec<String>,
        #[serde(default)]
        purposes: Vec<String>,
        summary: String,
        reason: String,
        #[serde(default)]
        task: String,
        #[serde(default)]
        expires_in: Option<i64>,
    }
    let Ok(ask) = serde_json::from_slice::<Ask>(body) else {
        return Ok(refusal(
            ApiErrorCode::InvalidRequest,
            "the body is not an ask: it needs a peer, a provider, and the reason for them",
        ));
    };
    let peer = resolve_peer(pool, ask.peer.trim()).await?;
    let Some(data_dir) = data_dir else {
        return Ok(refusal(
            ApiErrorCode::NotFound,
            "this hub has no data directory, so it cannot sign the request",
        ));
    };
    let purposes: Option<Vec<aerie_store::grants::Purpose>> = ask
        .purposes
        .iter()
        .map(|purpose| aerie_store::grants::Purpose::parse(purpose.trim()))
        .collect();
    let purposes = purposes.ok_or_else(|| {
        AerieError::Invalid(
            "a purpose is verification, cheap-subtask, summarization, or general".to_owned(),
        )
    })?;
    let request = uuid::Uuid::new_v4().to_string();
    let expires_in = ask
        .expires_in
        .unwrap_or(aerie_store::collaboration::REQUEST_TTL_SECS)
        .clamp(60, 7 * 86_400);
    let envelope = serde_json::json!({
        "kind": "access.request",
        "request": {
            "id": request,
            "member": owner_name(pool, owner).await,
            "kind": "provider",
            "scope_type": "provider",
            "scope_id": ask.provider.trim(),
            "summary": ask.summary.trim(),
            "reason": ask.reason.trim(),
            "task": ask.task.trim(),
            "provider": ask.provider.trim(),
            "models": ask.models,
            "purposes": purposes.iter().map(|purpose| purpose.as_str()).collect::<Vec<_>>(),
            "expires_in": expires_in,
        }
    });
    let master = aerie_store::MasterKey::load_or_create(&data_dir.join("master.key"))?;
    let answer = crate::federation::send(pool, &master, &peer.id, &envelope.to_string()).await?;
    let _ = aerie_store::append_audit(
        pool,
        Some(owner),
        None,
        "collaboration.peer_asked",
        &serde_json::json!({
            "request": request,
            "peer": peer.id,
            "fingerprint": peer.fingerprint,
            "provider": ask.provider.trim(),
            "models": ask.models,
        }),
    )
    .await;
    Ok(HttpAnswer {
        status: 200,
        body: serde_json::json!({ "request": request, "answer": answer.body }),
    })
}

/// Answers a read or a change.
///
/// # Errors
///
/// Refusals are [`HttpAnswer`] values rather than Rust errors.
pub async fn answer(
    pool: &AnyPool,
    method: &str,
    body: &[u8],
    peer: SocketAddr,
    data_dir: Option<&std::path::Path>,
) -> HttpAnswer {
    if !peer.ip().is_loopback() {
        return refusal(
            ApiErrorCode::PolicyDenied,
            "access requests are read and answered at the machine the hub runs on",
        );
    }
    let owner = match aerie_store::bootstrap::current_owner(pool).await {
        Ok(owner) => owner.user_id.to_string(),
        Err(error) => {
            tracing::warn!(%error, "the collaboration route has no owner");
            return refusal(ApiErrorCode::NotFound, "this hub has no owner yet");
        }
    };
    match method {
        "GET" => board(pool, &owner).await,
        "POST" => match change(pool, &owner, body, data_dir).await {
            Ok(answer) => answer,
            Err(error) => store_refusal(&error),
        },
        other => refusal(
            ApiErrorCode::MethodNotAllowed,
            format!("use GET or POST for access requests, not {other}"),
        ),
    }
}

/// One requested change.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct Change {
    /// `request` or `answer`.
    action: String,
    /// The account asking, for an agent on this machine. The owner when empty.
    requester: String,
    /// The account asked.
    target: String,
    /// `provider`, `machine`, `project`, or `resource`.
    kind: String,
    /// The scope's type and identifier.
    scope_type: String,
    /// The scope's identifier.
    scope_id: String,
    /// One line naming what is needed.
    summary: String,
    /// Why it is needed.
    reason: String,
    /// The task or conversation it belongs to.
    task: String,
    /// The provider's name, for a provider request.
    provider: String,
    /// The models asked for.
    models: Vec<String>,
    /// The purposes asked for.
    purposes: Vec<String>,
    /// The request an answer names.
    request: String,
    /// `allow-once`, `allow-task`, `allow-project`, `allow-standing`, `deny`, or `deny-always`.
    decision: String,
    /// Tokens per UTC day for the allowance.
    tokens_per_day: Option<i64>,
    /// Micro-dollars per month for the allowance.
    micros_per_month: Option<i64>,
    /// How many days a standing allowance lasts.
    days: Option<i64>,
}

/// Applies one change and answers with the board as it now stands.
async fn change(
    pool: &AnyPool,
    owner: &str,
    body: &[u8],
    data_dir: Option<&std::path::Path>,
) -> aerie_core::Result<HttpAnswer> {
    let Ok(request) = serde_json::from_slice::<Change>(body) else {
        return Ok(refusal(
            ApiErrorCode::InvalidRequest,
            "the body is not an access-request change",
        ));
    };
    match request.action.as_str() {
        "request" => {
            // The audit and the request name an account identifier; a body may name a
            // username because that is what a person and their agent know.
            let (requester, requester_name) = if request.requester.trim().is_empty() {
                (owner.to_owned(), owner_name(pool, owner).await)
            } else {
                let named = request.requester.trim();
                (account_id(pool, named).await?, named.to_owned())
            };
            let Some(kind) = Kind::parse(&request.kind) else {
                return Ok(refusal(
                    ApiErrorCode::InvalidRequest,
                    "a request kind is provider, machine, project, or resource",
                ));
            };
            let mut purposes = Vec::with_capacity(request.purposes.len());
            for purpose in &request.purposes {
                if purpose.trim().is_empty() {
                    continue;
                }
                purposes.push(Purpose::parse(purpose.trim()).ok_or_else(|| {
                    AerieError::Invalid(format!(
                        "{purpose:?} is not a purpose; use verification, cheap-subtask, \
                         summarization, or general"
                    ))
                })?);
            }
            let id = aerie_store::collaboration::request(
                pool,
                &NewRequest {
                    requester: &requester,
                    target: &request.target,
                    kind,
                    scope_type: &request.scope_type,
                    scope_id: &request.scope_id,
                    summary: &request.summary,
                    reason: &request.reason,
                    task: &request.task,
                    provider: Some(&request.provider),
                    models: &request.models,
                    purposes: &purposes,
                    expires_at: Some(aerie_core::now_unix() + REQUEST_TTL_SECS),
                },
            )
            .await?;
            let _ = aerie_store::append_audit(
                pool,
                Some(&requester),
                None,
                "collaboration.requested",
                &serde_json::json!({
                    "request": id,
                    "target": request.target.trim(),
                    "kind": request.kind.trim(),
                    "scope_type": request.scope_type.trim(),
                    "scope_id": request.scope_id.trim(),
                    "provider": request.provider.trim(),
                }),
            )
            .await;
            notify(
                pool,
                "collaboration.requested",
                &format!(
                    "{} asks for {}: {}",
                    requester_name,
                    request.kind.trim(),
                    request.summary.trim()
                ),
            )
            .await;
        }
        "answer" => {
            let Some(decision) = Decision::parse(&request.decision) else {
                return Ok(refusal(
                    ApiErrorCode::InvalidRequest,
                    "an answer is allow-once, allow-task, allow-project, allow-standing, deny, or \
                     deny-always",
                ));
            };
            let id = request.request.trim();
            if id.is_empty() {
                return Ok(refusal(
                    ApiErrorCode::InvalidRequest,
                    "an answer names the request it answers",
                ));
            }
            let caps = Caps {
                tokens_per_day: request.tokens_per_day.filter(|value| *value > 0),
                tokens_per_month: None,
                micros_per_month: request.micros_per_month.filter(|value| *value > 0),
            };
            let answer = Answer {
                decision,
                caps,
                days: request.days,
            };
            // A peer request is answered here and its decision is signed and sent back, because the
            // requester is not on this hub. The local table is tried only when the identifier is not
            // a peer's.
            let is_peer: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM peer_access_requests WHERE id = $1")
                    .bind(id)
                    .fetch_optional(pool)
                    .await?;
            if is_peer.is_some() {
                return answer_peer(pool, owner, id, &answer, data_dir).await;
            }
            aerie_store::collaboration::answer(pool, owner, id, &answer).await?;
            let _ = aerie_store::append_audit(
                pool,
                Some(owner),
                None,
                "collaboration.answered",
                &serde_json::json!({
                    "request": id,
                    "decision": decision.as_str(),
                    "tokens_per_day": caps.tokens_per_day,
                    "micros_per_month": caps.micros_per_month,
                    "days": request.days,
                }),
            )
            .await;
            notify(
                pool,
                "collaboration.answered",
                &format!("access request {id} was answered: {}", decision.as_str()),
            )
            .await;
        }
        other => {
            return Ok(refusal(
                ApiErrorCode::InvalidRequest,
                format!("the access-request action {other:?} is not request or answer"),
            ));
        }
    }
    Ok(board(pool, owner).await)
}

/// Asks the owner of a provider the router refused for access, once.
///
/// The routing gate already knows which providers another account owns and which models it
/// refused. This turns the first such refusal into a request and returns its identifier, so a
/// caller can tell the person that the work is waiting for an answer instead of failing with a
/// sentence nobody can act on. A request already open for the same provider is reused.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the routing or request read fails, and the same errors as
/// [`aerie_store::collaboration::request`] when the request cannot be written.
pub async fn request_missing_grant(
    pool: &AnyPool,
    requester: &str,
    purpose: Purpose,
) -> aerie_core::Result<Option<Asked>> {
    let day = crate::cli::utc_day(aerie_core::now_unix());
    let admitted = aerie_store::routing::admitted(pool, requester, purpose, &day).await?;
    for blocked in admitted.blocked {
        let Some(owner) = blocked
            .owner_user_id
            .as_deref()
            .filter(|owner| *owner != requester)
        else {
            continue;
        };
        if let Some(id) = aerie_store::collaboration::open_for(
            pool,
            requester,
            Kind::Provider,
            "provider",
            &blocked.provider_id,
        )
        .await?
        {
            return Ok(Some(Asked {
                request: id,
                target: owner_name(pool, owner).await,
                provider: blocked.provider,
                model: blocked.model,
            }));
        }
        let models = [blocked.model.clone()];
        let purposes = [purpose];
        let id = aerie_store::collaboration::request(
            pool,
            &NewRequest {
                requester,
                target: owner,
                kind: Kind::Provider,
                scope_type: "provider",
                scope_id: &blocked.provider_id,
                summary: &format!("{} on {}", blocked.model, blocked.provider),
                reason: "the router could not find a grant for this call",
                task: "",
                provider: Some(&blocked.provider),
                models: &models,
                purposes: &purposes,
                expires_at: None,
            },
        )
        .await?;
        let _ = aerie_store::append_audit(
            pool,
            Some(requester),
            None,
            "collaboration.requested",
            &serde_json::json!({
                "request": id,
                "target": owner,
                "kind": Kind::Provider.as_str(),
                "provider": blocked.provider,
                "model": blocked.model,
                "purpose": purpose.as_str(),
                "reason": blocked.reason,
                "by": "router",
            }),
        )
        .await;
        notify(
            pool,
            "collaboration.requested",
            &format!(
                "an agent asks for {} on {}: the router found no grant",
                blocked.model, blocked.provider
            ),
        )
        .await;
        return Ok(Some(Asked {
            request: id,
            target: owner_name(pool, owner).await,
            provider: blocked.provider,
            model: blocked.model,
        }));
    }
    Ok(None)
}

/// The request a paused turn waits on, as the reply names it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Asked {
    /// The request the owner answers.
    pub request: String,
    /// The account asked, by the name a person knows.
    pub target: String,
    /// The provider that was refused.
    pub provider: String,
    /// The model that was refused.
    pub model: String,
}

/// Reads the requests an account asked for or was asked.
async fn board(pool: &AnyPool, owner: &str) -> HttpAnswer {
    if let Err(error) = aerie_store::collaboration::expire(pool, aerie_core::now_unix()).await {
        tracing::warn!(%error, "access requests could not be expired");
    }
    let rows = match aerie_store::collaboration::recent_for(pool, owner, LIST_LIMIT).await {
        Ok(rows) => rows,
        Err(error) => return store_refusal(&error),
    };
    let now = aerie_core::now_unix();
    let requests: Vec<serde_json::Value> = rows
        .iter()
        .map(|request| {
            serde_json::json!({
                "id": request.id,
                "requester": request.requester,
                "target": request.target,
                "kind": request.kind,
                "scope_type": request.scope_type,
                "scope_id": request.scope_id,
                "summary": request.summary,
                "reason": request.reason,
                "task": request.task,
                "provider": request.provider,
                "models": &request.models,
                "purposes": &request.purposes,
                "state": request.state,
                "decision": request.decision,
                "decision_scope": request.decision_scope,
                "tokens_per_day": request.caps.tokens_per_day,
                "micros_per_month": request.caps.micros_per_month,
                "decision_expires_at": request.decision_expires_at,
                "grant_id": request.grant_id,
                "expires_at": request.expires_at,
                "created_at": request.created_at,
                "asked_of_me": request.target_user_id == owner,
                "expired": request.state == "expired" || request.expires_at <= now,
                "peer": false,
            })
        })
        .collect();
    let mut requests = requests;
    if let Err(error) = aerie_store::peer_requests::expire(pool, now).await {
        tracing::warn!(%error, "peer access requests could not be expired");
    }
    if let Ok(peers) = aerie_store::peer_requests::recent_for(pool, owner, LIST_LIMIT).await {
        for request in peers {
            let fingerprint: String = request.peer_fingerprint.chars().take(12).collect();
            requests.push(serde_json::json!({
                "id": request.id,
                "requester": format!("{} (peer {fingerprint})", request.peer_member),
                "target": owner_name(pool, owner).await,
                "kind": request.kind,
                "scope_type": request.scope_type,
                "scope_id": request.scope_id,
                "summary": request.summary,
                "reason": request.reason,
                "task": request.task,
                "provider": request.provider,
                "models": request.models,
                "purposes": request.purposes,
                "state": request.state,
                "decision": request.decision,
                "decision_scope": request.decision_scope,
                "tokens_per_day": request.caps.tokens_per_day,
                "micros_per_month": request.caps.micros_per_month,
                "decision_expires_at": request.decision_expires_at,
                "grant_id": request.grant_id,
                "expires_at": request.expires_at,
                "created_at": request.created_at,
                "asked_of_me": true,
                "expired": request.state == "expired" || request.expires_at <= now,
                "peer": true,
            }));
        }
    }
    HttpAnswer {
        status: 200,
        body: serde_json::json!({ "requests": requests }),
    }
}

/// Answers a peer request, sends the decision, and records whether it arrived.
async fn answer_peer(
    pool: &AnyPool,
    owner: &str,
    id: &str,
    answer: &Answer,
    data_dir: Option<&std::path::Path>,
) -> aerie_core::Result<HttpAnswer> {
    let decided = aerie_store::peer_requests::answer(pool, owner, id, answer).await?;
    let Some(data_dir) = data_dir else {
        return Ok(refusal(
            ApiErrorCode::NotFound,
            "this hub has no data directory, so it cannot sign the decision",
        ));
    };
    let master = aerie_store::MasterKey::load_or_create(&data_dir.join("master.key"))?;
    match crate::federation::send(
        pool,
        &master,
        &decided.peer_hub_id,
        &decided.body.to_string(),
    )
    .await
    {
        Ok(_) => {
            let _ = aerie_store::peer_requests::mark_delivered(pool, &decided.id).await;
            let _ = aerie_store::append_audit(
                pool,
                Some(owner),
                None,
                "collaboration.peer_answered",
                &serde_json::json!({
                    "request": decided.id,
                    "peer_request": decided.peer_request_id,
                    "decision": answer.decision.as_str(),
                }),
            )
            .await;
            Ok(board(pool, owner).await)
        }
        Err(error) => {
            let _ = aerie_store::append_audit(
                pool,
                Some(owner),
                None,
                "collaboration.peer_undelivered",
                &serde_json::json!({
                    "request": decided.id,
                    "peer_request": decided.peer_request_id,
                    "decision": answer.decision.as_str(),
                    "reason": error.message(),
                }),
            )
            .await;
            Ok(refusal(
                ApiErrorCode::Internal,
                format!("the decision could not be delivered: {}", error.message()),
            ))
        }
    }
}

/// Resolves an account by username or identifier.
async fn account_id(pool: &AnyPool, name_or_id: &str) -> aerie_core::Result<String> {
    if let Some(user) = aerie_store::users::get(pool, name_or_id).await? {
        return Ok(user.id);
    }
    if let Some(user) = aerie_store::users::get_by_id(pool, name_or_id).await? {
        return Ok(user.id);
    }
    Err(AerieError::NotFound(format!("account {name_or_id:?}")))
}

/// The username an identifier belongs to, or the identifier when the account is gone.
async fn owner_name(pool: &AnyPool, id: &str) -> String {
    aerie_store::users::get_by_id(pool, id)
        .await
        .ok()
        .flatten()
        .map(|user| user.username)
        .unwrap_or_else(|| id.to_owned())
}

/// Sends one notification to the window. A failure is logged: the request is stored either way.
async fn notify(pool: &AnyPool, event: &str, summary: &str) {
    let note = aerie_store::desktop_notifications::New {
        event,
        severity: "info",
        summary,
        ts: aerie_core::now_unix(),
        link: None,
        rule: None,
    };
    if let Err(error) = aerie_store::desktop_notifications::push(pool, &note).await {
        tracing::warn!(%error, %event, "cannot deliver an access-request notification");
    }
}

/// Turns a storage or validation error into the API's error shape.
pub(crate) fn store_refusal(error: &AerieError) -> HttpAnswer {
    let code = match error.code() {
        "invalid" => ApiErrorCode::InvalidRequest,
        "policy_denied" => ApiErrorCode::PolicyDenied,
        "not_found" => ApiErrorCode::NotFound,
        _ => {
            tracing::error!(%error, "an access-request change failed");
            ApiErrorCode::Internal
        }
    };
    refusal(code, error.message())
}

/// Builds one refusal.
pub(crate) fn refusal(code: ApiErrorCode, message: impl Into<String>) -> HttpAnswer {
    let body = serde_json::to_value(ApiError::new(code, message))
        .unwrap_or_else(|_| serde_json::json!({"error": {"message": "the request failed"}}));
    HttpAnswer {
        status: code.http_status(),
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    fn loopback() -> SocketAddr {
        "127.0.0.1:41235".parse().unwrap()
    }

    struct Fixture {
        store: Store,
    }

    async fn fixture() -> Fixture {
        let store = Store::open_memory().await.unwrap();
        let bootstrap =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        let owner = bootstrap.user_id.to_string();
        let member = aerie_store::users::create(
            store.pool(),
            "ada",
            "another long password",
            aerie_store::users::Role::Member,
        )
        .await
        .unwrap();
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &owner)
            .await
            .unwrap();
        aerie_store::teams::add_member(store.pool(), &team, &member.id, "active")
            .await
            .unwrap();
        aerie_store::providers::add(
            store.pool(),
            Some(&owner),
            "local",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            "http://127.0.0.1:11434",
            "",
            &["small".to_owned()],
        )
        .await
        .unwrap();
        Fixture { store }
    }

    async fn ask(store: &Store, method: &str, body: &str) -> HttpAnswer {
        answer(store.pool(), method, body.as_bytes(), loopback(), None).await
    }

    #[tokio::test]
    async fn an_ask_signs_a_request_to_the_named_peer_and_returns_its_answer() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let fixture = fixture().await;
        let owner = aerie_store::bootstrap::current_owner(fixture.store.pool())
            .await
            .unwrap()
            .user_id
            .to_string();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let captured = std::sync::Arc::new(tokio::sync::Mutex::new(Vec::<u8>::new()));
        let seen = std::sync::Arc::clone(&captured);
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let count = stream.read(&mut chunk).await.unwrap();
                if count == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..count]);
                if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buffer[..end]);
                    let length = head
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.trim()
                                .eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if buffer.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            *seen.lock().await = buffer.clone();
            let body = br#"{"ok":true,"request":"peer-req-1"}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                String::from_utf8_lossy(body)
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        });
        let team = aerie_store::teams::resolve(fixture.store.pool(), "lab")
            .await
            .unwrap();
        let signing = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let public = aerie_core::hash::hex_encode(signing.verifying_key().as_bytes());
        let peer = aerie_store::federation::pair(
            fixture.store.pool(),
            &team,
            &format!("http://{address}"),
            &public,
            &owner,
        )
        .await
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        aerie_store::MasterKey::load_or_create(&dir.path().join("master.key")).unwrap();
        let body = serde_json::json!({
            "peer": peer.fingerprint,
            "provider": "local",
            "models": ["small"],
            "purposes": ["general"],
            "summary": "small for review",
            "reason": "a second family",
            "expires_in": 3_600,
        });
        let answer = ask_peer(
            fixture.store.pool(),
            &owner,
            &serde_json::to_vec(&body).unwrap(),
            Some(dir.path()),
        )
        .await
        .unwrap();
        assert_eq!(answer.status, 200);
        assert_eq!(
            answer.body["request"].as_str().unwrap_or_default().len(),
            36
        );
        let request = String::from_utf8(captured.lock().await.clone()).unwrap();
        let envelope = request.split("\r\n\r\n").nth(1).unwrap_or_default();
        let envelope: serde_json::Value = serde_json::from_str(envelope).unwrap();
        let sent = envelope["body"].as_str().unwrap_or_default();
        assert!(sent.contains("\"kind\":\"access.request\""), "{sent}");
        assert!(sent.contains("\"scope_id\":\"local\""), "{sent}");
        assert!(sent.contains("\"provider\":\"local\""), "{sent}");
        fixture.store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_request_arrives_open_and_an_allowed_answer_creates_the_grant() {
        let fixture = fixture().await;
        let created = ask(
            &fixture.store,
            "POST",
            r#"{"action":"request","requester":"ada","target":"owner","kind":"provider",
                 "scope_type":"team","scope_id":"lab","summary":"small for review",
                 "reason":"a second family","provider":"local","models":["small"],
                 "purposes":["verification"]}"#,
        )
        .await;
        assert_eq!(created.status, 200, "{:?}", created.body);
        let request = &created.body["requests"][0];
        assert_eq!(request["state"], "open");
        assert_eq!(request["requester"], "ada");
        assert_eq!(request["target"], "owner");
        assert_eq!(request["asked_of_me"], true);
        assert_eq!(request["provider"], "local");
        assert_eq!(request["models"][0], "small");
        let id = request["id"].as_str().unwrap().to_owned();

        let allowed = ask(
            &fixture.store,
            "POST",
            &format!(
                r#"{{"action":"answer","request":"{id}","decision":"allow-once",
                     "tokens_per_day":500}}"#
            ),
        )
        .await;
        assert_eq!(allowed.status, 200, "{:?}", allowed.body);
        let request = &allowed.body["requests"][0];
        assert_eq!(request["state"], "allowed");
        assert_eq!(request["decision"], "allow-once");
        assert!(!request["grant_id"].as_str().unwrap().is_empty());

        // The permission the router will read is a stored, active grant.
        let grant = request["grant_id"].as_str().unwrap().to_owned();
        let state: String = sqlx::query_scalar("SELECT state FROM provider_grants WHERE id = $1")
            .bind(&grant)
            .fetch_one(fixture.store.pool())
            .await
            .unwrap();
        assert_eq!(state, "active");
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_deny_always_and_a_remote_peer_are_refused() {
        let fixture = fixture().await;
        let created = ask(
            &fixture.store,
            "POST",
            r#"{"action":"request","requester":"ada","target":"owner","kind":"provider",
                 "scope_type":"team","scope_id":"lab","summary":"small","reason":"review",
                 "provider":"local","models":["small"]}"#,
        )
        .await;
        let id = created.body["requests"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let denied = ask(
            &fixture.store,
            "POST",
            &format!(r#"{{"action":"answer","request":"{id}","decision":"deny-always"}}"#),
        )
        .await;
        assert_eq!(denied.status, 200, "{:?}", denied.body);
        assert_eq!(denied.body["requests"][0]["state"], "denied");
        let again = ask(
            &fixture.store,
            "POST",
            r#"{"action":"request","requester":"ada","target":"owner","kind":"provider",
                 "scope_type":"team","scope_id":"lab","summary":"small","reason":"review",
                 "provider":"local","models":["small"]}"#,
        )
        .await;
        assert_eq!(again.status, 403, "{:?}", again.body);

        let remote: SocketAddr = "192.0.2.8:4000".parse().unwrap();
        assert_eq!(
            answer(fixture.store.pool(), "GET", b"", remote, None)
                .await
                .status,
            403
        );
        assert_eq!(
            answer(fixture.store.pool(), "POST", b"{}", remote, None)
                .await
                .status,
            403
        );
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_refused_route_asks_the_provider_owner_once() {
        let fixture = fixture().await;
        let member = aerie_store::users::get(fixture.store.pool(), "ada")
            .await
            .unwrap()
            .unwrap();
        let ask_asked = request_missing_grant(
            fixture.store.pool(),
            &member.id,
            aerie_store::grants::Purpose::General,
        )
        .await
        .unwrap()
        .expect("a request was made");
        let id = ask_asked.request.clone();
        let read = ask(&fixture.store, "GET", "").await;
        assert_eq!(read.status, 200, "{:?}", read.body);
        let request = &read.body["requests"][0];
        assert_eq!(request["id"], id);
        assert_eq!(request["requester"], "ada");
        assert_eq!(request["target"], "owner");
        assert_eq!(request["kind"], "provider");
        assert_eq!(request["provider"], "local");
        assert_eq!(request["state"], "open");

        // The same refusal joins the request already waiting.
        let again = request_missing_grant(
            fixture.store.pool(),
            &member.id,
            aerie_store::grants::Purpose::General,
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(again.request, id);
        let read = ask(&fixture.store, "GET", "").await;
        assert_eq!(read.body["requests"].as_array().unwrap().len(), 1);
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_provider_allowance_without_a_cap_is_refused() {
        let fixture = fixture().await;
        let created = ask(
            &fixture.store,
            "POST",
            r#"{"action":"request","requester":"ada","target":"owner","kind":"provider",
                 "scope_type":"team","scope_id":"lab","summary":"small","reason":"review",
                 "provider":"local","models":["small"]}"#,
        )
        .await;
        let id = created.body["requests"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let refused = ask(
            &fixture.store,
            "POST",
            &format!(r#"{{"action":"answer","request":"{id}","decision":"allow-once"}}"#),
        )
        .await;
        assert_eq!(refused.status, 400, "{:?}", refused.body);
        // Nothing moved.
        let read = ask(&fixture.store, "GET", "").await;
        assert_eq!(read.body["requests"][0]["state"], "open");
        fixture.store.close().await;
    }
}
