//! Secret providers: the records that turn a reference into a value.
//!
//! The model sees `secret://<provider>/<path>`. The provider is a record in this
//! module, not a backend name, so two servers of one kind can coexist and a
//! reference does not change when a backend moves. The kinds share one set of
//! controls â€” an allowlist, a rate limit, an audit row, and the injector â€” and a
//! backend that skips one is not reachable through this module.
//!
//! The credential is not part of [`Provider`]. It is selected only by
//! [`sealed_credential`], opened by the caller with the master key, and handed to
//! a backend that never returns it. A struct that carried it would end up in a
//! log line or a JSON answer by accident, and this is the one value that must not.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// One kind of secret backend.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// An age-encrypted file of `key=value` lines.
    Age,
    /// A KeePass KDBX database, read only.
    Keepass,
    /// HashiCorp Vault or OpenBao, KV version 2.
    Vault,
    /// Bitwarden Secrets Manager.
    Bitwarden,
    /// 1Password, service account or Connect.
    OnePassword,
    /// AWS Secrets Manager.
    AwsSecretsManager,
    /// Azure Key Vault.
    AzureKeyVault,
    /// Google Cloud Secret Manager.
    GcpSecretManager,
    /// A plain file of `key=value` lines, for a host that already protects it.
    LocalFile,
    /// One environment variable of the hub process.
    Env,
    /// A value the owner types at request time.
    Manual,
}

impl Kind {
    /// Every kind, in the order the documents list them.
    pub const ALL: [Kind; 11] = [
        Kind::Age,
        Kind::Keepass,
        Kind::Vault,
        Kind::Bitwarden,
        Kind::OnePassword,
        Kind::AwsSecretsManager,
        Kind::AzureKeyVault,
        Kind::GcpSecretManager,
        Kind::LocalFile,
        Kind::Env,
        Kind::Manual,
    ];

    /// Returns the stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Age => "age",
            Self::Keepass => "keepass",
            Self::Vault => "vault",
            Self::Bitwarden => "bitwarden",
            Self::OnePassword => "onepassword",
            Self::AwsSecretsManager => "aws_secrets_manager",
            Self::AzureKeyVault => "azure_key_vault",
            Self::GcpSecretManager => "gcp_secret_manager",
            Self::LocalFile => "local_file",
            Self::Env => "env",
            Self::Manual => "manual",
        }
    }

    /// Parses a stored name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for a name outside the closed set, and
    /// names the kinds that exist, because a typo here is a configuration error
    /// that a person reads.
    pub fn parse(text: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == text)
            .ok_or_else(|| {
                let names: Vec<&str> = Self::ALL.iter().map(|kind| kind.as_str()).collect();
                AerieError::Invalid(format!(
                    "{text:?} is not a secret provider kind; use one of {}",
                    names.join(", ")
                ))
            })
    }

    /// True when the backend reads a file inside the hub's data directory.
    #[must_use]
    pub const fn is_local(self) -> bool {
        matches!(self, Self::Age | Self::Keepass | Self::LocalFile)
    }

    /// True when the backend dials a host over the network.
    #[must_use]
    pub const fn is_network(self) -> bool {
        matches!(
            self,
            Self::Vault
                | Self::Bitwarden
                | Self::OnePassword
                | Self::AwsSecretsManager
                | Self::AzureKeyVault
                | Self::GcpSecretManager
        )
    }

    /// True when the backend needs a sealed credential.
    #[must_use]
    pub const fn needs_credential(self) -> bool {
        !matches!(self, Self::LocalFile | Self::Env | Self::Manual)
    }
}

/// One configured provider, without its credential.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Provider {
    /// The identifier.
    pub id: String,
    /// The unique name a reference uses.
    pub name: String,
    /// The backend.
    pub kind: Kind,
    /// The authentication mode of a backend that has more than one.
    pub auth_mode: String,
    /// The file path of a local backend.
    pub path: String,
    /// The `host:port` of a network backend.
    pub host: String,
    /// Paths or first segments the provider may resolve.
    pub allowed_vaults: Vec<String>,
    /// Exact paths the provider may resolve.
    pub allowed_items: Vec<String>,
    /// The resolutions allowed in one minute.
    pub rate_limit_per_min: i64,
    /// False when the provider is disabled.
    pub enabled: bool,
    /// When the record was created.
    pub created_at: i64,
    /// When the record last changed.
    pub updated_at: i64,
}

/// The fields needed to add a provider.
#[derive(Clone, Copy, Debug)]
pub struct NewProvider<'a> {
    /// The unique name a reference uses.
    pub name: &'a str,
    /// The backend.
    pub kind: Kind,
    /// The authentication mode, empty when the backend has one.
    pub auth_mode: &'a str,
    /// The credential, already sealed with the master key.
    pub sealed_credential: &'a str,
    /// The file path of a local backend.
    pub path: &'a str,
    /// The `host:port` of a network backend.
    pub host: &'a str,
    /// Paths or first segments the provider may resolve.
    pub allowed_vaults: &'a [String],
    /// Exact paths the provider may resolve.
    pub allowed_items: &'a [String],
    /// How many resolutions a minute are allowed.
    pub rate_limit_per_min: i64,
    /// The user who added it.
    pub created_by: Option<&'a str>,
}

/// What a health check found.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HealthStatus {
    /// The credential works and the backend answered.
    Ok,
    /// The backend answered with a refusal.
    Refused,
    /// The backend did not answer.
    Unreachable,
    /// The provider has no credential, or is disabled.
    Unconfigured,
}

impl HealthStatus {
    /// Returns the stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Refused => "refused",
            Self::Unreachable => "unreachable",
            Self::Unconfigured => "unconfigured",
        }
    }

    /// Parses a stored name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for a name outside the closed set.
    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "ok" => Ok(Self::Ok),
            "refused" => Ok(Self::Refused),
            "unreachable" => Ok(Self::Unreachable),
            "unconfigured" => Ok(Self::Unconfigured),
            _ => Err(AerieError::Invalid(format!(
                "{text:?} is not a health status"
            ))),
        }
    }
}

/// One health check.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Health {
    /// When the check ran.
    pub checked_at: i64,
    /// What it found.
    pub status: HealthStatus,
    /// The error class, empty when the check was fine.
    pub error_class: String,
    /// How long the check took.
    pub latency_ms: i64,
}

/// One parsed `secret://` reference.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reference {
    /// The configured provider name.
    pub provider: String,
    /// The path the backend parses.
    pub path: String,
}

/// The longest reference accepted, in bytes.
pub const MAX_REFERENCE: usize = 1024;

/// The longest provider name accepted.
pub const MAX_NAME: usize = 64;

/// The longest allowlist entry accepted.
pub const MAX_ALLOW_ENTRY: usize = 256;

/// The most entries one allowlist may hold.
pub const MAX_ALLOW_ENTRIES: usize = 100;

/// Returns true when a provider name is one the store accepts.
#[must_use]
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Parses a `secret://<provider>/<path>` reference.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a missing scheme, a provider name outside
/// the accepted alphabet, an empty or over-long path, a control character, or an
/// empty segment. A refusal here happens before a provider is looked up and
/// before any network call.
pub fn parse_reference(text: &str) -> Result<Reference> {
    if text.chars().any(char::is_control) {
        return Err(AerieError::Invalid(
            "a secret reference holds a control character".to_owned(),
        ));
    }
    let rest = text.strip_prefix("secret://").ok_or_else(|| {
        AerieError::Invalid(format!(
            "{text:?} is not a secret reference; it must start with secret://"
        ))
    })?;
    if rest.len() > MAX_REFERENCE {
        return Err(AerieError::Invalid(format!(
            "the secret reference is longer than {MAX_REFERENCE} bytes"
        )));
    }
    let (provider, path) = rest.split_once('/').ok_or_else(|| {
        AerieError::Invalid(format!(
            "{text:?} names no path; a reference is secret://<provider>/<path>"
        ))
    })?;
    if !valid_name(provider) {
        return Err(AerieError::Invalid(format!(
            "{provider:?} is not a provider name; use lowercase letters, digits, and -"
        )));
    }
    if path.is_empty() {
        return Err(AerieError::Invalid(
            "a secret reference needs a path after the provider".to_owned(),
        ));
    }
    if path.starts_with('/') || path.ends_with('/') || path.contains("//") {
        return Err(AerieError::Invalid(
            "a secret reference path has an empty segment".to_owned(),
        ));
    }
    if path.chars().any(char::is_control) {
        return Err(AerieError::Invalid(
            "a secret reference path holds a control character".to_owned(),
        ));
    }
    Ok(Reference {
        provider: provider.to_owned(),
        path: path.to_owned(),
    })
}

/// Returns true when the provider's allowlist permits a path.
///
/// An entry in `allowed_vaults` matches the path exactly or matches its first
/// segment, which is the vault or namespace. An entry in `allowed_items` matches
/// the whole path. Both lists empty resolves nothing: an absent allowlist is not
/// a wildcard.
#[must_use]
pub fn allowed(provider: &Provider, path: &str) -> bool {
    let first = path.split('/').next().unwrap_or_default();
    provider
        .allowed_vaults
        .iter()
        .any(|entry| entry == path || entry == first)
        || provider.allowed_items.iter().any(|entry| entry == path)
}

/// Reads one key from a `key=value` file.
///
/// Blank lines and lines starting with `#` are skipped. The first `=` separates
/// the key, so a value may hold one. The last definition of a key wins, which is
/// the same rule a shell file follows. The value is returned exactly as written
/// after the `=`, with a trailing carriage return removed.
#[must_use]
pub fn lookup_key(text: &str, key: &str) -> Option<String> {
    let mut found = None;
    for line in text.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if name.trim() == key {
            found = Some(value.to_owned());
        }
    }
    found
}

/// Adds one provider and audits it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a bad name, kind, path, host, credential,
/// allowlist, or rate limit, and [`AerieError::Storage`] when the name is taken
/// or the write fails.
pub async fn create(pool: &AnyPool, new: &NewProvider<'_>) -> Result<Provider> {
    let name = new.name.trim();
    if !valid_name(name) {
        return Err(AerieError::Invalid(format!(
            "{name:?} is not a provider name; use lowercase letters, digits, and -, \
             up to {MAX_NAME} characters"
        )));
    }
    let path = new.path.trim();
    let host = new.host.trim();
    let sealed = new.sealed_credential.trim();
    if new.kind.needs_credential() && sealed.is_empty() {
        return Err(AerieError::Invalid(format!(
            "a {} provider needs a credential",
            new.kind.as_str()
        )));
    }
    if new.kind.is_local() {
        if path.is_empty() {
            return Err(AerieError::Invalid(format!(
                "a {} provider needs the file path it reads",
                new.kind.as_str()
            )));
        }
        if !std::path::Path::new(path).is_absolute() {
            return Err(AerieError::Invalid(
                "a local secret provider needs an absolute path".to_owned(),
            ));
        }
    }
    if new.kind.is_network() {
        validate_host(host)?;
    }
    if !(1..=600).contains(&new.rate_limit_per_min) {
        return Err(AerieError::Invalid(
            "a provider's rate limit is between 1 and 600 a minute".to_owned(),
        ));
    }
    validate_allowlist(new.allowed_vaults, "vault")?;
    validate_allowlist(new.allowed_items, "item")?;

    let existing: Option<String> =
        sqlx::query_scalar("SELECT id FROM secret_providers WHERE name = $1")
            .bind(name)
            .fetch_optional(pool)
            .await?;
    if existing.is_some() {
        return Err(AerieError::Storage(format!(
            "a secret provider named {name:?} already exists"
        )));
    }

    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    sqlx::query(
        "INSERT INTO secret_providers \
         (id, name, kind, auth_mode, config_encrypted, path, host, allowed_vaults_json, \
          allowed_items_json, rate_limit_per_min, enabled, created_by, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1, $11, $12, $13)",
    )
    .bind(&id)
    .bind(name)
    .bind(new.kind.as_str())
    .bind(new.auth_mode.trim())
    .bind(sealed)
    .bind(path)
    .bind(host)
    .bind(serde_json::to_string(new.allowed_vaults).unwrap_or_else(|_| "[]".to_owned()))
    .bind(serde_json::to_string(new.allowed_items).unwrap_or_else(|_| "[]".to_owned()))
    .bind(new.rate_limit_per_min)
    .bind(new.created_by)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await?;

    crate::audit::append_audit(
        pool,
        new.created_by,
        None,
        "secret.provider_added",
        &serde_json::json!({
            "provider_id": &id,
            "name": name,
            "kind": new.kind.as_str(),
            "auth_mode": new.auth_mode.trim(),
            "local": new.kind.is_local(),
            "network": new.kind.is_network(),
        }),
    )
    .await?;
    get(pool, name).await
}

/// Validates one allowlist.
fn validate_allowlist(entries: &[String], what: &str) -> Result<()> {
    if entries.len() > MAX_ALLOW_ENTRIES {
        return Err(AerieError::Invalid(format!(
            "a provider may allow at most {MAX_ALLOW_ENTRIES} {what} entries"
        )));
    }
    for entry in entries {
        if entry.trim().is_empty() {
            return Err(AerieError::Invalid(
                "an allowlist entry is empty".to_owned(),
            ));
        }
        if entry.len() > MAX_ALLOW_ENTRY {
            return Err(AerieError::Invalid(format!(
                "an allowlist entry is longer than {MAX_ALLOW_ENTRY} bytes"
            )));
        }
        if entry.chars().any(char::is_control) {
            return Err(AerieError::Invalid(
                "an allowlist entry holds a control character".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Validates a network host as `host:port`.
///
/// The form has no scheme and no path, because a stored URL is an egress rule
/// that nobody reads, and a redirect target is a host outside the allowlist.
fn validate_host(host: &str) -> Result<()> {
    if host.is_empty() {
        return Err(AerieError::Invalid(
            "a network secret provider needs the host it may reach".to_owned(),
        ));
    }
    if host
        .chars()
        .any(|c| c.is_whitespace() || c == '/' || c == '@')
    {
        return Err(AerieError::Invalid(
            "a provider host is host:port, with no scheme and no path".to_owned(),
        ));
    }
    let (name, port) = host
        .rsplit_once(':')
        .ok_or_else(|| AerieError::Invalid(format!("{host:?} names no port; use host:port")))?;
    if name.is_empty() {
        return Err(AerieError::Invalid(format!("{host:?} names no host")));
    }
    let port: u16 = port
        .parse()
        .map_err(|_| AerieError::Invalid(format!("{host:?} has a port that is not a number")))?;
    if port == 0 {
        return Err(AerieError::Invalid(format!("{host:?} has port zero")));
    }
    Ok(())
}

/// Lists the providers, by name.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &AnyPool) -> Result<Vec<Provider>> {
    let rows = sqlx::query(
        "SELECT id, name, kind, auth_mode, path, host, allowed_vaults_json, \
                allowed_items_json, rate_limit_per_min, enabled, created_at, updated_at \
         FROM secret_providers ORDER BY name",
    )
    .fetch_all(pool)
    .await?;
    rows.iter().map(from_row).collect()
}

/// Returns one provider by name.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no provider has that name, and
/// [`AerieError::Storage`] when the query fails.
pub async fn get(pool: &AnyPool, name: &str) -> Result<Provider> {
    find(pool, name)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("secret provider {name:?}")))
}

/// Returns one provider by name, when it exists.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn find(pool: &AnyPool, name: &str) -> Result<Option<Provider>> {
    let row = sqlx::query(
        "SELECT id, name, kind, auth_mode, path, host, allowed_vaults_json, \
                allowed_items_json, rate_limit_per_min, enabled, created_at, updated_at \
         FROM secret_providers WHERE name = $1",
    )
    .bind(name)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(from_row).transpose()
}

/// Builds a provider from a row, without the credential.
fn from_row(row: &sqlx::any::AnyRow) -> Result<Provider> {
    let kind_text: String = row.try_get("kind")?;
    let vaults: String = row.try_get("allowed_vaults_json")?;
    let items: String = row.try_get("allowed_items_json")?;
    Ok(Provider {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        kind: Kind::parse(&kind_text)?,
        auth_mode: row.try_get("auth_mode")?,
        path: row.try_get("path")?,
        host: row.try_get("host")?,
        allowed_vaults: serde_json::from_str(&vaults).unwrap_or_default(),
        allowed_items: serde_json::from_str(&items).unwrap_or_default(),
        rate_limit_per_min: row.try_get("rate_limit_per_min")?,
        enabled: row.try_get::<i64, _>("enabled")? == 1,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Returns the sealed credential of a provider, when it has one.
///
/// The caller opens it with the master key. The value is not part of
/// [`Provider`] on purpose; see the module comment.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn sealed_credential(pool: &AnyPool, name: &str) -> Result<Option<String>> {
    let row: Option<String> =
        sqlx::query_scalar("SELECT config_encrypted FROM secret_providers WHERE name = $1")
            .bind(name)
            .fetch_optional(pool)
            .await?;
    Ok(row.filter(|value| !value.is_empty()))
}

/// Enables or disables a provider, and audits the change.
///
/// Disabling is the revoke path: the record stays so the audit history keeps its
/// name, and the resolver refuses it before it reads a credential.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no provider has that name, and
/// [`AerieError::Storage`] when the write fails.
pub async fn set_enabled(
    pool: &AnyPool,
    name: &str,
    enabled: bool,
    actor: Option<&str>,
) -> Result<Provider> {
    let result =
        sqlx::query("UPDATE secret_providers SET enabled = $1, updated_at = $2 WHERE name = $3")
            .bind(i64::from(enabled))
            .bind(now_unix())
            .bind(name)
            .execute(pool)
            .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("secret provider {name:?}")));
    }
    crate::audit::append_audit(
        pool,
        actor,
        None,
        if enabled {
            "secret.provider_enabled"
        } else {
            "secret.provider_disabled"
        },
        &serde_json::json!({ "name": name }),
    )
    .await?;
    get(pool, name).await
}

/// Records one health check.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no provider has that name, and
/// [`AerieError::Storage`] when the write fails.
pub async fn record_health(
    pool: &AnyPool,
    name: &str,
    status: HealthStatus,
    error_class: &str,
    latency_ms: i64,
) -> Result<()> {
    let id: Option<String> = sqlx::query_scalar("SELECT id FROM secret_providers WHERE name = $1")
        .bind(name)
        .fetch_optional(pool)
        .await?;
    let Some(id) = id else {
        return Err(AerieError::NotFound(format!("secret provider {name:?}")));
    };
    sqlx::query(
        "INSERT INTO secret_provider_health \
         (provider_id, checked_at, status, error_class, latency_ms) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(&id)
    .bind(now_unix())
    .bind(status.as_str())
    .bind(error_class)
    .bind(latency_ms)
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns the newest health check of a provider.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn latest_health(pool: &AnyPool, name: &str) -> Result<Option<Health>> {
    let row = sqlx::query(
        "SELECT health.checked_at, health.status, health.error_class, health.latency_ms \
         FROM secret_provider_health AS health \
         JOIN secret_providers AS provider ON provider.id = health.provider_id \
         WHERE provider.name = $1 ORDER BY health.checked_at DESC, health.id DESC LIMIT 1",
    )
    .bind(name)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let status: String = row.try_get("status")?;
    Ok(Some(Health {
        checked_at: row.try_get("checked_at")?,
        status: HealthStatus::parse(&status)?,
        error_class: row.try_get("error_class")?,
        latency_ms: row.try_get("latency_ms")?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    async fn pool() -> AnyPool {
        Store::open_memory().await.unwrap().pool().clone()
    }

    fn new<'a>(name: &'a str, kind: Kind) -> NewProvider<'a> {
        NewProvider {
            name,
            kind,
            auth_mode: "",
            sealed_credential: if kind.needs_credential() {
                "sealed"
            } else {
                ""
            },
            path: if kind.is_local() { local_path() } else { "" },
            host: if kind.is_network() {
                "vault.test:8200"
            } else {
                ""
            },
            allowed_vaults: &[],
            allowed_items: &[],
            rate_limit_per_min: 30,
            created_by: None,
        }
    }

    /// An absolute path on every platform the tests run on.
    fn local_path() -> &'static str {
        let path = std::env::temp_dir().join("aerie-secrets.age");
        Box::leak(path.to_string_lossy().into_owned().into_boxed_str())
    }

    #[tokio::test]
    async fn a_provider_is_added_without_its_credential_in_the_record() {
        let pool = pool().await;
        let provider = create(&pool, &new("team-vault", Kind::Vault))
            .await
            .unwrap();
        assert_eq!(provider.name, "team-vault");
        assert_eq!(provider.kind, Kind::Vault);
        assert_eq!(provider.host, "vault.test:8200");
        assert!(provider.enabled);
        assert_eq!(
            sealed_credential(&pool, "team-vault").await.unwrap(),
            Some("sealed".to_owned())
        );
        assert_eq!(get(&pool, "team-vault").await.unwrap(), provider);
    }

    #[tokio::test]
    async fn a_second_provider_cannot_use_the_same_name() {
        let pool = pool().await;
        create(&pool, &new("main", Kind::Age)).await.unwrap();
        assert!(create(&pool, &new("main", Kind::Age)).await.is_err());
    }

    #[tokio::test]
    async fn a_name_outside_the_alphabet_is_refused() {
        let pool = pool().await;
        assert!(create(&pool, &new("Team Vault", Kind::Age)).await.is_err());
        assert!(create(&pool, &new("-leading", Kind::Age)).await.is_err());
        assert!(create(&pool, &new("UPPER", Kind::Age)).await.is_err());
    }

    #[tokio::test]
    async fn a_local_backend_needs_an_absolute_path() {
        let pool = pool().await;
        assert!(create(&pool, &new("age", Kind::Age)).await.is_ok());
        let mut relative = new("rel", Kind::Age);
        relative.path = "secrets.age";
        assert!(create(&pool, &relative).await.is_err());
        let mut missing = new("empty", Kind::Age);
        missing.path = "";
        assert!(create(&pool, &missing).await.is_err());
    }

    #[tokio::test]
    async fn a_network_backend_needs_a_host_and_a_port() {
        let pool = pool().await;
        let mut no_port = new("vault", Kind::Vault);
        no_port.host = "vault.test";
        assert!(create(&pool, &no_port).await.is_err());
        let mut with_scheme = new("schemed", Kind::Vault);
        with_scheme.host = "https://vault.test:8200";
        assert!(create(&pool, &with_scheme).await.is_err());
        let mut zero = new("zero", Kind::Vault);
        zero.host = "vault.test:0";
        assert!(create(&pool, &zero).await.is_err());
    }

    #[tokio::test]
    async fn a_credential_is_required_except_for_a_local_file_or_the_environment() {
        let pool = pool().await;
        let mut missing = new("vault", Kind::Vault);
        missing.sealed_credential = "";
        assert!(create(&pool, &missing).await.is_err());
        let mut file = new("file", Kind::LocalFile);
        file.sealed_credential = "";
        assert!(create(&pool, &file).await.is_ok());
    }

    #[tokio::test]
    async fn disabling_keeps_the_record_and_the_credential() {
        let pool = pool().await;
        create(&pool, &new("main", Kind::Age)).await.unwrap();
        let disabled = set_enabled(&pool, "main", false, None).await.unwrap();
        assert!(!disabled.enabled);
        assert_eq!(
            sealed_credential(&pool, "main").await.unwrap(),
            Some("sealed".to_owned())
        );
        assert_eq!(list(&pool).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn every_provider_change_is_audited() {
        let pool = pool().await;
        create(&pool, &new("main", Kind::Age)).await.unwrap();
        set_enabled(&pool, "main", false, None).await.unwrap();
        let actions: Vec<String> = sqlx::query_scalar(
            "SELECT action FROM audit_events WHERE action LIKE 'secret.%' ORDER BY id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            actions,
            ["secret.provider_added", "secret.provider_disabled"]
        );
    }

    #[tokio::test]
    async fn the_newest_health_check_is_the_one_reported() {
        let pool = pool().await;
        create(&pool, &new("main", Kind::Vault)).await.unwrap();
        assert!(latest_health(&pool, "main").await.unwrap().is_none());
        record_health(&pool, "main", HealthStatus::Unreachable, "timeout", 900)
            .await
            .unwrap();
        let health = latest_health(&pool, "main").await.unwrap().unwrap();
        assert_eq!(health.status, HealthStatus::Unreachable);
        assert_eq!(health.error_class, "timeout");
        assert_eq!(health.latency_ms, 900);
    }

    #[test]
    fn a_reference_names_a_provider_and_a_path() {
        let parsed = parse_reference("secret://infra/DB/password").unwrap();
        assert_eq!(parsed.provider, "infra");
        assert_eq!(parsed.path, "DB/password");
    }

    #[test]
    fn a_malformed_reference_is_refused_before_any_lookup() {
        for bad in [
            "Infra/DB/password",
            "secret://",
            "secret://infra",
            "secret://infra/",
            "secret://Infra/DB",
            "secret://infra//DB",
            "secret://infra/DB\n",
            "op://infra/DB",
        ] {
            assert!(parse_reference(bad).is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn an_allowlist_entry_matches_a_path_or_its_first_segment() {
        let provider = Provider {
            id: "1".to_owned(),
            name: "infra".to_owned(),
            kind: Kind::Age,
            auth_mode: String::new(),
            path: "/tmp/secrets.age".to_owned(),
            host: String::new(),
            allowed_vaults: vec!["DB".to_owned()],
            allowed_items: vec!["other/key".to_owned()],
            rate_limit_per_min: 30,
            enabled: true,
            created_at: 0,
            updated_at: 0,
        };
        assert!(allowed(&provider, "DB/password"));
        assert!(allowed(&provider, "DB"));
        assert!(allowed(&provider, "other/key"));
        assert!(!allowed(&provider, "other/another"));
        assert!(!allowed(&provider, "DBX/password"));

        let closed = Provider {
            allowed_vaults: Vec::new(),
            allowed_items: Vec::new(),
            ..provider
        };
        assert!(!allowed(&closed, "DB/password"));
    }

    #[test]
    fn a_key_value_file_is_read_with_comments_and_a_last_definition_wins() {
        let text = "# a comment\n\nDB/url = postgres://example\nDB/password = first\n\
                    DB/password=second\nquoted=a=b\n";
        assert_eq!(
            lookup_key(text, "DB/url").as_deref(),
            Some(" postgres://example")
        );
        assert_eq!(lookup_key(text, "DB/password").as_deref(), Some("second"));
        assert_eq!(lookup_key(text, "quoted").as_deref(), Some("a=b"));
        assert_eq!(lookup_key(text, "missing"), None);
    }

    #[test]
    fn a_kind_round_trips_and_an_unknown_one_is_refused() {
        for kind in Kind::ALL {
            assert_eq!(Kind::parse(kind.as_str()).unwrap(), kind);
        }
        assert!(Kind::parse("openai").is_err());
        for status in [
            HealthStatus::Ok,
            HealthStatus::Refused,
            HealthStatus::Unreachable,
            HealthStatus::Unconfigured,
        ] {
            assert_eq!(HealthStatus::parse(status.as_str()).unwrap(), status);
        }
    }
}
