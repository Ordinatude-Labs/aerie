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

/// The sentence a hidden connector surface answers with, so a read and a write say the same thing.
pub const HIDDEN: &str = "The usage profile hides integrations; Settings -> How you work turns it back \
                          on. Nothing was deleted.";

/// Answers a connector read or one change.
pub async fn answer(pool: &AnyPool, method: &str, body: &[u8], peer: SocketAddr) -> HttpAnswer {
    if !peer.ip().is_loopback() {
        return crate::collaboration::refusal(
            ApiErrorCode::PolicyDenied,
            "the window writes connectors from the machine the hub runs on",
        );
    }
    let on = match aerie_store::profiles::current(pool).await {
        Ok(profile) => profile.integrations,
        Err(error) => return crate::collaboration::store_refusal(&error),
    };
    match method {
        "GET" => read(pool, on).await,
        "POST" => {
            if !on {
                return crate::collaboration::refusal(ApiErrorCode::PolicyDenied, HIDDEN);
            }
            match change(pool, body).await {
                Ok(()) => read(pool, true).await,
                Err(error) => crate::collaboration::store_refusal(&error),
            }
        }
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
    preset: String,
    #[serde(default)]
    operations: Vec<ChangeOperation>,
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
    /// The transport kind: `rest`, `sql`, `smtp`, `imap`, or `syslog`.
    #[serde(default = "rest_kind")]
    transport: String,
    /// A SQL transport's one read statement.
    #[serde(default)]
    statement: String,
    /// An SMTP or IMAP transport's login name.
    #[serde(default)]
    login: String,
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

/// The transport a connector add uses when the body names none.
fn rest_kind() -> String {
    aerie_store::connectors::KIND_REST.to_owned()
}

/// One operation the window sends in an add.
#[derive(serde::Deserialize)]
struct ChangeOperation {
    name: String,
    op: String,
    method: String,
    template: String,
}

/// Applies one add, assign, or deny.
async fn change(pool: &AnyPool, body: &[u8]) -> aerie_core::Result<()> {
    let change = serde_json::from_slice::<Change>(body)
        .map_err(|_| AerieError::Invalid("the body is not a connector change".to_owned()))?;
    match change.action.trim() {
        "add" => add_connector(pool, &change).await?,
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

/// The target fields a connector add resolves, from the body or its preset.
struct AddedTarget {
    name: String,
    scope_kind: String,
    host: String,
    port: u16,
    path_prefixes: Vec<String>,
}

/// Adds one connector from a change body and audits it.
async fn add_connector(pool: &AnyPool, change: &Change) -> aerie_core::Result<()> {
    // A schema with a typo is a sentence here, not a failed request later.
    crate::schema::validate_schema(&change.schema)?;
    let built_in = preset_of(change)?;
    let transport = change.transport.trim().to_ascii_lowercase();
    if !aerie_store::connectors::is_known_kind(&transport) {
        return Err(AerieError::Invalid(format!(
            "{transport:?} is not a connector kind; the kinds are {}",
            aerie_store::connectors::KINDS.join(", ")
        )));
    }
    let mut target = target_of(change, built_in);
    if transport != aerie_store::connectors::KIND_REST && target.path_prefixes.is_empty() {
        target.path_prefixes = vec!["/".to_owned()];
    }
    let (operation_rows, template) = operations_of(change, built_in);
    let template = if transport != aerie_store::connectors::KIND_REST && template.is_empty() {
        "/".to_owned()
    } else {
        template
    };
    let operations: Vec<aerie_store::connectors::NewOperation<'_>> = operation_rows
        .iter()
        .map(
            |(name, op, method, template)| aerie_store::connectors::NewOperation {
                name,
                op,
                method,
                template,
            },
        )
        .collect();
    let prefixes = target.path_prefixes.join("\n");
    let connector = aerie_store::connectors::add(
        pool,
        &aerie_store::connectors::NewConnector {
            name: &target.name,
            kind: &transport,
            statement: &change.statement,
            login: &change.login,
            scope_kind: &target.scope_kind,
            scope_id: &change.scope_id,
            host: &target.host,
            port: target.port,
            path_prefixes: &prefixes,
            request_template: &template,
            operations: &operations,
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
            "preset": change.preset.trim(),
            "host": connector.host,
            "port": connector.port,
            "operations": connector.operations.iter().map(|operation| operation.name.as_str()).collect::<Vec<_>>(),
        }),
    )
    .await;
    Ok(())
}

/// Resolves the preset a change names, or `None` when it names none.
fn preset_of(
    change: &Change,
) -> aerie_core::Result<Option<&'static aerie_store::connectors::Preset>> {
    if change.preset.trim().is_empty() {
        return Ok(None);
    }
    aerie_store::connectors::preset(&change.preset)
        .map(Some)
        .ok_or_else(|| {
            AerieError::Invalid(format!(
                "{:?} is not a connector preset; list them with `connector presets`",
                change.preset.trim()
            ))
        })
}

/// Resolves the target fields from the body, falling back to the preset.
fn target_of(change: &Change, built_in: Option<&aerie_store::connectors::Preset>) -> AddedTarget {
    let name = if change.name.trim().is_empty() {
        built_in
            .map(|preset| preset.id.to_owned())
            .unwrap_or_default()
    } else {
        change.name.trim().to_owned()
    };
    let scope_kind = if change.scope_kind.trim().is_empty() {
        built_in
            .map(|preset| preset.scope_kind.to_owned())
            .unwrap_or_else(|| "project".to_owned())
    } else {
        change.scope_kind.trim().to_owned()
    };
    let host = if change.host.trim().is_empty() {
        built_in
            .map(|preset| preset.host.to_owned())
            .unwrap_or_default()
    } else {
        change.host.trim().to_owned()
    };
    let port = if change.port == 0 {
        built_in.map(|preset| preset.port).unwrap_or_default()
    } else {
        change.port
    };
    let given: Vec<String> = change
        .path_prefixes
        .iter()
        .map(|prefix| prefix.trim().to_owned())
        .filter(|prefix| !prefix.is_empty())
        .collect();
    let path_prefixes = if given.is_empty() {
        built_in
            .map(|preset| {
                preset
                    .path_prefixes
                    .iter()
                    .map(|prefix| (*prefix).to_owned())
                    .collect()
            })
            .unwrap_or_default()
    } else {
        given
    };
    AddedTarget {
        name,
        scope_kind,
        host,
        port,
        path_prefixes,
    }
}

/// Resolves the operation rows and request template from the body or preset.
fn operations_of(
    change: &Change,
    built_in: Option<&aerie_store::connectors::Preset>,
) -> (Vec<(String, String, String, String)>, String) {
    let mut rows: Vec<(String, String, String, String)> = change
        .operations
        .iter()
        .map(|operation| {
            (
                operation.name.clone(),
                operation.op.clone(),
                operation.method.clone(),
                operation.template.clone(),
            )
        })
        .collect();
    if rows.is_empty()
        && let Some(preset) = built_in
    {
        rows = preset
            .operations
            .iter()
            .map(|operation| {
                (
                    operation.name.to_owned(),
                    operation.op.to_owned(),
                    operation.method.to_owned(),
                    operation.template.to_owned(),
                )
            })
            .collect();
    }
    let template = if change.template.trim().is_empty() {
        rows.first()
            .map(|(_, _, _, template)| template.clone())
            .unwrap_or_default()
    } else {
        change.template.trim().to_owned()
    };
    (rows, template)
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
        "statement": connector.statement,
        "login": connector.login,
        "scope_kind": connector.scope_kind,
        "scope_id": connector.scope_id,
        "host": connector.host,
        "port": connector.port,
        "path_prefixes": connector.path_prefixes,
        "template": connector.request_template,
        "operations": connector.operations.iter().map(operation_json).collect::<Vec<_>>(),
        "read_credential": !connector.credential.is_empty(),
        "write_credential": !connector.write_credential.is_empty(),
        "allow_private": connector.allow_private,
        "allow_delete": connector.allow_delete,
        "rate_limit": connector.rate_limit,
        "rate_window": connector.rate_window,
        "enabled": connector.enabled,
    })
}

/// One operation as JSON.
pub(crate) fn operation_json(
    operation: &aerie_store::connectors::ConnectorOperation,
) -> serde_json::Value {
    serde_json::json!({
        "name": operation.name,
        "op": operation.op.as_str(),
        "method": operation.method,
        "template": operation.template,
    })
}

/// One built-in preset as JSON.
pub(crate) fn preset_json(preset: &aerie_store::connectors::Preset) -> serde_json::Value {
    serde_json::json!({
        "id": preset.id,
        "title": preset.title,
        "summary": preset.summary,
        "host": preset.host,
        "port": preset.port,
        "path_prefixes": preset.path_prefixes,
        "scope_kind": preset.scope_kind,
        "operations": preset.operations.iter().map(|operation| serde_json::json!({
            "name": operation.name,
            "op": operation.op,
            "method": operation.method,
            "template": operation.template,
        })).collect::<Vec<_>>(),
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
async fn read(pool: &AnyPool, on: bool) -> HttpAnswer {
    if !on {
        return HttpAnswer {
            status: 200,
            body: serde_json::json!({
                "on": false,
                "hidden": true,
                "connectors": Vec::<serde_json::Value>::new(),
                "denies": Vec::<serde_json::Value>::new(),
                "presets": Vec::<serde_json::Value>::new(),
                "scopes": ["environment", "project", "board", "queue", "system"],
                "ops": ["read", "query", "create", "update", "delete", "webhook"],
                "message": HIDDEN,
            }),
        };
    }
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
            "on": true,
            "hidden": false,
            "connectors": connectors.iter().map(connector_json).collect::<Vec<_>>(),
            "denies": denies.iter().map(deny_json).collect::<Vec<_>>(),
            "presets": aerie_store::connectors::PRESETS.iter().map(preset_json).collect::<Vec<_>>(),
            "scopes": ["environment", "project", "board", "queue", "system"],
            "ops": ["read", "query", "create", "update", "delete", "webhook"],
            "message": "",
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
        let mut profile = aerie_store::profiles::current(store.pool()).await.unwrap();
        profile.integrations = true;
        aerie_store::profiles::set_toggles(store.pool(), &profile)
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
    async fn the_profile_toggle_hides_connectors_and_refuses_a_write() {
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
        })
        .to_string();
        let made = answer(store.pool(), "POST", body.as_bytes(), loopback()).await;
        assert_eq!(made.status, 200, "{:?}", made.body);
        let mut profile = aerie_store::profiles::current(store.pool()).await.unwrap();
        profile.integrations = false;
        aerie_store::profiles::set_toggles(store.pool(), &profile)
            .await
            .unwrap();
        let hidden = answer(store.pool(), "GET", b"", loopback()).await;
        assert_eq!(hidden.status, 200);
        assert_eq!(hidden.body["on"], false);
        assert_eq!(hidden.body["hidden"], true);
        assert!(hidden.body["connectors"].as_array().unwrap().is_empty());
        assert!(
            hidden.body["message"]
                .as_str()
                .unwrap()
                .contains("Nothing was deleted"),
            "{}",
            hidden.body["message"]
        );
        let refused = answer(store.pool(), "POST", body.as_bytes(), loopback()).await;
        assert_eq!(refused.status, 403);
        assert!(
            refused.body.to_string().contains("usage profile"),
            "{:?}",
            refused.body
        );
        // The rows are still there; turning the toggle back on returns them.
        profile.integrations = true;
        aerie_store::profiles::set_toggles(store.pool(), &profile)
            .await
            .unwrap();
        let shown = answer(store.pool(), "GET", b"", loopback()).await;
        assert_eq!(shown.body["on"], true);
        assert_eq!(shown.body["connectors"].as_array().unwrap().len(), 1);
        store.close().await;
    }

    #[tokio::test]
    async fn the_route_lists_presets_and_adds_one_without_a_network_call() {
        let store = store().await;
        let listed = answer(store.pool(), "GET", b"", loopback()).await;
        let presets = listed.body["presets"].as_array().unwrap();
        assert!(presets.iter().any(|preset| preset["id"] == "github"));
        assert!(presets.iter().any(|preset| preset["id"] == "zendesk"));
        assert!(
            presets.iter().any(|preset| preset["operations"]
                .as_array()
                .is_some_and(|ops| ops.len() > 1)),
            "a preset declares more than one operation"
        );

        let body = serde_json::json!({
            "action": "add",
            "preset": "github",
            "scope_kind": "project",
            "scope_id": "aerie",
            // The window sends its empty form fields; the preset fills them.
            "path_prefixes": [""],
            "template": "",
            "credential": "secret://ci/github/read",
            "write_credential": "secret://ci/github/write"
        })
        .to_string();
        let made = answer(store.pool(), "POST", body.as_bytes(), loopback()).await;
        assert_eq!(made.status, 200, "{:?}", made.body);
        let connector = &made.body["connectors"][0];
        assert_eq!(connector["name"], "github");
        assert_eq!(connector["host"], "api.github.com");
        assert_eq!(connector["port"], 443);
        assert_eq!(connector["scope_kind"], "project");
        let operations = connector["operations"].as_array().unwrap();
        assert!(operations.iter().any(|operation| {
            operation["name"] == "create"
                && operation["method"] == "POST"
                && operation["op"] == "create"
        }));
        // Listing and adding are store work: no socket was opened, and no request row exists.
        let calls: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM connector_requests")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(calls, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn the_route_adds_a_sql_transport_with_its_statement_and_login() {
        let store = store().await;
        let body = serde_json::json!({
            "action": "add",
            "name": "tickets",
            "transport": "sql",
            "scope_kind": "system",
            "scope_id": "reporting",
            "host": "reporting",
            "port": 5432,
            "statement": "SELECT id, state FROM tickets",
            "credential": "secret://ci/reporting/dsn"
        })
        .to_string();
        let made = answer(store.pool(), "POST", body.as_bytes(), loopback()).await;
        assert_eq!(made.status, 200, "{:?}", made.body);
        let connector = &made.body["connectors"][0];
        assert_eq!(connector["kind"], "sql");
        let stored = aerie_store::connectors::get(store.pool(), "tickets")
            .await
            .unwrap();
        assert_eq!(stored.statement, "SELECT id, state FROM tickets");
        assert_eq!(stored.operations[0].method, "SQL");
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
