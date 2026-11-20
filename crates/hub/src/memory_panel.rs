//! The memory panel: what this installation remembers, and the edits a person makes to it (§7.45).
//!
//! The store already keeps the entries, the scope, the citation, the pin, and the expiry; this is
//! the loopback surface the window reads and changes them through. Nothing here is a model action:
//! a person pinning a claim or correcting a sentence is the point, and an entry the model wrote is
//! corrected by the same fields.
//!
//! The scope is part of an entry's identity for an edit, a pin, or a forget: an identifier alone is
//! a name another workspace could have been given, so the window sends back the scope it read.

use std::net::SocketAddr;

use aerie_core::{AerieError, now_unix};
use aerie_openai_api::ApiErrorCode;
use sqlx::AnyPool;

use crate::admin_api::Answer as HttpAnswer;

/// The path that reads and changes memory.
pub const PATH: &str = "/window/memory";

/// How many entries one read returns.
const LIST_LIMIT: i64 = 200;

/// Answers a memory read or one change.
pub async fn answer(
    pool: &AnyPool,
    method: &str,
    target: &str,
    raw: &[u8],
    end: usize,
    peer: SocketAddr,
) -> HttpAnswer {
    if !peer.ip().is_loopback() {
        return crate::collaboration::refusal(
            ApiErrorCode::PolicyDenied,
            "the window reads memory from the machine the hub runs on",
        );
    }
    let owner = match aerie_store::bootstrap::current_owner(pool).await {
        Ok(owner) => owner.user_id.to_string(),
        Err(error) => {
            tracing::warn!(%error, "the memory panel has no owner");
            return crate::collaboration::refusal(
                ApiErrorCode::NotFound,
                "this hub has no owner yet",
            );
        }
    };
    match method {
        "GET" => list(pool, target).await,
        "POST" => match change(pool, &owner, raw.get(end..).unwrap_or_default()).await {
            Ok(()) => list(pool, "").await,
            Err(error) => crate::collaboration::store_refusal(&error),
        },
        other => crate::collaboration::refusal(
            ApiErrorCode::MethodNotAllowed,
            format!("use GET or POST for memory, not {other}"),
        ),
    }
}

/// Reads the entries matching the query's words.
async fn list(pool: &AnyPool, target: &str) -> HttpAnswer {
    let query = target
        .split_once('?')
        .map(|(_, query)| query)
        .unwrap_or_default();
    let text = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(name, _)| *name == "text")
        .map(|(_, value)| crate::api::decode_query(value))
        .unwrap_or_default();
    let filter = aerie_store::memory::Filter {
        text: if text.trim().is_empty() {
            None
        } else {
            Some(text.trim())
        },
        limit: LIST_LIMIT,
        ..aerie_store::memory::Filter::default()
    };
    match aerie_store::memory::search(pool, &filter).await {
        Ok(entries) => HttpAnswer {
            status: 200,
            body: serde_json::json!({
                "entries": entries.iter().map(|entry| serde_json::json!({
                    "id": entry.id,
                    "text": entry.text,
                    "kind": entry.kind,
                    "scope": entry.scope,
                    "scope_key": entry.scope_key,
                    "source": entry.source,
                    "author": entry.author,
                    "confidence": entry.confidence,
                    "created_at": entry.created_at,
                    "expires_at": entry.expires_at,
                    "pinned": entry.pinned,
                    "embedding_model": entry.embedding_model,
                    "shared": entry.shared,
                    "origin_peer": entry.origin_peer,
                })).collect::<Vec<_>>(),
                "kinds": aerie_store::memory::KINDS,
                "scopes": aerie_store::memory::SCOPES,
            }),
        },
        Err(error) => crate::collaboration::store_refusal(&error),
    }
}

/// One change the window asked for.
#[derive(serde::Deserialize)]
struct Change {
    action: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    scope_key: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    confidence: Option<f64>,
    #[serde(default)]
    days: Option<i64>,
}

/// Applies one add, pin, unpin, edit, or forget.
async fn change(pool: &AnyPool, owner: &str, body: &[u8]) -> aerie_core::Result<()> {
    let change = serde_json::from_slice::<Change>(body)
        .map_err(|_| AerieError::Invalid("the body is not a memory change".to_owned()))?;
    match change.action.trim() {
        "add" => {
            let kind = if change.kind.trim().is_empty() {
                "fact"
            } else {
                change.kind.trim()
            };
            let scope = if change.scope.trim().is_empty() {
                "workspace"
            } else {
                change.scope.trim()
            };
            let days = change.days.unwrap_or(0);
            if days < 0 {
                return Err(AerieError::Invalid(
                    "a memory expiry is a positive number of days".to_owned(),
                ));
            }
            let scope_key = scope_key_for(owner, scope, &change.scope_key)?;
            aerie_store::memory::add(
                pool,
                &aerie_store::memory::New {
                    text: &change.text,
                    kind,
                    scope,
                    scope_key: &scope_key,
                    source: &change.source,
                    author: owner,
                    confidence: change.confidence.unwrap_or(1.0),
                    expires_at: if days == 0 {
                        None
                    } else {
                        Some(now_unix() + days.saturating_mul(86_400))
                    },
                },
            )
            .await?;
        }
        // A user-scoped entry is filed under the account, so the owner need not know its own id.
        "pin" => {
            aerie_store::memory::pin(pool, &change.id, &change.scope_key, true).await?;
        }
        "unpin" => {
            aerie_store::memory::pin(pool, &change.id, &change.scope_key, false).await?;
        }
        "edit" => {
            aerie_store::memory::edit(pool, &change.id, &change.scope_key, &change.text).await?;
        }
        "forget" => {
            aerie_store::memory::forget(pool, &change.id, &change.scope_key).await?;
        }
        "share" => {
            aerie_store::memory::set_shared(pool, &change.id, &change.scope_key, true).await?;
        }
        "unshare" => {
            aerie_store::memory::set_shared(pool, &change.id, &change.scope_key, false).await?;
        }
        other => {
            return Err(AerieError::Invalid(format!(
                "{other:?} is not add, pin, unpin, edit, forget, share, or unshare"
            )));
        }
    }
    Ok(())
}

/// The key an entry is filed under: the owner for a user scope, and what was typed otherwise.
fn scope_key_for(owner: &str, scope: &str, typed: &str) -> aerie_core::Result<String> {
    if scope == "user" {
        return Ok(owner.to_owned());
    }
    if typed.trim().is_empty() {
        return Err(AerieError::Invalid(format!(
            "a {scope} memory names what it belongs to"
        )));
    }
    Ok(typed.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    fn loopback() -> SocketAddr {
        "127.0.0.1:41237".parse().unwrap()
    }

    async fn store() -> Store {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        store
    }

    #[tokio::test]
    async fn an_added_entry_is_listed_pinned_edited_and_forgotten() {
        let store = store().await;
        let added = answer(
            store.pool(),
            "POST",
            PATH,
            br#"{"action":"add","text":"the deploy key lives in 1Password","kind":"fact","scope":"workspace","scope_key":"aerie","source":"docs/deploy.md"}"#,
            0,
            loopback(),
        )
        .await;
        assert_eq!(added.status, 200, "{:?}", added.body);
        let entries = added.body["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["text"], "the deploy key lives in 1Password");
        let id = entries[0]["id"].as_str().unwrap().to_owned();

        let pinned = answer(
            store.pool(),
            "POST",
            PATH,
            format!(r#"{{"action":"pin","id":"{id}","scope_key":"aerie"}}"#).as_bytes(),
            0,
            loopback(),
        )
        .await;
        assert_eq!(pinned.body["entries"][0]["pinned"], true);

        let edited = answer(
            store.pool(),
            "POST",
            PATH,
            format!(r#"{{"action":"edit","id":"{id}","scope_key":"aerie","text":"the deploy key lives in the vault"}}"#).as_bytes(),
            0,
            loopback(),
        )
        .await;
        assert_eq!(
            edited.body["entries"][0]["text"],
            "the deploy key lives in the vault"
        );

        let forgotten = answer(
            store.pool(),
            "POST",
            PATH,
            format!(r#"{{"action":"forget","id":"{id}","scope_key":"aerie"}}"#).as_bytes(),
            0,
            loopback(),
        )
        .await;
        assert_eq!(forgotten.body["entries"].as_array().unwrap().len(), 0);

        // The owner needs no id for a user-scoped entry.
        let user = answer(
            store.pool(),
            "POST",
            PATH,
            br#"{"action":"add","text":"prefers short answers","kind":"preference","scope":"user"}"#,
            0,
            loopback(),
        )
        .await;
        assert_eq!(user.status, 200, "{:?}", user.body);
        assert_eq!(
            user.body["entries"][0]["scope_key"],
            user.body["entries"][0]["author"].as_str().unwrap()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_remote_peer_and_a_kind_off_the_list_are_refused() {
        let store = store().await;
        let remote: SocketAddr = "10.0.0.5:41237".parse().unwrap();
        assert_eq!(
            answer(store.pool(), "GET", PATH, b"", 0, remote)
                .await
                .status,
            403
        );
        let refused = answer(
            store.pool(),
            "POST",
            PATH,
            br#"{"action":"add","text":"x","kind":"rumour","scope":"workspace","scope_key":"aerie"}"#,
            0,
            loopback(),
        )
        .await;
        assert_eq!(refused.status, 400);
        let bad = answer(
            store.pool(),
            "POST",
            PATH,
            br#"{"action":"rewrite"}"#,
            0,
            loopback(),
        )
        .await;
        assert_eq!(bad.status, 400);
        store.close().await;
    }
}
