//! Signed connector-adapter manifests, and the rows an installed adapter lives in.
//!
//! §7.15's adapters are data over the one REST connector: a host, a scope kind, a list of path
//! prefixes, and named operations with their own method and template. A **preset** ships that data
//! in the binary. This module is the document a publisher signs, so a third party can ship an
//! adapter without adding Rust to this tree.
//!
//! # This is a data document, not a capability
//!
//! [`Adapter`] has nowhere to say "I may run this". It cannot name a capability, a risk class, a
//! policy override, a credential, or a bot. Its unknown fields are refused, so a document that tries
//! to claim one is a parse error rather than a wider permission. Installing one writes an ordinary
//! connector row: the credential references, the scope id, the assignment, and the cards are all
//! chosen and enforced exactly as they are for a hand-written connector or a built-in preset.
//!
//! # The hash and the signature
//!
//! [`Adapter::content_hash`] is the SHA-256 of the canonical JSON form of every field except `hash`,
//! `signature`, and `key_id`. It is the same rule the plugin manifest uses
//! (`aerie_mcp::manifest::Manifest::content_hash`) and the same canonical writer the packs use. The
//! signature is checked by `crates/hub/src/connector_adapters.rs`, because the Ed25519 verifier is a
//! hub dependency; a store that could verify would be a second place that decides trust.
//!
//! # The transport set, and what a manifest can describe
//!
//! [`Transport`] names the protocols this build sends: `rest`, `smtp`, `imap`, `syslog`, and `sql`.
//! A **signed adapter manifest** describes data over the REST connector only. Email, a SIEM, and SQL
//! are configured as built-in connector kinds, because their target, credential, and protocol rules
//! are not a host, a path prefix, and an HTTP operation. A manifest that names one of them is a parse
//! refusal rather than a document that pretends the protocol is HTTP (ADR 0064).

use aerie_core::canonical::canonical_sha256_hex;
use aerie_core::{AerieError, Result, now_unix};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{AnyPool, Row};

use crate::connectors::{ConnectorOperation, ScopeKind};

/// The transport a connector sends with.
///
/// A signed **adapter manifest** can describe only [`Transport::Rest`]. The other values are
/// built-in connector kinds with their own target and credential rules (ADR 0064). Every one goes
/// through the same store gate, deny list, credential reference, write queue, and request row.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    /// HTTPS/REST through [`crate::connectors`] and `crates/hub/src/http.rs`.
    Rest,
    /// SMTP submission for outbound mail.
    Smtp,
    /// IMAP for inbound mail.
    Imap,
    /// Syslog for one security event.
    Syslog,
    /// One parameterised read query over `sqlx`, against a configured database.
    Sql,
}

impl Transport {
    /// Returns the stored name of the transport.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rest => "rest",
            Self::Smtp => "smtp",
            Self::Imap => "imap",
            Self::Syslog => "syslog",
            Self::Sql => "sql",
        }
    }
}

/// One operation an adapter declares.
///
/// The strings are validated by [`ConnectorOperation::parse`] at parse time. The `op` still decides
/// the credential, the write queue, the card, the delete flag, and the retry rule; `method` only says
/// how this adapter spells the request.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterOperation {
    /// The name a call's `operation` argument uses.
    pub name: String,
    /// `read`, `query`, `create`, `update`, `delete`, or `webhook`.
    pub op: String,
    /// `GET`, `POST`, `PUT`, `PATCH`, or `DELETE`.
    pub method: String,
    /// The path template, with `{name}` placeholders.
    pub template: String,
}

/// A signed connector-adapter manifest.
///
/// The shape is deliberately the same kind of document as a plugin manifest: fixed fields, a hash of
/// the content, and an optional detached signature and key id that a side file may also carry.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Adapter {
    /// The stable identifier, in lowercase letters, digits, and hyphens.
    pub id: String,
    /// The display name.
    pub name: String,
    /// The exact version, as `major.minor.patch`.
    pub version: String,
    /// The publisher name.
    pub publisher: String,
    /// The publisher home page, when one is present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    /// The transport this document describes. Only `rest` exists.
    pub transport: Transport,
    /// The default scope kind: environment, project, board, queue, or system.
    pub scope_kind: String,
    /// The one host the adapter's API is at.
    pub host: String,
    /// The one port.
    pub port: u16,
    /// The path prefixes the adapter declares.
    pub path_prefixes: Vec<String>,
    /// The named operations the adapter declares.
    pub operations: Vec<AdapterOperation>,
    /// A JSON object of required top-level keys in the answer, or empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub response_schema: String,
    /// The declared SHA-256 digest of the manifest content, in hex.
    pub hash: String,
    /// The detached Ed25519 signature over the canonical content, in hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// The identifier of the signing key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    /// The path or identifier of the SBOM for this release.
    pub sbom: String,
}

/// One installed adapter, as a row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Installed {
    /// The adapter identifier from the manifest.
    pub adapter_id: String,
    /// The exact version.
    pub version: String,
    /// The publisher name.
    pub publisher: String,
    /// The canonical SHA-256 of the document, in hex.
    pub sha256: String,
    /// The signature the document carried, in hex.
    pub signature: String,
    /// The signing key's identifier.
    pub key_id: String,
    /// The connector row the adapter was installed as.
    pub connector_name: String,
    /// When it was installed, in Unix seconds.
    pub installed_at: i64,
}

impl Adapter {
    /// Parses and validates an adapter manifest from JSON text.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the text is not valid JSON, holds an unknown field, an
    /// empty required field, a non-exact version, a forbidden identifier character, a bad host, a
    /// bad path prefix, a bad operation, a duplicate operation name, no operations, an unknown
    /// transport, or a malformed response schema.
    pub fn parse(json_text: &str) -> Result<Self> {
        let adapter: Self = serde_json::from_str(json_text).map_err(|error| {
            AerieError::Invalid(format!("the adapter manifest is not valid: {error}"))
        })?;
        adapter.check()?;
        Ok(adapter)
    }

    /// Returns the content hash of the manifest, in hex.
    ///
    /// The hash covers every field except `hash`, `signature`, and `key_id`. Key order and
    /// whitespace do not affect it.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Internal`] when the document cannot be written as JSON, and
    /// [`AerieError::Invalid`] when a number cannot be written as canonical JSON.
    pub fn content_hash(&self) -> Result<String> {
        canonical_sha256_hex(&self.canonical_value()?)
    }

    /// Compares the content hash with the declared hash.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Integrity`] on a mismatch.
    pub fn verify_hash(&self) -> Result<()> {
        let computed = self.content_hash()?;
        if computed == self.hash {
            return Ok(());
        }
        Err(AerieError::Integrity(format!(
            "the adapter {} {} declares the hash {} but its content hashes to {computed}",
            self.id, self.version, self.hash
        )))
    }

    /// Returns the canonical JSON value of the signed content.
    ///
    /// The value holds every field except `hash`, `signature`, and `key_id`.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Internal`] when the document cannot be written as JSON.
    pub fn canonical_value(&self) -> Result<Value> {
        let mut value = serde_json::to_value(self)
            .map_err(|error| AerieError::Internal(format!("adapter to json: {error}")))?;
        if let Some(map) = value.as_object_mut() {
            map.remove("hash");
            map.remove("signature");
            map.remove("key_id");
        }
        Ok(value)
    }

    /// Returns the operations as validated connector operations.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when an operation does not parse. [`Self::parse`] has already
    /// checked them, so this is the conversion for a caller that holds a constructed value.
    pub fn operations(&self) -> Result<Vec<ConnectorOperation>> {
        self.operations
            .iter()
            .map(|operation| {
                ConnectorOperation::parse(
                    &operation.name,
                    &operation.op,
                    &operation.method,
                    &operation.template,
                )
            })
            .collect()
    }

    /// Checks every rule that the parser does not cover.
    fn check(&self) -> Result<()> {
        self.check_fields()?;
        self.check_identity()?;
        self.check_version()?;
        self.check_transport()?;
        ScopeKind::parse(&self.scope_kind)?;
        self.check_host()?;
        self.check_prefixes()?;
        self.check_operations()?;
        if !self.response_schema.trim().is_empty() {
            serde_json::from_str::<Value>(&self.response_schema).map_err(|error| {
                AerieError::Invalid(format!("the adapter response schema is not JSON: {error}"))
            })?;
        }
        Ok(())
    }

    /// Checks that every required manifest field is present.
    fn check_fields(&self) -> Result<()> {
        let fields = [
            ("id", &self.id),
            ("name", &self.name),
            ("version", &self.version),
            ("publisher", &self.publisher),
            ("scope_kind", &self.scope_kind),
            ("host", &self.host),
            ("hash", &self.hash),
            ("sbom", &self.sbom),
        ];
        for (label, value) in fields {
            if value.trim().is_empty() {
                return Err(AerieError::Invalid(format!(
                    "the adapter manifest field {label} is empty"
                )));
            }
        }
        if let Some(homepage) = &self.homepage
            && homepage.trim().is_empty()
        {
            return Err(AerieError::Invalid(
                "the adapter manifest field homepage is empty".to_owned(),
            ));
        }
        Ok(())
    }

    /// Checks that the manifest names the one transport a manifest can describe.
    ///
    /// Email, syslog, and SQL are connector kinds with their own target rules, not an HTTP host,
    /// path prefix, and operation. A manifest that named one would describe a protocol it cannot
    /// carry, so it is refused before any row is written.
    fn check_transport(&self) -> Result<()> {
        if self.transport == Transport::Rest {
            return Ok(());
        }
        Err(AerieError::Invalid(format!(
            "a signed adapter manifest describes the rest transport, and this document names {}; \
             email, a SIEM, and SQL are built-in connector kinds with their own target and \
             credential rules (ADR 0064)",
            self.transport.as_str()
        )))
    }

    /// Checks that the adapter id is a lowercase slug.
    fn check_identity(&self) -> Result<()> {
        for character in self.id.chars() {
            if !(character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-') {
                return Err(AerieError::Invalid(format!(
                    "the adapter id {} holds {character}, which is not a lowercase letter, a \
                     digit, or a hyphen",
                    self.id
                )));
            }
        }
        Ok(())
    }

    /// Checks that the version is an exact major.minor.patch.
    fn check_version(&self) -> Result<()> {
        let parts: Vec<&str> = self.version.split('.').collect();
        let exact = parts.len() == 3
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
        if !exact {
            return Err(AerieError::Invalid(format!(
                "the adapter version {} is not an exact major.minor.patch version",
                self.version
            )));
        }
        Ok(())
    }

    /// Checks the host and port are one host and a positive port.
    fn check_host(&self) -> Result<()> {
        if self.port == 0 {
            return Err(AerieError::Invalid(
                "an adapter names a port above zero".to_owned(),
            ));
        }
        let host = self.host.trim();
        if host.is_empty()
            || host.contains('/')
            || host.contains(':')
            || host.contains(char::is_whitespace)
        {
            return Err(AerieError::Invalid(format!(
                "{host:?} is not a host; an adapter names one host and one port, and a scheme, a \
                 path, or a port belongs in the port field"
            )));
        }
        Ok(())
    }

    /// Checks that every path prefix is scoped to a path.
    fn check_prefixes(&self) -> Result<()> {
        if self.path_prefixes.is_empty() {
            return Err(AerieError::Invalid(
                "an adapter names at least one path prefix; an adapter with no prefix could reach \
                 the whole host, which is not a scope"
                    .to_owned(),
            ));
        }
        for prefix in &self.path_prefixes {
            if !prefix.starts_with('/')
                || prefix.contains("..")
                || prefix.contains(char::is_control)
            {
                return Err(AerieError::Invalid(format!(
                    "{prefix:?} is not a path prefix; a prefix begins with `/` and holds no `..`"
                )));
            }
        }
        Ok(())
    }

    /// Checks that the operations parse and have unique names.
    fn check_operations(&self) -> Result<()> {
        if self.operations.is_empty() {
            return Err(AerieError::Invalid(
                "an adapter declares at least one operation; an adapter with none offers no call"
                    .to_owned(),
            ));
        }
        let mut names: Vec<String> = Vec::with_capacity(self.operations.len());
        for operation in self.operations()? {
            if names.contains(&operation.name) {
                return Err(AerieError::Invalid(format!(
                    "the adapter declares the operation {:?} twice",
                    operation.name
                )));
            }
            names.push(operation.name);
        }
        Ok(())
    }
}

/// Records one installed adapter and the connector it became.
///
/// The caller has already verified the signature and the hash. This function writes the row that
/// says which document was installed, so an auditor can tell the manifest from the connector row it
/// produced.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written, including when the adapter id or
/// the connector name is already installed.
pub async fn record(
    pool: &AnyPool,
    adapter: &Adapter,
    sha256: &str,
    connector_name: &str,
    document: &str,
) -> Result<Installed> {
    let signature = adapter.signature.as_deref().ok_or_else(|| {
        AerieError::Invalid(
            "an adapter row is recorded only from a document that carried a signature".to_owned(),
        )
    })?;
    let key_id = adapter.key_id.as_deref().ok_or_else(|| {
        AerieError::Invalid(
            "an adapter row is recorded only from a document that names its key".to_owned(),
        )
    })?;
    let installed_at = now_unix();
    sqlx::query(
        "INSERT INTO connector_adapters (adapter_id, version, publisher, manifest_sha256, \
         signature, key_id, connector_name, document, installed_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(&adapter.id)
    .bind(&adapter.version)
    .bind(&adapter.publisher)
    .bind(sha256)
    .bind(signature)
    .bind(key_id)
    .bind(connector_name)
    .bind(document)
    .bind(installed_at)
    .execute(pool)
    .await?;
    Ok(Installed {
        adapter_id: adapter.id.clone(),
        version: adapter.version.clone(),
        publisher: adapter.publisher.clone(),
        sha256: sha256.to_owned(),
        signature: signature.to_owned(),
        key_id: key_id.to_owned(),
        connector_name: connector_name.to_owned(),
        installed_at,
    })
}

/// Lists the installed adapters, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool) -> Result<Vec<Installed>> {
    let rows = sqlx::query(
        "SELECT adapter_id, version, publisher, manifest_sha256, signature, key_id, \
         connector_name, installed_at FROM connector_adapters ORDER BY installed_at, adapter_id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(row_to_installed).collect())
}

/// Returns one installed adapter by identifier.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn get(pool: &AnyPool, adapter_id: &str) -> Result<Option<Installed>> {
    let row = sqlx::query(
        "SELECT adapter_id, version, publisher, manifest_sha256, signature, key_id, \
         connector_name, installed_at FROM connector_adapters WHERE adapter_id = $1",
    )
    .bind(adapter_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(row_to_installed))
}

fn row_to_installed(row: &sqlx::any::AnyRow) -> Installed {
    Installed {
        adapter_id: row.get("adapter_id"),
        version: row.get("version"),
        publisher: row.get("publisher"),
        sha256: row.get("manifest_sha256"),
        signature: row.get("signature"),
        key_id: row.get("key_id"),
        connector_name: row.get("connector_name"),
        installed_at: row.get("installed_at"),
    }
}

/// Removes one installed adapter and the connector row it wrote.
///
/// The request log is evidence, so this refuses rather than deleting a connector that has ever made
/// a call. An operator who wants it to stop reading or writing disables the connector instead.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the connector has a request row, and
/// [`AerieError::Storage`] when the transaction fails.
pub async fn remove(pool: &AnyPool, adapter_id: &str) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query("SELECT connector_name FROM connector_adapters WHERE adapter_id = $1")
        .bind(adapter_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(row) = row else {
        return Ok(false);
    };
    let connector_name: String = row.get("connector_name");
    let connector_id: Option<String> =
        sqlx::query_scalar("SELECT id FROM connectors WHERE name = $1")
            .bind(&connector_name)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some(connector_id) = connector_id.as_deref() {
        let calls: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM connector_requests WHERE connector_id = $1")
                .bind(connector_id)
                .fetch_one(&mut *tx)
                .await?;
        if calls > 0 {
            return Err(AerieError::PolicyDenied(format!(
                "the adapter {adapter_id} is installed as the connector {connector_name:?}, and \
                 that connector has {calls} request rows; the log is evidence, so remove the \
                 adapter only after the operator has disabled the connector instead"
            )));
        }
        sqlx::query("DELETE FROM connector_assignments WHERE connector_id = $1")
            .bind(connector_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM connector_adapters WHERE adapter_id = $1")
            .bind(adapter_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM connectors WHERE id = $1")
            .bind(connector_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(true);
    }
    sqlx::query("DELETE FROM connector_adapters WHERE adapter_id = $1")
        .bind(adapter_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const BASE_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

    fn base_value() -> Value {
        json!({
            "id": "example-adapter",
            "name": "Example Adapter",
            "version": "1.2.3",
            "publisher": "example-publisher",
            "homepage": "https://example.invalid/adapter",
            "transport": "rest",
            "scope_kind": "project",
            "host": "api.example.invalid",
            "port": 443,
            "path_prefixes": ["/v1"],
            "operations": [
                {"name": "read", "op": "read", "method": "GET", "template": "/v1/things/{id}"},
                {"name": "create", "op": "create", "method": "POST", "template": "/v1/things"}
            ],
            "response_schema": "",
            "hash": BASE_HASH,
            "sbom": "example-adapter.sbom.json"
        })
    }

    fn parse_value(value: &Value) -> Result<Adapter> {
        Adapter::parse(&value.to_string())
    }

    fn refusal(value: &Value) -> String {
        parse_value(value).unwrap_err().message().to_owned()
    }

    #[test]
    fn an_unknown_field_is_refused() {
        let mut value = base_value();
        value["capabilities"] = json!(["connector"]);
        let message = refusal(&value);
        assert!(message.contains("capabilities"), "{message}");
    }

    #[test]
    fn an_unknown_transport_is_refused() {
        // Email (SMTP/IMAP), a SIEM (syslog), and SQL are not HTTP request/response adapters. The
        // document cannot describe them, so each is a parse refusal rather than a stub that would
        // pretend a wire protocol exists.
        for transport in ["smtp", "imap", "syslog", "postgres"] {
            let mut value = base_value();
            value["transport"] = json!(transport);
            let message = refusal(&value);
            assert!(message.contains(transport), "{transport}: {message}");
        }
    }

    #[test]
    fn a_manifest_is_a_rest_adapter_only() {
        let adapter = parse_value(&base_value()).unwrap();
        assert_eq!(adapter.transport, Transport::Rest);
        assert_eq!(adapter.operations().unwrap().len(), 2);
        assert_eq!(adapter.operations().unwrap()[1].op.as_str(), "create");
    }

    #[test]
    fn a_duplicate_or_malformed_operation_is_refused() {
        let mut duplicate = base_value();
        duplicate["operations"][1]["name"] = json!("read");
        assert!(refusal(&duplicate).contains("twice"));

        let mut bad_method = base_value();
        bad_method["operations"][1]["method"] = json!("GET");
        assert!(refusal(&bad_method).contains("does not agree"));

        let mut empty = base_value();
        empty["operations"] = json!([]);
        assert!(refusal(&empty).contains("at least one operation"));
    }

    #[test]
    fn a_bad_host_or_prefix_is_refused() {
        let mut host = base_value();
        host["host"] = json!("https://api.example.invalid");
        assert!(refusal(&host).contains("not a host"));

        let mut prefix = base_value();
        prefix["path_prefixes"] = json!(["/v1/../admin"]);
        assert!(refusal(&prefix).contains("path prefix"));
    }

    #[test]
    fn the_hash_ignores_the_signature_fields_and_changes_with_content() {
        let adapter = parse_value(&base_value()).unwrap();
        let mut signed = adapter.clone();
        signed.hash = "11".repeat(32);
        signed.signature = Some("22".repeat(64));
        signed.key_id = Some("example-key".to_owned());
        assert_eq!(
            adapter.content_hash().unwrap(),
            signed.content_hash().unwrap()
        );

        let mut changed = adapter.clone();
        changed.operations[1].template = "/v1/other".to_owned();
        assert_ne!(
            adapter.content_hash().unwrap(),
            changed.content_hash().unwrap()
        );
        assert_eq!(adapter.verify_hash().unwrap_err().code(), "integrity");
    }

    #[test]
    fn a_signed_hash_verifies() {
        let mut adapter = parse_value(&base_value()).unwrap();
        adapter.hash = adapter.content_hash().unwrap();
        adapter.verify_hash().unwrap();
    }
}
