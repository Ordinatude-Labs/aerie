//! Installed plugins, their grants, and their tools.
//!
//! A plugin is installed only when its manifest verifies. [`install`] records
//! the manifest hash, the signature, and the key identifier with the row, so
//! an auditor can tell which document was installed. A hand edit of the row
//! changes the document that the hash covers, and the row stops verifying.
//!
//! The permission rows are the grant, and nothing else. [`install`] writes one
//! row for each declared entry, and no function writes a row for an entry that
//! the manifest did not declare. An undeclared capability is denied.
//!
//! A row keeps its history. [`set_state`] moves a plugin between
//! [`State::Installed`], [`State::Quarantined`], and [`State::Uninstalled`],
//! and the migration rejects DELETE. A quarantined plugin keeps its tool rows,
//! and the state gates them, so [`tools`] lists only the tools of an installed
//! plugin.
//!
//! The audit row for an install names the plugin identifier, the version, the
//! manifest hash, and the publisher. It never holds a secret name or a file
//! root value.

use crate::pool::read_flag;
use aerie_core::{AerieError, Result, now_unix};
use aerie_mcp::ToolName;
use aerie_mcp::manifest::Manifest;
use serde_json::json;
use sqlx::{AnyPool, Row};

use crate::audit::append_audit;

/// The state of one installed plugin.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// The plugin is installed and its tools are in the tool list.
    Installed,
    /// The plugin stopped responding, and its tools are out of the tool list.
    Quarantined,
    /// The plugin was uninstalled, and its row keeps its history.
    Uninstalled,
}

impl State {
    /// Every state that the schema accepts.
    pub const ALL: [Self; 3] = [Self::Installed, Self::Quarantined, Self::Uninstalled];

    /// Returns the stored name of the state.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Quarantined => "quarantined",
            Self::Uninstalled => "uninstalled",
        }
    }

    /// Returns the state for a stored name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Integrity`] for a name that the schema does not
    /// allow, which means that the row was edited by hand.
    pub fn from_stored(stored: &str) -> Result<Self> {
        match stored {
            "installed" => Ok(Self::Installed),
            "quarantined" => Ok(Self::Quarantined),
            "uninstalled" => Ok(Self::Uninstalled),
            other => Err(AerieError::Integrity(format!(
                "the plugin state {other} is not one that the schema allows"
            ))),
        }
    }
}

/// The kind of one granted permission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PermissionKind {
    /// A network host that the plugin may reach.
    NetworkHost,
    /// A file root that the plugin may open.
    FileRoot,
    /// A secret name that the plugin may request.
    SecretName,
    /// An artifact type that the plugin may produce.
    ArtifactType,
}

impl PermissionKind {
    /// Returns the stored name of the permission kind.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NetworkHost => "network_host",
            Self::FileRoot => "file_root",
            Self::SecretName => "secret_name",
            Self::ArtifactType => "artifact_type",
        }
    }

    /// Returns the permission kind for a stored name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Integrity`] for a name that the schema does not
    /// allow, which means that the row was edited by hand.
    pub fn from_stored(stored: &str) -> Result<Self> {
        match stored {
            "network_host" => Ok(Self::NetworkHost),
            "file_root" => Ok(Self::FileRoot),
            "secret_name" => Ok(Self::SecretName),
            "artifact_type" => Ok(Self::ArtifactType),
            other => Err(AerieError::Integrity(format!(
                "the plugin permission type {other} is not one that the schema allows"
            ))),
        }
    }
}

/// One installed plugin.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Plugin {
    /// The row identifier.
    pub id: String,
    /// The stable plugin identifier from the manifest.
    pub plugin_id: String,
    /// The stored plugin kind.
    pub kind: String,
    /// The display name.
    pub name: String,
    /// The exact pinned version.
    pub version: String,
    /// The publisher name.
    pub publisher: String,
    /// The SHA-256 digest of the manifest content, in hex.
    pub manifest_sha256: String,
    /// The detached signature over the manifest content, in hex.
    pub signature: Option<String>,
    /// The identifier of the signing key.
    pub key_id: Option<String>,
    /// The declared permissions as a JSON document.
    pub permissions_json: String,
    /// Whether the plugin is enabled.
    pub enabled: bool,
    /// Whether the publisher is verified.
    pub verified_publisher: bool,
    /// The state that the plugin is in now.
    pub state: State,
    /// When the plugin was installed, in Unix seconds.
    pub installed_at: i64,
    /// When the row last changed, in Unix seconds.
    pub updated_at: i64,
}

/// One tool that an installed plugin declares.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tool {
    /// The row identifier of the plugin that owns the tool.
    pub plugin_id: String,
    /// The namespaced tool name.
    pub tool_name: String,
    /// The JSON schema of the tool input.
    pub schema_json: String,
    /// Whether the tool is in the tool list.
    pub enabled: bool,
}

/// The columns that [`Plugin`] needs, in the order of [`plugin_from_row`].
const COLUMNS: &str = "id, plugin_id, kind, name, version, publisher, manifest_sha256, \
                       signature, key_id, permissions_json, enabled, verified_publisher, \
                       state, installed_at, updated_at";

fn plugin_from_row(row: &sqlx::any::AnyRow) -> Result<Plugin> {
    Ok(Plugin {
        id: row.try_get("id")?,
        plugin_id: row.try_get("plugin_id")?,
        kind: row.try_get("kind")?,
        name: row.try_get("name")?,
        version: row.try_get("version")?,
        publisher: row.try_get("publisher")?,
        manifest_sha256: row.try_get("manifest_sha256")?,
        signature: row.try_get("signature")?,
        key_id: row.try_get("key_id")?,
        permissions_json: row.try_get("permissions_json")?,
        enabled: read_flag(row, "enabled")?,
        verified_publisher: read_flag(row, "verified_publisher")?,
        state: State::from_stored(&row.try_get::<String, _>("state")?)?,
        installed_at: row.try_get("installed_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Returns the manifest that a plugin was installed from.
///
/// The stored document is parsed and its hash is checked again, so a hand edit
/// of the row stops the plugin from starting instead of running something that
/// was never signed. A row that was stored before the manifest was kept has no
/// document, and that is an error with the reason, not a guess.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the row does not exist,
/// [`AerieError::Integrity`] when the stored document does not verify, and
/// [`AerieError::Invalid`] when the row holds no document.
pub async fn manifest(pool: &AnyPool, plugin: &str) -> Result<Manifest> {
    let text: Option<Option<String>> =
        sqlx::query_scalar("SELECT manifest_json FROM plugins WHERE id = $1")
            .bind(plugin)
            .fetch_optional(pool)
            .await?;
    let text = match text {
        None => return Err(AerieError::NotFound(format!("plugin {plugin}"))),
        Some(Some(text)) => text,
        Some(None) => {
            return Err(AerieError::Invalid(format!(
                "plugin {plugin} holds no manifest, because it was installed before the \
                 manifest was kept; install it again from its signed document"
            )));
        }
    };
    let manifest = Manifest::load(&text)?;
    manifest.verify_hash()?;
    Ok(manifest)
}

/// Returns the declared permissions as kind and value pairs.
fn declared_permissions(manifest: &Manifest) -> Vec<(PermissionKind, &str)> {
    let permissions = &manifest.permissions;
    let mut declared = Vec::new();
    for value in &permissions.network_hosts {
        declared.push((PermissionKind::NetworkHost, value.as_str()));
    }
    for value in &permissions.file_roots {
        declared.push((PermissionKind::FileRoot, value.as_str()));
    }
    for value in &permissions.secret_names {
        declared.push((PermissionKind::SecretName, value.as_str()));
    }
    for value in &permissions.artifact_types {
        declared.push((PermissionKind::ArtifactType, value.as_str()));
    }
    declared
}

/// Installs one verified manifest and writes its declared permissions.
///
/// The call refuses a manifest whose hash does not verify, and a manifest whose
/// plugin identifier and version are already stored. The pinned version is the
/// only version that a row holds, so an install of another version is a new
/// row and a new approval.
///
/// The permission rows are the grant: the call writes one row for each declared
/// entry and no row for an entry that the manifest does not declare. The call
/// writes no tool rows.
///
/// The audit row names the plugin identifier, the version, the manifest hash,
/// and the publisher. It never holds a secret name or a file root value.
///
/// # Errors
///
/// Returns [`AerieError::Integrity`] when the hash does not verify,
/// [`AerieError::Invalid`] for a duplicate or an empty field,
/// [`AerieError::Storage`] when a query or a write fails.
pub async fn install(
    pool: &AnyPool,
    manifest: &Manifest,
    verified_publisher: bool,
) -> Result<Plugin> {
    manifest.verify_hash()?;
    let permissions_json = serde_json::to_string(&manifest.permissions)
        .map_err(|error| AerieError::Internal(format!("plugin permissions to json: {error}")))?;
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    let mut tx = pool.begin().await?;
    let duplicate: Option<String> =
        sqlx::query_scalar("SELECT id FROM plugins WHERE plugin_id = $1 AND version = $2")
            .bind(&manifest.id)
            .bind(&manifest.version)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some(existing) = duplicate {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "plugin {} {} is already installed as row {existing}, \
             and a pinned version installs once",
            manifest.id, manifest.version
        )));
    }
    let manifest_json = serde_json::to_string(manifest)
        .map_err(|error| AerieError::Internal(format!("plugin manifest to json: {error}")))?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO plugins ({COLUMNS}) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)"
    )))
    .bind(&id)
    .bind(&manifest.id)
    .bind(manifest.kind.as_str())
    .bind(&manifest.name)
    .bind(&manifest.version)
    .bind(&manifest.publisher)
    .bind(&manifest.hash)
    .bind(&manifest.signature)
    .bind(&manifest.key_id)
    .bind(&permissions_json)
    .bind(1_i64)
    .bind(i64::from(verified_publisher))
    .bind(State::Installed.as_str())
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE plugins SET manifest_json = $1 WHERE id = $2")
        .bind(&manifest_json)
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    for (kind, value) in declared_permissions(manifest) {
        sqlx::query(
            "INSERT INTO plugin_permissions (plugin_id, permission_type, value) \
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(&id)
        .bind(kind.as_str())
        .bind(value)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    append_audit(
        pool,
        None,
        None,
        "plugin.installed",
        &json!({
            "plugin_id": &manifest.id,
            "version": &manifest.version,
            "manifest_sha256": &manifest.hash,
            "publisher": &manifest.publisher,
        }),
    )
    .await?;
    Ok(Plugin {
        id,
        plugin_id: manifest.id.clone(),
        kind: manifest.kind.as_str().to_owned(),
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        publisher: manifest.publisher.clone(),
        manifest_sha256: manifest.hash.clone(),
        signature: manifest.signature.clone(),
        key_id: manifest.key_id.clone(),
        permissions_json,
        enabled: true,
        verified_publisher,
        state: State::Installed,
        installed_at: now,
        updated_at: now,
    })
}

/// Replaces the tool rows of one plugin.
///
/// The `plugin` argument is the row identifier that [`install`] returned. The
/// call removes the tool rows that the plugin holds, and then writes one row
/// for each entry. A duplicate name replaces the earlier row instead of adding
/// a second one.
///
/// The call refuses a tool name that [`ToolName::parse`] refuses.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the plugin row does not exist,
/// [`AerieError::Invalid`] for a refused tool name, and
/// [`AerieError::Storage`] when a query or a write fails.
pub async fn record_tools(pool: &AnyPool, plugin: &str, tools: &[(String, String)]) -> Result<u64> {
    for (tool_name, _) in tools {
        ToolName::parse(tool_name)?;
    }
    let mut tx = pool.begin().await?;
    let existing: Option<String> = sqlx::query_scalar("SELECT id FROM plugins WHERE id = $1")
        .bind(plugin)
        .fetch_optional(&mut *tx)
        .await?;
    if existing.is_none() {
        tx.rollback().await?;
        return Err(AerieError::NotFound(format!("plugin {plugin}")));
    }
    sqlx::query("DELETE FROM plugin_tools WHERE plugin_id = $1")
        .bind(plugin)
        .execute(&mut *tx)
        .await?;
    for (tool_name, schema_json) in tools {
        sqlx::query(
            "INSERT INTO plugin_tools (plugin_id, tool_name, schema_json, enabled) \
             VALUES ($1, $2, $3, $4) \
             ON CONFLICT (plugin_id, tool_name) DO UPDATE SET \
                 schema_json = excluded.schema_json, \
                 enabled = excluded.enabled",
        )
        .bind(plugin)
        .bind(tool_name)
        .bind(schema_json)
        .bind(1_i64)
        .execute(&mut *tx)
        .await?;
    }
    let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM plugin_tools WHERE plugin_id = $1")
        .bind(plugin)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    u64::try_from(stored)
        .map_err(|error| AerieError::Internal(format!("plugin tool count {stored}: {error}")))
}

/// Moves one plugin to another state and writes the change.
///
/// The plugin keeps its tool rows in every state. [`tools`] gates the rows on
/// the state, so a quarantined plugin drops out of the tool list and comes back
/// when it is installed again.
///
/// The call refuses the move from [`State::Uninstalled`] to
/// [`State::Installed`], because a reinstall is a new install with a new
/// manifest, a new verification, and a new approval.
///
/// The audit row names the plugin identifier and the new state.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the plugin row does not exist,
/// [`AerieError::Invalid`] for a refused move, and [`AerieError::Storage`] when
/// a query or a write fails.
pub async fn set_state(pool: &AnyPool, plugin: &str, state: State) -> Result<Plugin> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM plugins WHERE id = $1"
    )))
    .bind(plugin)
    .fetch_optional(&mut *tx)
    .await?;
    let row = row.ok_or_else(|| AerieError::NotFound(format!("plugin {plugin}")))?;
    let current = plugin_from_row(&row)?;
    if current.state == State::Uninstalled && state == State::Installed {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "plugin {} {} is uninstalled, and a reinstall is a new install",
            current.plugin_id, current.version
        )));
    }
    let now = now_unix();
    sqlx::query("UPDATE plugins SET state = $1, updated_at = $2 WHERE id = $3")
        .bind(state.as_str())
        .bind(now)
        .bind(plugin)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    append_audit(
        pool,
        None,
        None,
        "plugin.state",
        &json!({
            "plugin_id": &current.plugin_id,
            "version": &current.version,
            "state": state.as_str(),
        }),
    )
    .await?;
    Ok(Plugin {
        state,
        updated_at: now,
        ..current
    })
}

/// Lists every enabled tool of every installed plugin.
///
/// The string in each pair is the plugin display name, so a caller can label
/// the tool without a second query. A tool of a quarantined or uninstalled
/// plugin is not in the list.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails, and
/// [`AerieError::Integrity`] when a stored state is not one that the schema
/// allows.
pub async fn tools(pool: &AnyPool) -> Result<Vec<(String, Tool)>> {
    let rows = sqlx::query(
        "SELECT p.name AS plugin_name, t.plugin_id, t.tool_name, t.schema_json, t.enabled \
         FROM plugin_tools t JOIN plugins p ON p.id = t.plugin_id \
         WHERE p.state = $1 AND p.enabled = 1 AND t.enabled = 1 \
         ORDER BY p.name ASC, t.tool_name ASC",
    )
    .bind(State::Installed.as_str())
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get("plugin_name")?,
                Tool {
                    plugin_id: row.try_get("plugin_id")?,
                    tool_name: row.try_get("tool_name")?,
                    schema_json: row.try_get("schema_json")?,
                    enabled: read_flag(row, "enabled")?,
                },
            ))
        })
        .collect()
}

/// Returns one plugin by row identifier, or `None` when it does not exist.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails, and
/// [`AerieError::Integrity`] when a stored state is not one that the schema
/// allows.
pub async fn get(pool: &AnyPool, plugin: &str) -> Result<Option<Plugin>> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM plugins WHERE id = $1"
    )))
    .bind(plugin)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(plugin_from_row).transpose()
}

/// Lists every installed plugin, oldest first.
///
/// An uninstalled plugin stays in the list, because the row keeps its history.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails, and
/// [`AerieError::Integrity`] when a stored state is not one that the schema
/// allows.
pub async fn list(pool: &AnyPool) -> Result<Vec<Plugin>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM plugins ORDER BY installed_at ASC, plugin_id ASC, version ASC"
    )))
    .fetch_all(pool)
    .await?;
    rows.iter().map(plugin_from_row).collect()
}

/// Lists the granted permissions of one plugin.
///
/// The rows are the grant. A permission that the manifest did not declare has
/// no row, so it is not in the list.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails, and
/// [`AerieError::Integrity`] when a stored permission type is not one that the
/// schema allows.
pub async fn permissions(pool: &AnyPool, plugin: &str) -> Result<Vec<(PermissionKind, String)>> {
    let rows = sqlx::query(
        "SELECT permission_type, value FROM plugin_permissions \
         WHERE plugin_id = $1 ORDER BY permission_type ASC, value ASC",
    )
    .bind(plugin)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let kind = PermissionKind::from_stored(&row.try_get::<String, _>("permission_type")?)?;
            Ok((kind, row.try_get("value")?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;
    use aerie_mcp::manifest::{Capability, Kind, Permission, Sandbox};

    const PLUGIN_VERSION: &str = "1.2.3";
    const TOOL: &str = "mcp__example-plugin__example-tool";

    fn manifest(version: &str) -> Manifest {
        let mut manifest = Manifest {
            id: "example-plugin".to_owned(),
            name: "Example Plugin".to_owned(),
            version: version.to_owned(),
            publisher: "example-publisher".to_owned(),
            homepage: None,
            kind: Kind::McpServer,
            entry_point: "example-tool".to_owned(),
            capabilities: vec![Capability::McpServer],
            permissions: Permission {
                network_hosts: vec!["example.invalid".to_owned()],
                file_roots: vec!["/srv/example".to_owned()],
                secret_names: vec!["example-secret".to_owned()],
                artifact_types: vec!["example/artifact".to_owned()],
            },
            sandbox: Sandbox {
                required: true,
                egress: false,
            },
            hash: String::new(),
            signature: Some("22".repeat(64)),
            key_id: Some("example-key".to_owned()),
            sbom: "example-plugin.sbom.json".to_owned(),
        };
        manifest.hash = manifest.content_hash().unwrap();
        manifest
    }

    async fn store() -> Store {
        Store::open_memory().await.unwrap()
    }

    async fn installed(pool: &AnyPool) -> Plugin {
        install(pool, &manifest(PLUGIN_VERSION), true)
            .await
            .unwrap()
    }

    fn code(error: AerieError, expected: &str) {
        assert_eq!(error.code(), expected, "{error}");
    }

    #[tokio::test]
    async fn the_installed_manifest_is_stored_and_reverifies() {
        let store = store().await;
        let plugin = installed(store.pool()).await;
        let stored = crate::plugins::manifest(store.pool(), &plugin.id)
            .await
            .unwrap();
        assert_eq!(stored.id, plugin.plugin_id);
        assert_eq!(stored.version, PLUGIN_VERSION);

        // A hand edit of the stored document stops the plugin from starting.
        sqlx::query("UPDATE plugins SET manifest_json = $1 WHERE id = $2")
            .bind(r#"{"id":"tampered"}"#)
            .bind(&plugin.id)
            .execute(store.pool())
            .await
            .unwrap();
        let error = crate::plugins::manifest(store.pool(), &plugin.id)
            .await
            .unwrap_err();
        assert!(
            matches!(error, AerieError::Invalid(_) | AerieError::Integrity(_)),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn a_row_without_a_manifest_is_refused_with_the_reason() {
        let store = store().await;
        let plugin = installed(store.pool()).await;
        sqlx::query("UPDATE plugins SET manifest_json = NULL WHERE id = $1")
            .bind(&plugin.id)
            .execute(store.pool())
            .await
            .unwrap();
        let error = crate::plugins::manifest(store.pool(), &plugin.id)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "invalid");
        assert!(error.message().contains("install it again"), "{error}");
    }

    #[tokio::test]
    async fn install_refuses_a_bad_hash() {
        let store = store().await;
        let pool = store.pool();
        let mut manifest = manifest(PLUGIN_VERSION);
        manifest.hash = "0".repeat(64);

        let error = install(pool, &manifest, true).await.unwrap_err();
        code(error, "integrity");
        assert!(list(pool).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn install_refuses_a_duplicate() {
        let store = store().await;
        let pool = store.pool();
        let first = installed(pool).await;

        let error = install(pool, &manifest(PLUGIN_VERSION), true)
            .await
            .unwrap_err();
        code(error, "invalid");
        assert_eq!(list(pool).await.unwrap().len(), 1);
        assert_eq!(first.version, PLUGIN_VERSION);
    }

    #[tokio::test]
    async fn install_writes_one_permission_row_per_declared_entry() {
        let store = store().await;
        let pool = store.pool();
        let plugin = installed(pool).await;

        let permissions = permissions(pool, &plugin.id).await.unwrap();
        assert_eq!(permissions.len(), 4);
        assert!(permissions.contains(&(PermissionKind::NetworkHost, "example.invalid".to_owned())));
        assert!(permissions.contains(&(PermissionKind::FileRoot, "/srv/example".to_owned())));
        assert!(permissions.contains(&(PermissionKind::SecretName, "example-secret".to_owned())));
        assert!(
            permissions.contains(&(PermissionKind::ArtifactType, "example/artifact".to_owned()))
        );

        let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM plugin_permissions")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(stored, 4);
        let tools: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM plugin_tools")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(tools, 0);
    }

    #[tokio::test]
    async fn an_undeclared_permission_has_no_row() {
        let store = store().await;
        let pool = store.pool();
        let plugin = installed(pool).await;

        let undeclared: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM plugin_permissions \
             WHERE plugin_id = $1 AND value = 'other.invalid'",
        )
        .bind(&plugin.id)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(undeclared, 0);
        assert_eq!(permissions(pool, &plugin.id).await.unwrap().len(), 4);
    }

    #[tokio::test]
    async fn tools_hide_a_quarantined_and_an_uninstalled_plugin() {
        let store = store().await;
        let pool = store.pool();
        let plugin = installed(pool).await;
        record_tools(pool, &plugin.id, &[(TOOL.to_owned(), "{}".to_owned())])
            .await
            .unwrap();
        assert_eq!(tools(pool).await.unwrap().len(), 1);

        set_state(pool, &plugin.id, State::Quarantined)
            .await
            .unwrap();
        assert!(tools(pool).await.unwrap().is_empty());
        assert_eq!(
            get(pool, &plugin.id).await.unwrap().unwrap().state,
            State::Quarantined
        );

        set_state(pool, &plugin.id, State::Installed).await.unwrap();
        assert_eq!(tools(pool).await.unwrap().len(), 1);

        set_state(pool, &plugin.id, State::Uninstalled)
            .await
            .unwrap();
        assert!(tools(pool).await.unwrap().is_empty());
        let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM plugin_tools")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(stored, 1);
    }

    #[tokio::test]
    async fn set_state_refuses_a_reinstall() {
        let store = store().await;
        let pool = store.pool();
        let plugin = installed(pool).await;
        set_state(pool, &plugin.id, State::Uninstalled)
            .await
            .unwrap();

        let error = set_state(pool, &plugin.id, State::Installed)
            .await
            .unwrap_err();
        code(error, "invalid");
        assert_eq!(
            get(pool, &plugin.id).await.unwrap().unwrap().state,
            State::Uninstalled
        );
    }

    #[tokio::test]
    async fn a_plugin_row_cannot_be_deleted() {
        let store = store().await;
        let pool = store.pool();
        let plugin = installed(pool).await;

        let error = sqlx::query("DELETE FROM plugins WHERE id = $1")
            .bind(&plugin.id)
            .execute(pool)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("keep their history"), "{error}");
        assert!(get(pool, &plugin.id).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn a_duplicate_tool_name_replaces_instead_of_duplicating() {
        let store = store().await;
        let pool = store.pool();
        let plugin = installed(pool).await;

        let written = record_tools(
            pool,
            &plugin.id,
            &[
                (TOOL.to_owned(), "{\"first\":true}".to_owned()),
                (TOOL.to_owned(), "{\"second\":true}".to_owned()),
            ],
        )
        .await
        .unwrap();
        assert_eq!(written, 1);

        let tools = tools(pool).await.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].1.schema_json, "{\"second\":true}");
    }

    #[tokio::test]
    async fn record_tools_refuses_bad_tool_name() {
        let store = store().await;
        let pool = store.pool();
        let plugin = installed(pool).await;

        let error = record_tools(
            pool,
            &plugin.id,
            &[("example-tool".to_owned(), "{}".to_owned())],
        )
        .await
        .unwrap_err();
        code(error, "invalid");
        assert!(tools(pool).await.unwrap().is_empty());
    }

    #[test]
    fn an_unknown_stored_state_is_integrity() {
        let error = State::from_stored("retired").unwrap_err();
        assert_eq!(error.code(), "integrity");
        for state in State::ALL {
            assert_eq!(State::from_stored(state.as_str()).unwrap(), state);
        }
    }

    #[tokio::test]
    async fn the_install_audit_row_holds_no_permission_value() {
        let store = store().await;
        let pool = store.pool();
        installed(pool).await;

        let detail: String = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'plugin.installed'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert!(detail.contains("example-plugin"), "{detail}");
        assert!(detail.contains(PLUGIN_VERSION), "{detail}");
        assert!(!detail.contains("example-secret"), "{detail}");
        assert!(!detail.contains("/srv/example"), "{detail}");
    }
}
