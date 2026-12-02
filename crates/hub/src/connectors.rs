//! The connector route: what may be reached, the deny list, and one assignment (§7.15).
//!
//! The interface is the store's: one host, one port, a path template, a scope, a read and a write
//! credential reference, and a deny list. This route is how a person creates that row and says which
//! bot may use it. It sends no request; the tools do, through the same row and the same checks.
//!
//! Loopback only, like the other installation surfaces: a connector is a target a bot may reach, and
//! the person who writes it down is the owner at this machine.

use std::net::SocketAddr;

use aerie_core::AerieError;
use aerie_openai_api::ApiErrorCode;
use sqlx::AnyPool;

use crate::admin_api::Answer as HttpAnswer;

/// The path that reads and changes connectors.
pub const PATH: &str = "/connectors";

/// Answers a connector read or one change.
pub async fn answer(pool: &AnyPool, method: &str, body: &[u8], peer: SocketAddr) -> HttpAnswer {
    if !peer.ip().is_loopback() {
        return crate::collaboration::refusal(
            ApiErrorCode::PolicyDenied,
            "the window writes connectors from the machine the hub runs on",
        );
    }
    match method {
        "GET" => read(pool).await,
        "POST" => match change(pool, body).await {
            Ok(()) => read(pool).await,
            Err(error) => crate::collaboration::store_refusal(&error),
        },
        other => crate::collaboration::refusal(
            ApiErrorCode::MethodNotAllowed,
            format!("use GET or POST for connectors, not {other}"),
        ),
    }
}

/// One connector or deny change, as the window sends it.
#[derive(serde::Deserialize)]
struct Change {
    action: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    scope_kind: String,
    #[serde(default)]
    scope_id: String,
    #[serde(default)]
    host: String,
    #[serde(default)]
    port: u16,
    #[serde(default)]
    path_prefixes: Vec<String>,
    #[serde(default)]
    template: String,
    #[serde(default)]
    schema: String,
    #[serde(default)]
    credential: String,
    #[serde(default)]
    write_credential: String,
    #[serde(default)]
    allow_private: bool,
    #[serde(default)]
    allow_delete: bool,
    #[serde(default)]
    rate_limit: i64,
    #[serde(default)]
    rate_window: i64,
    #[serde(default)]
    connector: String,
    #[serde(default)]
    bot: String,
    #[serde(default)]
    write: bool,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    value: String,
    #[serde(default)]
    note: String,
}

/// Applies one add, assign, or deny.
async fn change(pool: &AnyPool, body: &[u8]) -> aerie_core::Result<()> {
    let change = serde_json::from_slice::<Change>(body)
        .map_err(|_| AerieError::Invalid("the body is not a connector change".to_owned()))?;
    match change.action.trim() {
        "add" => {
            // A schema with a typo is a sentence here, not a failed request later.
            crate::connector::validate_schema(&change.schema)?;
            let prefixes = change.path_prefixes.join("\n");
            let connector = aerie_store::connectors::add(
                pool,
                &aerie_store::connectors::NewConnector {
                    name: &change.name,
                    scope_kind: if change.scope_kind.trim().is_empty() {
                        "project"
                    } else {
                        change.scope_kind.trim()
                    },
                    scope_id: &change.scope_id,
                    host: &change.host,
                    port: change.port,
                    path_prefixes: &prefixes,
                    request_template: &change.template,
                    response_schema: &change.schema,
                    credential: &change.credential,
                    write_credential: &change.write_credential,
                    allow_private: change.allow_private,
                    allow_delete: change.allow_delete,
                    rate_limit: if change.rate_limit > 0 {
                        change.rate_limit
                    } else {
                        30
                    },
                    rate_window: if change.rate_window > 0 {
                        change.rate_window
                    } else {
                        60
                    },
                    created_by: None,
                },
            )
            .await?;
            audit(
                pool,
                "connector.added",
                serde_json::json!({
                    "connector": connector.name,
                    "connector_id": connector.id,
                    "host": connector.host,
                    "port": connector.port,
                }),
            )
            .await;
        }
        "assign" => {
            aerie_store::connectors::assign(
                pool,
                &change.connector,
                &change.bot,
                true,
                change.write,
                None,
            )
            .await?;
            audit(
                pool,
                "connector.assigned",
                serde_json::json!({
                    "connector": change.connector,
                    "bot": change.bot,
                    "read": true,
                    "write": change.write,
                }),
            )
            .await;
        }
        "deny" => {
            aerie_store::connectors::deny(pool, &change.kind, &change.value, &change.note).await?;
            audit(
                pool,
                "connector.denied",
                serde_json::json!({
                    "kind": change.kind,
                    "value": change.value,
                }),
            )
            .await;
        }
        other => {
            return Err(AerieError::Invalid(format!(
                "{other:?} is not a connector action; use add, assign, or deny"
            )));
        }
    }
    Ok(())
}

/// Writes one audit row, and never the credential.
async fn audit(pool: &AnyPool, action: &str, detail: serde_json::Value) {
    if let Err(error) = aerie_store::append_audit(pool, None, None, action, &detail).await {
        tracing::warn!(%error, %action, "a connector change could not be audited");
    }
}

/// One connector as JSON: no credential value, only whether one is set.
pub(crate) fn connector_json(connector: &aerie_store::connectors::Connector) -> serde_json::Value {
    serde_json::json!({
        "name": connector.name,
        "kind": connector.kind,
        "scope_kind": connector.scope_kind,
        "scope_id": connector.scope_id,
        "host": connector.host,
        "port": connector.port,
        "path_prefixes": connector.path_prefixes,
        "template": connector.request_template,
        "read_credential": !connector.credential.is_empty(),
        "write_credential": !connector.write_credential.is_empty(),
        "allow_private": connector.allow_private,
        "allow_delete": connector.allow_delete,
        "rate_limit": connector.rate_limit,
        "rate_window": connector.rate_window,
        "enabled": connector.enabled,
    })
}

/// One deny-list row as JSON.
pub(crate) fn deny_json(denied: &aerie_store::connectors::Deny) -> serde_json::Value {
    serde_json::json!({
        "denied": denied.kind,
        "value": denied.value,
        "note": denied.note,
    })
}

/// The connectors and the deny list.
async fn read(pool: &AnyPool) -> HttpAnswer {
    let connectors = match aerie_store::connectors::list(pool).await {
        Ok(connectors) => connectors,
        Err(error) => return crate::collaboration::store_refusal(&error),
    };
    let denies = match aerie_store::connectors::denies(pool).await {
        Ok(denies) => denies,
        Err(error) => return crate::collaboration::store_refusal(&error),
    };
    HttpAnswer {
        status: 200,
        body: serde_json::json!({
            "connectors": connectors.iter().map(connector_json).collect::<Vec<_>>(),
            "denies": denies.iter().map(deny_json).collect::<Vec<_>>(),
            "scopes": ["environment", "project", "board", "queue", "system"],
            "ops": ["read", "query", "create", "update", "delete", "webhook"],
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    fn loopback() -> SocketAddr {
        "127.0.0.1:41240".parse().unwrap()
    }

    async fn store() -> Store {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        store
    }

    #[tokio::test]
    async fn a_connector_is_added_read_back_and_denied() {
        let store = store().await;
        let body = serde_json::json!({
            "action": "add",
            "name": "github",
            "scope_kind": "project",
            "scope_id": "aerie",
            "host": "api.github.com",
            "port": 443,
            "path_prefixes": ["/repos"],
            "template": "/repos/{owner}/{repo}/issues",
            "credential": "github-read",
            "rate_limit": 10,
            "rate_window": 60
        })
        .to_string();
        let made = answer(store.pool(), "POST", body.as_bytes(), loopback()).await;
        assert_eq!(made.status, 200, "{:?}", made.body);
        assert_eq!(made.body["connectors"].as_array().unwrap().len(), 1);
        assert_eq!(made.body["connectors"][0]["name"], "github");
        assert_eq!(made.body["connectors"][0]["read_credential"], true);

        let denied = serde_json::json!({
            "action": "deny",
            "kind": "host",
            "value": "evil.example",
            "note": "out of scope"
        })
        .to_string();
        let after = answer(store.pool(), "POST", denied.as_bytes(), loopback()).await;
        assert_eq!(after.body["denies"].as_array().unwrap().len(), 1);
        assert_eq!(after.body["denies"][0]["value"], "evil.example");
        store.close().await;
    }

    #[tokio::test]
    async fn a_malformed_response_schema_is_refused_before_the_row_exists() {
        let store = store().await;
        let body = serde_json::json!({
            "action": "add",
            "name": "typo",
            "scope_kind": "project",
            "scope_id": "aerie",
            "host": "example.com",
            "port": 443,
            "path_prefixes": ["/"],
            "template": "/x",
            "schema": {"type": "rumour"},
            "rate_limit": 1,
            "rate_window": 60
        })
        .to_string();
        let refused = answer(store.pool(), "POST", body.as_bytes(), loopback()).await;
        assert_eq!(refused.status, 400, "{:?}", refused.body);
        assert!(
            aerie_store::connectors::list(store.pool())
                .await
                .unwrap()
                .is_empty(),
            "a refused schema left a connector row"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_remote_peer_and_a_bad_scope_are_refused() {
        let store = store().await;
        let remote: SocketAddr = "10.0.0.5:41240".parse().unwrap();
        assert_eq!(answer(store.pool(), "GET", b"", remote).await.status, 403);
        let body = serde_json::json!({
            "action": "add",
            "name": "bad",
            "scope_kind": "galaxy",
            "scope_id": "x",
            "host": "example.com",
            "port": 443,
            "path_prefixes": ["/"],
            "template": "/x",
            "rate_limit": 1,
            "rate_window": 60
        })
        .to_string();
        assert_eq!(
            answer(store.pool(), "POST", body.as_bytes(), loopback())
                .await
                .status,
            400
        );
        store.close().await;
    }
}
