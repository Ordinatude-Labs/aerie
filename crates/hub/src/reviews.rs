//! The review surface: the assignments waiting for this account, and their decisions (§7.45).
//!
//! The route is loopback, like the window's other surfaces: the window signs in as the owner, so the
//! owner's own assignments are the ones this can decide. A review another member holds is theirs to
//! decide on their hub, and `reviews::decide` refuses a caller who no longer holds the role either
//! way. Nothing here names a credential: an approval cites the hash of the evidence it read.

use std::net::SocketAddr;

use aerie_openai_api::ApiErrorCode;
use sqlx::AnyPool;

use crate::admin_api::Answer as HttpAnswer;

/// The path that reads the waiting reviews and decides one.
pub const PATH: &str = "/window/reviews";

/// How many assignments one read returns.
const LIST_LIMIT: i64 = 100;

/// Answers a review read or one decision.
pub async fn answer(pool: &AnyPool, method: &str, body: &[u8], peer: SocketAddr) -> HttpAnswer {
    if !peer.ip().is_loopback() {
        return crate::collaboration::refusal(
            ApiErrorCode::PolicyDenied,
            "the window reviews from the machine the hub runs on",
        );
    }
    let owner = match aerie_store::bootstrap::current_owner(pool).await {
        Ok(owner) => owner.user_id.to_string(),
        Err(error) => {
            tracing::warn!(%error, "the review route has no owner");
            return crate::collaboration::refusal(
                ApiErrorCode::NotFound,
                "this hub has no owner yet",
            );
        }
    };
    match method {
        "GET" => list(pool, &owner).await,
        "POST" => decide(pool, &owner, body).await,
        other => crate::collaboration::refusal(
            ApiErrorCode::MethodNotAllowed,
            format!("use GET or POST for reviews, not {other}"),
        ),
    }
}

/// Lists the assignments waiting for one account.
async fn list(pool: &AnyPool, user_id: &str) -> HttpAnswer {
    match aerie_store::reviews::waiting_for(pool, user_id, aerie_core::now_unix(), LIST_LIMIT).await
    {
        Ok(rows) => HttpAnswer {
            status: 200,
            body: serde_json::json!({
                "assignments": rows.iter().map(|waiting| serde_json::json!({
                    "id": waiting.assignment.id,
                    "project": waiting.project,
                    "job": waiting.assignment.job_id,
                    "role": waiting.assignment.required_role,
                    "due_at": waiting.assignment.due_at,
                    "overdue": waiting.overdue,
                    "state": waiting.assignment.state.as_str(),
                })).collect::<Vec<_>>(),
            }),
        },
        Err(error) => crate::collaboration::store_refusal(&error),
    }
}

/// Decides one assignment, and answers with the list as it then stands.
async fn decide(pool: &AnyPool, user_id: &str, body: &[u8]) -> HttpAnswer {
    #[derive(serde::Deserialize)]
    struct Answer {
        assignment: String,
        decision: String,
        #[serde(default)]
        evidence: String,
    }
    let Ok(answer) = serde_json::from_slice::<Answer>(body) else {
        return crate::collaboration::refusal(
            ApiErrorCode::InvalidRequest,
            "the body is not a decision: it needs an assignment and approve or changes",
        );
    };
    let decision = match answer.decision.trim() {
        "approve" => aerie_store::reviews::Decision::Approved,
        "changes" | "changes_requested" => aerie_store::reviews::Decision::ChangesRequested,
        other => {
            return crate::collaboration::refusal(
                ApiErrorCode::InvalidRequest,
                format!("{other:?} is not approve or changes"),
            );
        }
    };
    if let Err(error) = aerie_store::reviews::decide(
        pool,
        answer.assignment.trim(),
        decision,
        answer.evidence.trim(),
    )
    .await
    {
        return crate::collaboration::store_refusal(&error);
    }
    if let Err(error) = aerie_store::append_audit(
        pool,
        Some(user_id),
        None,
        "review.decided",
        &serde_json::json!({
            "assignment": answer.assignment.trim(),
            "decision": decision.as_str(),
            "evidence": answer.evidence.trim(),
        }),
    )
    .await
    {
        tracing::warn!(%error, "a review decision could not be audited");
    }
    list(pool, user_id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    fn loopback() -> SocketAddr {
        "127.0.0.1:41236".parse().unwrap()
    }

    #[tokio::test]
    async fn only_a_loopback_window_reviews() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let remote: SocketAddr = "10.0.0.5:41236".parse().unwrap();
        let answer = answer(store.pool(), "GET", b"", remote).await;
        assert_eq!(answer.status, 403);
        store.close().await;
    }

    #[tokio::test]
    async fn a_read_with_no_assignments_is_an_empty_list_and_a_bad_decision_is_refused() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let read = answer(store.pool(), "GET", b"", loopback()).await;
        assert_eq!(read.status, 200);
        assert_eq!(read.body["assignments"].as_array().unwrap().len(), 0);
        let bad = answer(
            store.pool(),
            "POST",
            br#"{"assignment":"a","decision":"maybe"}"#,
            loopback(),
        )
        .await;
        assert_eq!(bad.status, 400);
        store.close().await;
    }
}
