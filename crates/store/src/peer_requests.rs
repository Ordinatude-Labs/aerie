//! Access requests that arrive from a paired installation, and the decisions sent back.
//!
//! ADR 0050. The peer's signed message carries the question; this module stores it as a sibling of
//! [`crate::collaboration`]'s local requests, because the requester is a member of the peer and not
//! a local account. The answer mints a [`crate::peer_grants`] grant when the request is for a
//! provider, and the token travels back in the decision body exactly once.
//!
//! A peer that resends the same question joins the row already here: the pair of its fingerprint and
//! its own request identifier is unique.
//!
//! A decision that cannot be delivered is still recorded. `delivered_at` is what the sender sets
//! after the peer accepts the answer, so a failed send is visible and can be retried rather than
//! making the decision disappear.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

use crate::collaboration::{Answer, Kind};
use crate::grants::{Caps, Purpose};

/// One request a peer sent.
#[derive(Clone, Copy, Debug)]
pub struct Received<'a> {
    /// The peer's local row identifier, which a send and a revoke name.
    pub peer_hub_id: &'a str,
    /// Its signing-key fingerprint.
    pub peer_fingerprint: &'a str,
    /// The member of the peer that is asking.
    pub peer_member: &'a str,
    /// The peer's own identifier for the question.
    pub peer_request_id: &'a str,
    /// The local account asked.
    pub target: &'a str,
    /// What kind of thing is needed.
    pub kind: Kind,
    /// The scope's type and identifier.
    pub scope_type: &'a str,
    /// The scope's identifier.
    pub scope_id: &'a str,
    /// One line naming what is needed, with no secrets.
    pub summary: &'a str,
    /// Why it is needed.
    pub reason: &'a str,
    /// The task or conversation it belongs to.
    pub task: &'a str,
    /// The provider's name, for a provider request.
    pub provider: Option<&'a str>,
    /// The models asked for.
    pub models: &'a [String],
    /// The purposes asked for.
    pub purposes: &'a [Purpose],
    /// When the question stops waiting.
    pub expires_at: i64,
}

/// One stored peer request, as the window draws it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    /// The identifier an answer names.
    pub id: String,
    /// The peer's local row identifier.
    pub peer_hub_id: String,
    /// Its fingerprint.
    pub peer_fingerprint: String,
    /// The member asking.
    pub peer_member: String,
    /// The peer's identifier for the question.
    pub peer_request_id: String,
    /// The local account asked.
    pub target_user_id: String,
    /// What kind of thing is needed.
    pub kind: String,
    /// The scope's type and identifier.
    pub scope_type: String,
    /// The scope's identifier.
    pub scope_id: String,
    /// One line naming what is needed.
    pub summary: String,
    /// Why it is needed.
    pub reason: String,
    /// The task or conversation it belongs to.
    pub task: String,
    /// The provider's name, or empty.
    pub provider: String,
    /// The models asked for.
    pub models: Vec<String>,
    /// The purposes asked for.
    pub purposes: Vec<String>,
    /// `open`, `allowed`, `denied`, or `expired`.
    pub state: String,
    /// The decision, or empty while open.
    pub decision: String,
    /// `once`, `task`, `project`, `standing`, or empty.
    pub decision_scope: String,
    /// The caps an allowance carries.
    pub caps: Caps,
    /// When an allowance stops.
    pub decision_expires_at: Option<i64>,
    /// The peer grant an allowance minted.
    pub grant_id: String,
    /// When the decision was sent, or `None`.
    pub delivered_at: Option<i64>,
    /// When the question stops waiting.
    pub expires_at: i64,
    /// When it was asked.
    pub created_at: i64,
}

/// A decision that is ready to send, and what to send.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Decided {
    /// The row an accepted send marks delivered.
    pub id: String,
    /// The peer's local row identifier.
    pub peer_hub_id: String,
    /// The peer's identifier for the question.
    pub peer_request_id: String,
    /// The body to sign and send as `access.decision`.
    pub body: serde_json::Value,
}

/// Stores one request from a peer, or returns the row already holding the same question.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty summary, a target that is absent, a provider
/// request without its provider or models, and [`AerieError::Storage`] when a write fails.
pub async fn receive(pool: &AnyPool, new: &Received<'_>) -> Result<String> {
    let summary = new.summary.trim();
    let reason = new.reason.trim();
    if summary.is_empty() || reason.is_empty() {
        return Err(AerieError::Invalid(
            "a peer request says what is needed and why".to_owned(),
        ));
    }
    if new.peer_request_id.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a peer request carries its identifier".to_owned(),
        ));
    }
    if crate::users::get_by_id(pool, new.target).await?.is_none() {
        return Err(AerieError::NotFound(format!("account {}", new.target)));
    }
    let (provider_id, provider_name) = match new.kind {
        Kind::Provider => {
            crate::collaboration::provider_for(pool, new.target, new.provider, new.models).await?
        }
        Kind::Machine | Kind::Project | Kind::Resource => (None, String::new()),
    };
    let _ = provider_name;
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT id FROM peer_access_requests WHERE peer_fingerprint = $1 AND peer_request_id = $2",
    )
    .bind(new.peer_fingerprint.trim())
    .bind(new.peer_request_id.trim())
    .fetch_optional(pool)
    .await?;
    if let Some(id) = existing {
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4().to_string();
    let purposes: Vec<&str> = new
        .purposes
        .iter()
        .map(|purpose| purpose.as_str())
        .collect();
    sqlx::query(
        "INSERT INTO peer_access_requests \
         (id, peer_hub_id, peer_fingerprint, peer_member, peer_request_id, target_user_id, kind, \
          scope_type, scope_id, summary, reason, task, provider_id, models_json, purposes_json, \
          state, expires_at, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, 'open', $16, $17)",
    )
    .bind(&id)
    .bind(new.peer_hub_id)
    .bind(new.peer_fingerprint.trim())
    .bind(new.peer_member.trim())
    .bind(new.peer_request_id.trim())
    .bind(new.target)
    .bind(new.kind.as_str())
    .bind(new.scope_type.trim())
    .bind(new.scope_id.trim())
    .bind(summary)
    .bind(reason)
    .bind(new.task.trim())
    .bind(provider_id)
    .bind(serde_json::to_string(new.models).unwrap_or_else(|_| "[]".to_owned()))
    .bind(serde_json::to_string(&purposes).unwrap_or_else(|_| "[]".to_owned()))
    .bind(new.expires_at)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(id)
}

/// Returns the peer requests an account was asked, newest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read.
pub async fn recent_for(pool: &AnyPool, user_id: &str, limit: i64) -> Result<Vec<Request>> {
    let limit = limit.clamp(1, 200);
    let rows = sqlx::query(
        "SELECT r.*, provider.name AS provider_name FROM peer_access_requests r \
         LEFT JOIN model_providers provider ON provider.id = r.provider_id \
         WHERE r.target_user_id = $1 ORDER BY r.created_at DESC, r.id DESC LIMIT $2",
    )
    .bind(user_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_request).collect()
}

/// Answers one peer request and returns the decision to send.
///
/// A provider allowance mints a peer grant; the token is in the body exactly once. The row is
/// written before the caller sends, so a failed send leaves a decision that is visible and not
/// delivered.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the caller is not the target, and
/// [`AerieError::Invalid`] for a spent request, a standing answer without a cap or lifetime, and a
/// provider allowance the grant rules refuse.
pub async fn answer(
    pool: &AnyPool,
    decided_by: &str,
    request_id: &str,
    answer: &Answer,
) -> Result<Decided> {
    let Some(row) = sqlx::query(
        "SELECT peer_hub_id, peer_request_id, target_user_id, kind, scope_type, scope_id, \
                provider_id, models_json, purposes_json, state, expires_at \
         FROM peer_access_requests WHERE id = $1",
    )
    .bind(request_id)
    .fetch_optional(pool)
    .await?
    else {
        return Err(AerieError::NotFound(format!("peer request {request_id}")));
    };
    if row.try_get::<String, _>("target_user_id")? != decided_by {
        return Err(AerieError::PolicyDenied(
            "a request is answered by the person it was made to".to_owned(),
        ));
    }
    if row.try_get::<String, _>("state")? != "open" {
        return Err(AerieError::NotFound(format!(
            "an open peer request {request_id}"
        )));
    }
    if row.try_get::<i64, _>("expires_at")? <= now_unix() {
        sqlx::query(
            "UPDATE peer_access_requests SET state = 'expired' WHERE id = $1 AND state = 'open'",
        )
        .bind(request_id)
        .execute(pool)
        .await?;
        return Err(AerieError::Invalid(
            "this request expired before it was answered".to_owned(),
        ));
    }
    let scope_type: String = row.try_get("scope_type")?;
    let scope_id: String = row.try_get("scope_id")?;
    crate::collaboration::validate_answer(answer, &scope_type, &scope_id)?;
    let now = now_unix();
    let decision_expires = crate::collaboration::decision_expiry(answer, now);
    let kind: String = row.try_get("kind")?;
    let mut grant_id: Option<String> = None;
    let mut token: Option<String> = None;
    let mut allowed_provider: Option<String> = None;
    let mut allowed_models: Vec<String> = Vec::new();
    if kind == "provider" && answer.decision.allows() {
        let peer_hub_id: String = row.try_get("peer_hub_id")?;
        let peer_fingerprint: Option<String> =
            sqlx::query_scalar("SELECT fingerprint FROM peer_hubs WHERE id = $1")
                .bind(&peer_hub_id)
                .fetch_optional(pool)
                .await?;
        let Some(peer_fingerprint) = peer_fingerprint else {
            return Err(AerieError::NotFound(format!("peer {peer_hub_id}")));
        };
        let provider_id: Option<String> = row.try_get("provider_id")?;
        let Some(provider_id) = provider_id else {
            return Err(AerieError::Invalid(
                "the provider this request named no longer exists".to_owned(),
            ));
        };
        let provider_name: Option<String> =
            sqlx::query_scalar("SELECT name FROM model_providers WHERE id = $1")
                .bind(&provider_id)
                .fetch_optional(pool)
                .await?;
        let Some(provider_name) = provider_name else {
            return Err(AerieError::Invalid(
                "the provider this request named no longer exists".to_owned(),
            ));
        };
        let models: Vec<String> =
            serde_json::from_str(&row.try_get::<String, _>("models_json")?).unwrap_or_default();
        let purposes =
            crate::collaboration::purposes_in(&row.try_get::<String, _>("purposes_json")?);
        let (id, minted) = crate::peer_grants::mint(
            pool,
            &crate::peer_grants::NewGrant {
                grantor: decided_by,
                peer_hub_id: &peer_hub_id,
                peer_fingerprint: &peer_fingerprint,
                peer_member: "",
                provider_name: &provider_name,
                models: &models,
                purposes: &purposes,
                caps: answer.caps,
                expires_at: decision_expires.unwrap_or(now + 86_400),
            },
        )
        .await?;
        grant_id = Some(id);
        token = Some(minted);
        allowed_provider = Some(provider_name);
        allowed_models = models;
    }
    let changed = sqlx::query(
        "UPDATE peer_access_requests SET state = $2, decision = $3, decision_scope = $4, \
         decision_cap_tokens = $5, decision_cap_micros = $6, decision_expires_at = $7, \
         peer_grant_id = $8, decided_at = $9 WHERE id = $1 AND state = 'open'",
    )
    .bind(request_id)
    .bind(if answer.decision.allows() {
        "allowed"
    } else {
        "denied"
    })
    .bind(answer.decision.as_str())
    .bind(answer.decision.scope())
    .bind(answer.caps.tokens_per_day.or(answer.caps.tokens_per_month))
    .bind(answer.caps.micros_per_month)
    .bind(decision_expires)
    .bind(&grant_id)
    .bind(now)
    .execute(pool)
    .await?;
    if changed.rows_affected() != 1 {
        if let Some(grant) = &grant_id {
            let _ = crate::peer_grants::revoke(pool, decided_by, grant).await;
        }
        return Err(AerieError::NotFound(format!(
            "an open peer request {request_id}"
        )));
    }
    let peer_hub_id: String = row.try_get("peer_hub_id")?;
    let peer_request_id: String = row.try_get("peer_request_id")?;
    let mut body = serde_json::json!({
        "kind": "access.decision",
        "request": peer_request_id,
        "decision": answer.decision.as_str(),
        "expires_at": decision_expires,
    });
    if let Some(token) = token {
        body["token"] = serde_json::Value::String(token);
    }
    if let Some(provider) = allowed_provider {
        body["provider"] = serde_json::Value::String(provider);
    }
    if !allowed_models.is_empty() {
        body["models"] = serde_json::json!(allowed_models);
    }
    if let Some(grant) = &grant_id {
        body["grant"] = serde_json::Value::String(grant.clone());
    }
    Ok(Decided {
        id: request_id.to_owned(),
        peer_hub_id,
        peer_request_id,
        body,
    })
}

/// Records that a decision reached its peer.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn mark_delivered(pool: &AnyPool, id: &str) -> Result<()> {
    sqlx::query("UPDATE peer_access_requests SET delivered_at = $2 WHERE id = $1")
        .bind(id)
        .bind(now_unix())
        .execute(pool)
        .await?;
    Ok(())
}

/// Marks expired requests as expired and returns how many moved.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn expire(pool: &AnyPool, now: i64) -> Result<u64> {
    crate::collaboration::expire_table(pool, "peer_access_requests", now).await
}

fn row_to_request(row: &sqlx::any::AnyRow) -> Result<Request> {
    let common = crate::collaboration::common_from_row(row, "peer_grant_id")?;
    Ok(Request {
        id: common.id,
        peer_hub_id: row.try_get("peer_hub_id")?,
        peer_fingerprint: row.try_get("peer_fingerprint")?,
        peer_member: row.try_get("peer_member")?,
        peer_request_id: row.try_get("peer_request_id")?,
        target_user_id: row.try_get("target_user_id")?,
        kind: common.kind,
        scope_type: common.scope_type,
        scope_id: common.scope_id,
        summary: common.summary,
        reason: common.reason,
        task: common.task,
        provider: common.provider,
        models: common.models,
        purposes: common.purposes,
        state: common.state,
        decision: common.decision,
        decision_scope: common.decision_scope,
        caps: common.caps,
        decision_expires_at: common.decision_expires_at,
        grant_id: common.grant_id,
        delivered_at: row.try_get("delivered_at")?,
        expires_at: common.expires_at,
        created_at: common.created_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collaboration::{Answer, Decision};

    use crate::collaboration::tests::{Fixture, fixture};

    fn received<'a>(fixture: &'a Fixture, id: &'a str) -> Received<'a> {
        Received {
            peer_hub_id: &fixture.peer,
            peer_fingerprint: &fixture.fingerprint,
            peer_member: "ada",
            peer_request_id: id,
            target: &fixture.owner.id,
            kind: Kind::Provider,
            scope_type: "team",
            scope_id: "lab",
            summary: "small for review",
            reason: "a second family",
            task: "task-1",
            provider: Some("local"),
            models: &fixture.models,
            purposes: &[Purpose::General],
            expires_at: now_unix() + 3_600,
        }
    }

    #[tokio::test]
    async fn a_peer_request_is_stored_once_and_an_allowance_mints_its_grant() {
        let fixture = fixture().await;
        let id = receive(fixture.store.pool(), &received(&fixture, "peer-1"))
            .await
            .unwrap();
        // A resend of the same question joins the row already here.
        let again = receive(fixture.store.pool(), &received(&fixture, "peer-1"))
            .await
            .unwrap();
        assert_eq!(again, id);
        let rows = recent_for(fixture.store.pool(), &fixture.owner.id, 10)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].state, "open");
        assert_eq!(rows[0].peer_member, "ada");

        let decided = answer(
            fixture.store.pool(),
            &fixture.owner.id,
            &id,
            &Answer {
                decision: Decision::AllowOnce,
                caps: Caps {
                    tokens_per_day: Some(1_000),
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                days: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(decided.peer_hub_id, fixture.peer);
        assert_eq!(decided.peer_request_id, "peer-1");
        assert_eq!(decided.body["kind"], "access.decision");
        assert_eq!(decided.body["decision"], "allow-once");
        let token = decided.body["token"].as_str().expect("a token");
        assert!(token.starts_with("aerie-peer-"));
        let grant = crate::peer_grants::verify(fixture.store.pool(), token)
            .await
            .unwrap()
            .expect("the minted grant");
        assert_eq!(grant.models, fixture.models);

        mark_delivered(fixture.store.pool(), &id).await.unwrap();
        let rows = recent_for(fixture.store.pool(), &fixture.owner.id, 10)
            .await
            .unwrap();
        assert_eq!(rows[0].state, "allowed");
        assert!(rows[0].delivered_at.is_some());
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_denial_carries_no_token_and_an_expired_request_is_closed() {
        let fixture = fixture().await;
        let id = receive(fixture.store.pool(), &received(&fixture, "peer-2"))
            .await
            .unwrap();
        let decided = answer(
            fixture.store.pool(),
            &fixture.owner.id,
            &id,
            &Answer {
                decision: Decision::Deny,
                caps: Caps {
                    tokens_per_day: None,
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                days: None,
            },
        )
        .await
        .unwrap();
        assert!(decided.body.get("token").is_none());
        assert_eq!(decided.body["decision"], "deny");

        let other = receive(fixture.store.pool(), &received(&fixture, "peer-3"))
            .await
            .unwrap();
        assert_eq!(
            expire(fixture.store.pool(), now_unix() + 7_200)
                .await
                .unwrap(),
            1
        );
        let rows = recent_for(fixture.store.pool(), &fixture.owner.id, 10)
            .await
            .unwrap();
        let expired = rows.iter().find(|row| row.id == other).unwrap();
        assert_eq!(expired.state, "expired");
        fixture.store.close().await;
    }
}
