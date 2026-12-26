//! The two switches the owner changes: the management dashboard and the broadcast.
//!
//! `GET /window/management` is what Settings draws, and `POST` is the one place
//! the switches move. Both are loopback only, like the window's other surfaces:
//! the person who may start a stream to a television is at the machine that runs
//! the hub. A body naming an API key is refused even on loopback, because a bot
//! holds a key and this route changes what the installation exposes.
//!
//! This slice only records the switches. It starts no dashboard process and no
//! ffmpeg, and it opens no stream listener; those read the stored row when they
//! are built.

use std::net::SocketAddr;
use std::sync::Mutex;

use aerie_core::AerieError;
use aerie_openai_api::{ApiError, ApiErrorCode};
use aerie_store::management::{Action, CHANGE_RULE, Settings};
use sqlx::AnyPool;

use crate::admin_api::Answer as HttpAnswer;

/// The path the settings card reads and writes.
pub const PATH: &str = "/window/management";

/// The loopback path a broadcast process asks to validate a TV token.
pub const VERIFY_PATH: &str = "/window/broadcast/verify";

/// The loopback path a broadcast process claims a just-rotated token on.
pub const CLAIM_PATH: &str = "/window/broadcast/rotate-claim";

/// How long a rotated token waits for the broadcast process on this machine.
///
/// The window is short on purpose: rotation is a revocation, and a value that
/// hangs around in memory is a value that can be taken. It is also long enough
/// for a process that is only touched when a viewer asks for the lineup.
const CLAIM_WINDOW_SECS: i64 = 600;

/// The plaintext of a rotation, held in memory only until the process claims it.
///
/// It is never written to the store: the stored value is the new token's hash.
/// A hub that restarts before the claim forgets the rotation; the owner rotates
/// again and the process that still holds the old token picks up the new one.
static PENDING_ROTATION: Mutex<Option<PendingRotation>> = Mutex::new(None);

/// One rotation waiting for the broadcast process.
struct PendingRotation {
    /// The hash of the token the rotation revoked. The claimant proves it is the
    /// process that held that token by presenting it.
    previous_hash: String,
    /// The new token, still in plaintext.
    token: String,
    /// When the claim stops being accepted.
    expires_at: i64,
}

/// Answers one read or one change.
///
/// Every refusal is an [`HttpAnswer`], because the listener has already decided
/// this is the route and the caller needs the reason in the body rather than a
/// dropped connection.
pub async fn answer(
    pool: &AnyPool,
    method: &str,
    headers: &[&str],
    body: &[u8],
    peer: SocketAddr,
) -> HttpAnswer {
    if !peer.ip().is_loopback() {
        return refusal(
            ApiErrorCode::PolicyDenied,
            "the management switches are read and changed at the machine the hub runs on",
        );
    }
    match method {
        "GET" => match aerie_store::management::read(pool).await {
            Ok(settings) => with_broadcast_url(pool, snapshot(&settings, None)).await,
            Err(error) => store_refusal(&error),
        },
        "POST" => change(pool, headers, body).await,
        other => refusal(
            ApiErrorCode::MethodNotAllowed,
            format!("use GET or POST for the management switches, not {other}"),
        ),
    }
}

/// Answers one requested change.
async fn change(pool: &AnyPool, headers: &[&str], body: &[u8]) -> HttpAnswer {
    // A bot reaches the hub with an API key. The window does not carry one (ADR
    // 0032), so a bearer credential on this route is a caller that is not the
    // owner at the window, and it cannot move a switch.
    if headers.iter().any(|line| {
        line.split_once(':')
            .is_some_and(|(name, _)| name.trim().eq_ignore_ascii_case("authorization"))
    }) {
        return refusal(
            ApiErrorCode::PolicyDenied,
            "the management switches are changed by the owner at the window; an API key cannot change them",
        );
    }
    #[derive(serde::Deserialize)]
    struct Request {
        action: String,
        #[serde(default)]
        scope: Option<String>,
        #[serde(default)]
        url: String,
    }
    let Ok(request) = serde_json::from_slice::<Request>(body) else {
        return refusal(
            ApiErrorCode::InvalidRequest,
            "the body is not a management change: it needs an action and an optional scope",
        );
    };
    // The owner is the loopback user. A hub with no owner has nobody to attribute
    // the change to, and remains private.
    let Ok(owner) = aerie_store::bootstrap::current_owner(pool).await else {
        return refusal(
            ApiErrorCode::PolicyDenied,
            "this hub has no owner, so no one may change the management switches",
        );
    };
    if request.action == "broadcast-url" {
        let url = request.url.trim();
        if !url.is_empty() && !(url.starts_with("http://") || url.starts_with("https://")) {
            return refusal(
                ApiErrorCode::InvalidRequest,
                "the broadcast address starts with http:// or https://",
            );
        }
        if url
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
        {
            return refusal(
                ApiErrorCode::InvalidRequest,
                "the broadcast address holds a space or a control character",
            );
        }
        if let Err(error) = aerie_store::settings::set_broadcast_url(pool, url).await {
            return store_refusal(&error);
        }
        let _ = aerie_store::append_audit(
            pool,
            Some(&owner.user_id.to_string()),
            None,
            "management.broadcast_url",
            &serde_json::json!({"url": url}),
        )
        .await;
        return match aerie_store::management::read(pool).await {
            Ok(settings) => with_broadcast_url(pool, snapshot(&settings, None)).await,
            Err(error) => store_refusal(&error),
        };
    }
    let action = match Action::parse(&request.action) {
        Ok(action) => action,
        Err(error) => return store_refusal(&error),
    };
    match aerie_store::management::change(
        pool,
        action,
        request.scope.as_deref(),
        &owner.user_id.to_string(),
    )
    .await
    {
        Ok(changed) => {
            remember_rotation(action, &changed);
            with_broadcast_url(
                pool,
                snapshot(&changed.settings, changed.broadcast_token.as_deref()),
            )
            .await
        }
        Err(error) => store_refusal(&error),
    }
}

/// Keeps a rotation's plaintext for the broadcast process, and drops one that a
/// later switch made moot.
fn remember_rotation(action: Action, changed: &aerie_store::management::Changed) {
    let pending = match action {
        Action::BroadcastRotate => changed
            .previous_token_hash
            .as_ref()
            .zip(changed.broadcast_token.as_ref())
            .map(|(previous_hash, token)| PendingRotation {
                previous_hash: previous_hash.clone(),
                token: token.clone(),
                expires_at: aerie_core::now_unix() + CLAIM_WINDOW_SECS,
            }),
        // Turning the broadcast on or off replaces the secret by itself: an
        // older rotation is no longer the token the process should hold.
        Action::BroadcastOn | Action::BroadcastOff => None,
        Action::DashboardOn | Action::DashboardOff => return,
    };
    match PENDING_ROTATION.lock() {
        Ok(mut slot) => *slot = pending,
        Err(error) => {
            // The lock is poisoned only by a panic while holding it, and a
            // rotation that cannot be remembered is not worth crashing over.
            let mut slot = error.into_inner();
            *slot = pending;
        }
    }
}

/// Answers the broadcast process's claim on a rotated token.
///
/// The caller proves it is the process the rotation replaced by presenting the
/// old token. Only a loopback peer may ask, the same rule the verify route
/// follows: a leaked token used from the network has no route here. The claim
/// is one-shot and expires; afterward the new token is only in the process that
/// claimed it and as a hash in the store.
pub fn claim(peer: SocketAddr, body: &[u8]) -> HttpAnswer {
    if !peer.ip().is_loopback() {
        return refusal(
            ApiErrorCode::PolicyDenied,
            "a rotated broadcast token is claimed by the process on the machine the hub runs on",
        );
    }
    #[derive(serde::Deserialize)]
    struct Request {
        token: String,
    }
    let Ok(request) = serde_json::from_slice::<Request>(body) else {
        return refusal(
            ApiErrorCode::InvalidRequest,
            "the body is not a broadcast token claim",
        );
    };
    let now = aerie_core::now_unix();
    let mut slot = match PENDING_ROTATION.lock() {
        Ok(slot) => slot,
        Err(error) => error.into_inner(),
    };
    let Some(pending) = slot.as_ref() else {
        return HttpAnswer {
            status: 200,
            body: serde_json::json!({"claimed": false}),
        };
    };
    if now > pending.expires_at {
        *slot = None;
        return HttpAnswer {
            status: 200,
            body: serde_json::json!({"claimed": false, "reason": "the rotation expired"}),
        };
    }
    let presented = aerie_store::api_keys::hash_token(&request.token);
    if !same_bytes(presented.as_bytes(), pending.previous_hash.as_bytes()) {
        return HttpAnswer {
            status: 200,
            body: serde_json::json!({"claimed": false}),
        };
    }
    let token = pending.token.clone();
    *slot = None;
    HttpAnswer {
        status: 200,
        body: serde_json::json!({"claimed": true, "token": token}),
    }
}

/// Answers one broadcast token check for the separate broadcast process.
///
/// The process runs beside the hub and reaches this route on loopback. The token is
/// never echoed; the answer is only whether it is the one currently stored.
pub async fn verify(pool: &AnyPool, peer: SocketAddr, body: &[u8]) -> HttpAnswer {
    if !peer.ip().is_loopback() {
        return refusal(
            ApiErrorCode::PolicyDenied,
            "a broadcast token is checked by the process on the machine the hub runs on",
        );
    }
    #[derive(serde::Deserialize)]
    struct Request {
        token: String,
    }
    let Ok(request) = serde_json::from_slice::<Request>(body) else {
        return refusal(
            ApiErrorCode::InvalidRequest,
            "the body is not a broadcast token check",
        );
    };
    match aerie_store::management::verify_token(pool, &request.token).await {
        Ok(valid) => {
            let scope = match aerie_store::management::read(pool).await {
                Ok(settings) => settings.broadcast_scope.as_str(),
                Err(error) => return store_refusal(&error),
            };
            HttpAnswer {
                status: 200,
                body: serde_json::json!({"valid": valid, "scope": scope}),
            }
        }
        Err(error) => store_refusal(&error),
    }
}

/// Adds the persisted broadcast address to a settings answer.
async fn with_broadcast_url(pool: &AnyPool, mut answer: HttpAnswer) -> HttpAnswer {
    let url = aerie_store::settings::broadcast_url(pool)
        .await
        .unwrap_or_default();
    if let Some(object) = answer.body.as_object_mut() {
        object.insert("broadcast_url".to_owned(), serde_json::Value::String(url));
    }
    answer
}

/// Builds the JSON the card draws.
///
/// The plaintext token is present only in the answer to the enable that minted
/// it. A read has no such argument, so a token cannot leak through this route.
fn snapshot(settings: &Settings, token: Option<&str>) -> HttpAnswer {
    let mut body = serde_json::json!({
        "dashboard_enabled": settings.dashboard_enabled,
        "broadcast_enabled": settings.broadcast_enabled,
        "broadcast_scope": settings.broadcast_scope.as_str(),
        "broadcast_token_present": settings.broadcast_token_present,
        "change_rule": CHANGE_RULE,
        "updated_at": settings.updated_at,
        "updated_by": settings.updated_by,
    });
    if let Some(token) = token {
        body["broadcast_token"] = serde_json::Value::String(token.to_owned());
    }
    HttpAnswer { status: 200, body }
}

/// Compares two byte strings without returning early on the first difference.
fn same_bytes(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right) {
        difference |= a ^ b;
    }
    difference == 0
}

/// Turns a storage or validation error into the API's error shape.
fn store_refusal(error: &AerieError) -> HttpAnswer {
    let code = match error.code() {
        "invalid" => ApiErrorCode::InvalidRequest,
        "policy_denied" => ApiErrorCode::PolicyDenied,
        "not_found" => ApiErrorCode::NotFound,
        _ => {
            tracing::error!(%error, "the management switches failed");
            ApiErrorCode::Internal
        }
    };
    refusal(code, error.message())
}

/// Builds one refusal.
fn refusal(code: ApiErrorCode, message: impl Into<String>) -> HttpAnswer {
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

    const LOOPBACK: &str = "127.0.0.1:40000";
    const REMOTE: &str = "192.0.2.10:40000";

    async fn store_with_owner() -> Store {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        store
    }

    fn peer(address: &str) -> SocketAddr {
        address.parse().unwrap()
    }

    async fn send(store: &Store, method: &str, body: &str, address: &str) -> HttpAnswer {
        answer(store.pool(), method, &[], body.as_bytes(), peer(address)).await
    }

    /// The rotation handoff is one slot for the whole hub process, so the tests
    /// that move the broadcast token take turns: a parallel test's `broadcast-on`
    /// or `broadcast-off` would otherwise clear a rotation between its write and
    /// its claim.
    static BROADCAST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    async fn broadcast_lock() -> tokio::sync::MutexGuard<'static, ()> {
        BROADCAST_LOCK.lock().await
    }

    #[tokio::test]
    async fn a_fresh_installation_reads_as_off() {
        let store = store_with_owner().await;
        let answer = send(&store, "GET", "", LOOPBACK).await;
        assert_eq!(answer.status, 200, "{:?}", answer.body);
        assert_eq!(answer.body["dashboard_enabled"], false);
        assert_eq!(answer.body["broadcast_enabled"], false);
        assert_eq!(answer.body["broadcast_scope"], "lan");
        assert_eq!(answer.body["broadcast_token_present"], false);
        assert_eq!(answer.body["change_rule"], CHANGE_RULE);
        assert!(answer.body.get("broadcast_token").is_none());
        store.close().await;
    }

    #[tokio::test]
    async fn the_owner_turns_the_dashboard_on_from_loopback() {
        let store = store_with_owner().await;
        let answer = send(&store, "POST", r#"{"action":"dashboard-on"}"#, LOOPBACK).await;
        assert_eq!(answer.status, 200, "{:?}", answer.body);
        assert_eq!(answer.body["dashboard_enabled"], true);
        assert_eq!(answer.body["broadcast_enabled"], false);
        assert!(answer.body.get("broadcast_token").is_none());

        let read = send(&store, "GET", "", LOOPBACK).await;
        assert_eq!(read.body["dashboard_enabled"], true);
        let audit: Vec<(String, Option<String>)> =
            sqlx::query_as("SELECT action, actor_user_id FROM audit_events ORDER BY id")
                .fetch_all(store.pool())
                .await
                .unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].0, aerie_store::management::CHANGED_EVENT);
        assert!(audit[0].1.is_some());
        store.close().await;
    }

    #[tokio::test]
    async fn the_broadcast_token_comes_back_once_and_never_on_a_read() {
        let _guard = broadcast_lock().await;
        let store = store_with_owner().await;
        let answer = send(
            &store,
            "POST",
            r#"{"action":"broadcast-on","scope":"public"}"#,
            LOOPBACK,
        )
        .await;
        assert_eq!(answer.status, 200, "{:?}", answer.body);
        assert_eq!(answer.body["broadcast_enabled"], true);
        assert_eq!(answer.body["broadcast_scope"], "public");
        assert_eq!(answer.body["broadcast_token_present"], true);
        let token = answer.body["broadcast_token"]
            .as_str()
            .expect("the enable returns the token")
            .to_owned();
        assert!(token.starts_with("aerie-broadcast-"));

        for _ in 0..2 {
            let read = send(&store, "GET", "", LOOPBACK).await;
            assert_eq!(read.body["broadcast_token_present"], true);
            assert!(
                read.body.get("broadcast_token").is_none(),
                "a read returned the plaintext token"
            );
            assert!(!read.body.to_string().contains(&token));
        }

        let disabled = send(&store, "POST", r#"{"action":"broadcast-off"}"#, LOOPBACK).await;
        assert_eq!(disabled.status, 200);
        assert_eq!(disabled.body["broadcast_enabled"], false);
        assert_eq!(disabled.body["broadcast_token_present"], false);
        store.close().await;
    }

    #[tokio::test]
    async fn an_unknown_action_is_refused_with_a_sentence() {
        let store = store_with_owner().await;
        let answer = send(&store, "POST", r#"{"action":"broadcast-maybe"}"#, LOOPBACK).await;
        assert_eq!(answer.status, 400);
        let message = answer.body["error"]["message"].as_str().unwrap();
        assert!(message.contains("broadcast-maybe"), "{message}");
        assert!(message.contains("dashboard-off"), "{message}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_remote_peer_cannot_read_or_change() {
        let store = store_with_owner().await;
        for method in ["GET", "POST"] {
            let answer = send(&store, method, r#"{"action":"dashboard-on"}"#, REMOTE).await;
            assert_eq!(answer.status, 403, "{method}: {:?}", answer.body);
        }
        assert!(
            !aerie_store::management::read(store.pool())
                .await
                .unwrap()
                .dashboard_enabled
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_bot_with_a_key_cannot_move_a_switch_even_on_loopback() {
        let store = store_with_owner().await;
        let answer = answer(
            store.pool(),
            "POST",
            &["Authorization: Bearer aerie-bot-key"],
            br#"{"action":"broadcast-on"}"#,
            peer(LOOPBACK),
        )
        .await;
        assert_eq!(answer.status, 403, "{:?}", answer.body);
        assert!(
            !aerie_store::management::read(store.pool())
                .await
                .unwrap()
                .broadcast_enabled
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_hub_with_no_owner_stays_private() {
        let store = Store::open_memory().await.unwrap();
        let answer = send(&store, "POST", r#"{"action":"dashboard-on"}"#, LOOPBACK).await;
        assert_eq!(answer.status, 403, "{:?}", answer.body);
        assert!(
            !aerie_store::management::read(store.pool())
                .await
                .unwrap()
                .dashboard_enabled
        );
        store.close().await;
    }

    /// The scope is validated rather than stored as typed.
    #[tokio::test]
    async fn an_invalid_scope_is_refused() {
        let store = store_with_owner().await;
        let answer = send(
            &store,
            "POST",
            r#"{"action":"broadcast-on","scope":"internet"}"#,
            LOOPBACK,
        )
        .await;
        assert_eq!(answer.status, 400, "{:?}", answer.body);
        assert_eq!(
            aerie_store::management::read(store.pool())
                .await
                .unwrap()
                .broadcast_scope,
            aerie_store::management::Scope::Lan
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_verified_scope_reflects_the_stored_broadcast_scope() {
        let _guard = broadcast_lock().await;
        let store = store_with_owner().await;
        let enabled = send(
            &store,
            "POST",
            r#"{"action":"broadcast-on","scope":"public"}"#,
            LOOPBACK,
        )
        .await;
        let token = enabled.body["broadcast_token"]
            .as_str()
            .expect("a token")
            .to_owned();
        let body = serde_json::to_vec(&serde_json::json!({"token": token})).unwrap();
        let answer = verify(store.pool(), peer(LOOPBACK), &body).await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.body["valid"], true);
        assert_eq!(answer.body["scope"], "public");
        store.close().await;
    }

    #[tokio::test]
    async fn a_broadcast_process_checks_a_token_on_loopback_only() {
        let _guard = broadcast_lock().await;
        let store = store_with_owner().await;
        let enabled = send(&store, "POST", r#"{"action":"broadcast-on"}"#, LOOPBACK).await;
        let token = enabled.body["broadcast_token"]
            .as_str()
            .expect("a token")
            .to_owned();
        let body = serde_json::to_vec(&serde_json::json!({"token": token})).unwrap();
        let answer = verify(store.pool(), peer(LOOPBACK), &body).await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.body["valid"], true);
        assert_eq!(answer.body["scope"], "lan");
        let wrong = serde_json::to_vec(&serde_json::json!({"token": "wrong"})).unwrap();
        let answer = verify(store.pool(), peer(LOOPBACK), &wrong).await;
        assert_eq!(answer.body["valid"], false);
        assert_eq!(answer.body["scope"], "lan");
        let remote = verify(store.pool(), peer(REMOTE), &body).await;
        assert_eq!(remote.status, 403);
        store.close().await;
    }

    #[tokio::test]
    async fn a_rotated_token_is_claimed_once_by_the_broadcast_process() {
        let _guard = broadcast_lock().await;
        let store = store_with_owner().await;
        let enabled = send(&store, "POST", r#"{"action":"broadcast-on"}"#, LOOPBACK).await;
        let old = enabled.body["broadcast_token"]
            .as_str()
            .expect("a token")
            .to_owned();

        let rotated = send(&store, "POST", r#"{"action":"broadcast-rotate"}"#, LOOPBACK).await;
        assert_eq!(rotated.status, 200, "{:?}", rotated.body);
        let new = rotated.body["broadcast_token"]
            .as_str()
            .expect("the rotation returns the new token")
            .to_owned();
        assert_ne!(new, old);

        // The old token is revoked the moment the rotation lands.
        let old_body = serde_json::to_vec(&serde_json::json!({"token": old})).unwrap();
        assert_eq!(
            verify(store.pool(), peer(LOOPBACK), &old_body).await.body["valid"],
            false
        );

        // A process that does not hold the old token cannot claim the new one,
        // and a remote peer has no route at all.
        let wrong =
            serde_json::to_vec(&serde_json::json!({"token": "aerie-broadcast-other"})).unwrap();
        assert_eq!(claim(peer(LOOPBACK), &wrong).body["claimed"], false);
        assert_eq!(claim(peer(REMOTE), &old_body).status, 403);

        // The process that does hold it gets the new value once.
        let claimed = claim(peer(LOOPBACK), &old_body);
        assert_eq!(claimed.status, 200, "{:?}", claimed.body);
        assert_eq!(claimed.body["claimed"], true);
        assert_eq!(claimed.body["token"], new);
        assert_eq!(claim(peer(LOOPBACK), &old_body).body["claimed"], false);

        // And the claimed value is the one the hub accepts.
        let new_body = serde_json::to_vec(&serde_json::json!({"token": new})).unwrap();
        assert_eq!(
            verify(store.pool(), peer(LOOPBACK), &new_body).await.body["valid"],
            true
        );
        // The card never showed the old value again.
        let read = send(&store, "GET", "", LOOPBACK).await;
        assert!(read.body.get("broadcast_token").is_none());
        store.close().await;
    }

    #[tokio::test]
    async fn the_broadcast_address_is_stored_and_read_back() {
        let store = store_with_owner().await;
        let answer = send(
            &store,
            "POST",
            r#"{"action":"broadcast-url","url":"http://192.168.1.5:7090"}"#,
            LOOPBACK,
        )
        .await;
        assert_eq!(answer.status, 200, "{:?}", answer.body);
        assert_eq!(answer.body["broadcast_url"], "http://192.168.1.5:7090");
        let read = send(&store, "GET", "", LOOPBACK).await;
        assert_eq!(read.body["broadcast_url"], "http://192.168.1.5:7090");
        let bad = send(
            &store,
            "POST",
            r#"{"action":"broadcast-url","url":"not a url"}"#,
            LOOPBACK,
        )
        .await;
        assert_eq!(bad.status, 400);
        store.close().await;
    }
}
