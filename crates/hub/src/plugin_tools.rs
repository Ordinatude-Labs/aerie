//! The catalogue and the call path for plugin tools (ADR 0052).
//!
//! A tool that a signed MCP plugin declared in `plugin handshake` is an ordinary tool in the
//! assistant's catalogue: it is offered with the server's own input schema, and every call goes
//! through the same [`crate::tools::Gate`] as a host command. This module is only the two ends of
//! that path — what the catalogue reads, and how one approved call reaches the plugin.
//!
//! # What the host can and cannot promise
//!
//! A plugin is its own process or its own HTTP service. The manifest's permissions are a
//! declaration a person reads; the host cannot make a `file_root` binding true inside a process it
//! does not own. This module therefore passes no secret value to a plugin, and the tool arguments
//! are the only input a plugin receives. A plugin that needs a credential has no bridge here yet,
//! and the guide says so rather than pretending a lease was delivered.
//!
//! # One call, no retries
//!
//! An HTTP or stdio plugin is contacted once per approved call. A timeout or a transport failure is
//! returned to the model because the host cannot know whether the server acted. The transport's own
//! timeouts and response caps apply unchanged.

use aerie_core::canonical::to_canonical_string;
use aerie_core::{AerieError, Result};
use aerie_mcp::ToolName;
use aerie_mcp::manifest::{Capability, Kind, Manifest};
use aerie_store::plugins::Tool as StoredTool;
use aerie_store::plugins::{self, Plugin, State};
use serde_json::Value;
use sqlx::AnyPool;

use aerie_llm::ToolSpec;

/// Returns the tool a catalogue entry names, or `None` when the row is no longer offered.
///
/// A tool is offered only when its plugin row is `installed` and enabled (the store's query does
/// that), the handshake recorded it, and the stored manifest is an MCP server that declares the
/// MCP capability. A quarantined or uninstalled plugin contributes nothing, so a quarantine takes
/// effect on the next read without a restart.
async fn offered(pool: &AnyPool, plugin: &Plugin, stored: &StoredTool, schema: &Value) -> bool {
    if plugin.state != State::Installed || !plugin.enabled {
        return false;
    }
    let Ok(manifest) = plugins::manifest(pool, &plugin.id).await else {
        return false;
    };
    if manifest.kind != Kind::McpServer || !manifest.permitted(&Capability::McpServer) {
        return false;
    }
    let Ok(name) = ToolName::parse(&stored.tool_name) else {
        return false;
    };
    name.server() == plugin.plugin_id && schema.is_object()
}

/// Returns the catalogue entries of every installed plugin tool.
///
/// The list is read from the store on every turn, so the assistant and `plugin tools` cannot
/// disagree about what is offered. A plugin whose manifest does not verify contributes nothing: a
/// row that cannot prove what was installed is not a row whose tools should be shown to a model.
pub async fn catalogue(pool: &AnyPool) -> Vec<ToolSpec> {
    let rows = match plugins::tools(pool).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(%error, "the plugin tools could not be read for the catalogue");
            return Vec::new();
        }
    };
    let mut specs = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (plugin_name, stored) in rows {
        if !seen.insert(stored.tool_name.clone()) {
            // Two installed rows may declare the same namespaced tool (for example two versions
            // of one plugin). A model sees one name, so the catalogue names it once.
            continue;
        }
        let plugin = match plugins::get(pool, &stored.plugin_id).await {
            Ok(Some(plugin)) => plugin,
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(%error, "a plugin row could not be read for the catalogue");
                continue;
            }
        };
        let schema: Value = match serde_json::from_str(&stored.schema_json) {
            Ok(schema) => schema,
            Err(error) => {
                tracing::warn!(%error, plugin = %plugin.id, "a plugin tool schema is not JSON");
                continue;
            }
        };
        if !offered(pool, &plugin, &stored, &schema).await {
            continue;
        }
        let Ok(name) = ToolName::parse(&stored.tool_name) else {
            continue;
        };
        let publisher = if plugin.verified_publisher {
            "a verified publisher"
        } else {
            "a publisher this host did not verify"
        };
        specs.push(ToolSpec {
            name: stored.tool_name,
            description: format!(
                "Call the tool {tool} offered by the plugin {plugin_name} from {publisher}. \
                 Every call is shown to a person as a card. The plugin's manifest permissions are \
                 its claims, not a grant, and the host cannot enforce what the plugin process does \
                 with an answer.",
                tool = name.tool(),
            ),
            parameters: schema,
        });
    }
    specs
}

/// Returns the plugin, its manifest, and the tool part for one namespaced name.
///
/// This is the check a call makes before a card is raised or a connection is opened. A name that
/// the handshake did not record, a plugin that is not `installed`, a manifest that does not verify,
/// and a manifest that does not declare the MCP capability are all refusals.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no installed plugin records the tool,
/// [`AerieError::PolicyDenied`] when the plugin is not installed or its manifest does not declare
/// the capability, and [`AerieError::Integrity`] when the stored manifest does not verify.
pub async fn resolve(pool: &AnyPool, name: &str) -> Result<(Plugin, Manifest, String)> {
    let parsed = ToolName::parse(name)?;
    let recorded = plugins::tools(pool)
        .await?
        .into_iter()
        .find(|(_, tool)| tool.tool_name == name)
        .ok_or_else(|| {
            AerieError::NotFound(format!(
                "the plugin tool {name} is not recorded by an installed plugin; install it and run \
                 plugin handshake first"
            ))
        })?;
    let plugin = plugins::get(pool, &recorded.1.plugin_id)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("plugin row {}", recorded.1.plugin_id)))?;
    if plugin.state != State::Installed || !plugin.enabled {
        return Err(AerieError::PolicyDenied(format!(
            "the plugin {} is not installed and enabled, so its tool {name} is not offered",
            plugin.plugin_id
        )));
    }
    if parsed.server() != plugin.plugin_id {
        return Err(AerieError::Integrity(format!(
            "the tool {name} names the plugin {}, and its row belongs to {}",
            parsed.server(),
            plugin.plugin_id
        )));
    }
    let manifest = plugins::manifest(pool, &plugin.id).await?;
    if manifest.kind != Kind::McpServer {
        return Err(AerieError::PolicyDenied(format!(
            "the plugin {} is a {} plugin, and only an MCP server plugin offers tools",
            plugin.plugin_id,
            manifest.kind.as_str()
        )));
    }
    manifest.require(&Capability::McpServer)?;
    Ok((plugin, manifest, parsed.tool().to_owned()))
}

/// Builds the gate action for one plugin call.
///
/// The action names the plugin row, the plugin identifier, the publisher and the install-time
/// verification label, the namespaced tool, the canonical arguments, and the manifest's declared
/// permissions as claims. Two calls with different arguments are two actions, so a grant for one
/// does not authorise the other.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the arguments cannot be written as canonical JSON, and
/// [`AerieError::Internal`] when the canonical text cannot be read back as a value.
pub fn action(plugin: &Plugin, tool_name: &str, arguments: &Value) -> Result<Value> {
    let canonical = to_canonical_string(arguments)?;
    let arguments: Value = serde_json::from_str(&canonical).map_err(|error| {
        AerieError::Internal(format!("the canonical arguments do not parse: {error}"))
    })?;
    let claims: Value = serde_json::from_str(&plugin.permissions_json).unwrap_or(Value::Null);
    Ok(serde_json::json!({
        "plugin": plugin.id,
        "plugin_id": plugin.plugin_id,
        "publisher": plugin.publisher,
        "verified_publisher": plugin.verified_publisher,
        "tool": tool_name,
        "arguments": arguments,
        "claims": claims,
    }))
}

/// Calls one approved plugin tool once and returns its text.
///
/// The entry point selects the transport exactly as `plugin handshake` does: a URL is an HTTP
/// server reached only through the manifest's declared network hosts, and anything else is a bare
/// program started as a child with the manifest's declared file roots and an empty environment.
///
/// The host lists the server's tools before the call because both transports keep the listed names
/// as their allowlist. The tool name still has to be one the handshake recorded: [`resolve`] checks
/// that before this function runs.
///
/// # Errors
///
/// Returns the transport's error unchanged. Nothing is retried: a plugin call is not repeated on a
/// timeout or a transport failure.
pub async fn call(manifest: &Manifest, tool: &str, arguments: &Value) -> Result<String> {
    if manifest.entry_point.starts_with("http") {
        let limits = aerie_mcp::http::HttpLimits {
            allowed_hosts: manifest.permissions.network_hosts.clone(),
            ..aerie_mcp::http::HttpLimits::default()
        };
        let mut client = aerie_mcp::http::Client::connect(&manifest.entry_point, limits)?;
        client
            .initialize("aerie-hub", env!("CARGO_PKG_VERSION"))
            .await?;
        let declared = client.list_tools().await?;
        if !declared.iter().any(|entry| entry.name == tool) {
            let _ = client.close().await;
            return Err(AerieError::PolicyDenied(format!(
                "the plugin did not list the tool {tool}, and an unlisted tool is denied"
            )));
        }
        let result = client.call_tool(tool, arguments).await;
        let _ = client.close().await;
        return result;
    }

    let roots = manifest
        .permissions
        .file_roots
        .iter()
        .map(std::path::PathBuf::from)
        .collect::<Vec<_>>();
    let mut server = aerie_mcp::stdio::Server::spawn(
        &manifest.entry_point,
        &[],
        &[],
        &roots,
        aerie_mcp::stdio::Limits::default(),
    )?;
    let outcome = async {
        server
            .initialize("aerie-hub", env!("CARGO_PKG_VERSION"))
            .await?;
        let declared = server.list_tools().await?;
        if !declared.iter().any(|entry| entry.name == tool) {
            return Err(AerieError::PolicyDenied(format!(
                "the plugin did not list the tool {tool}, and an unlisted tool is denied"
            )));
        }
        server.call_tool(tool, arguments).await
    }
    .await;
    let _ = server.close().await;
    outcome
}
