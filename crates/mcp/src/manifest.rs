//! Plugin manifests.
//!
//! A manifest is the allowlist of a plugin. A plugin declares what it needs
//! before it runs, and the host grants nothing else. An undeclared capability
//! is denied at the call site, so a plugin cannot widen its reach at runtime.
//!
//! # Strict parsing
//!
//! [`Manifest::load`] refuses an unknown field. A field that this build does
//! not understand is a permission that this build cannot honour, so the host
//! must not load the plugin.
//!
//! # Integrity
//!
//! [`Manifest::content_hash`] returns a SHA-256 digest over the canonical JSON
//! form of the manifest, without the `hash`, `signature`, and `key_id` fields.
//! [`Manifest::verify_hash`] compares the digest with the declared hash.
//! [`Manifest::verify_signature`] checks a detached Ed25519 signature over the
//! same canonical bytes.
//!
//! # Signatures
//!
//! The `signature` and `key_id` fields are optional in the JSON document, so a
//! publisher can ship them in a separate side file. A manifest that carries no
//! signature never passes [`Manifest::verify_signature`], and
//! [`Manifest::trust`] then returns [`Trust::Refused`].

use aerie_core::canonical::{canonical_sha256_hex, to_canonical_bytes};
use aerie_core::{AerieError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The closed set of plugin kinds.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A server that speaks the MCP protocol.
    McpServer,
    /// A connector to an external system.
    Connector,
    /// A source of secrets.
    SecretProvider,
    /// A pack of roles, prompts, and checklists.
    RolePack,
    /// A pack of extra sandbox rules.
    SandboxRulePack,
    /// A declarative UI panel.
    UiPanel,
}

impl Kind {
    /// Returns the stored name of the kind.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::McpServer => "mcp_server",
            Self::Connector => "connector",
            Self::SecretProvider => "secret_provider",
            Self::RolePack => "role_pack",
            Self::SandboxRulePack => "sandbox_rule_pack",
            Self::UiPanel => "ui_panel",
        }
    }

    /// Parses a stored kind name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the text is not in the closed set.
    /// The message names the refused value.
    pub fn from_stored(text: &str) -> Result<Self> {
        match text {
            "mcp_server" => Ok(Self::McpServer),
            "connector" => Ok(Self::Connector),
            "secret_provider" => Ok(Self::SecretProvider),
            "role_pack" => Ok(Self::RolePack),
            "sandbox_rule_pack" => Ok(Self::SandboxRulePack),
            "ui_panel" => Ok(Self::UiPanel),
            other => Err(AerieError::Invalid(format!(
                "the plugin kind {other} is not in the closed set"
            ))),
        }
    }
}

/// The closed set of capabilities that a plugin can declare.
///
/// A capability is a permission to act in a category. The manifest is the
/// allowlist, so the host denies a capability that the manifest does not hold.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Run an MCP server and answer tool calls.
    McpServer,
    /// Act on an external system through a connector.
    Connector,
    /// Provide secrets to the broker.
    SecretProvider,
    /// Add roles, prompts, and checklists.
    RolePack,
    /// Add sandbox rules.
    SandboxRulePack,
    /// Render a declarative UI panel.
    UiPanel,
}

impl Capability {
    /// Returns the stored name of the capability.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::McpServer => "mcp_server",
            Self::Connector => "connector",
            Self::SecretProvider => "secret_provider",
            Self::RolePack => "role_pack",
            Self::SandboxRulePack => "sandbox_rule_pack",
            Self::UiPanel => "ui_panel",
        }
    }

    /// Parses a stored capability name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the text is not in the closed set.
    /// The message names the refused value.
    pub fn from_stored(text: &str) -> Result<Self> {
        match text {
            "mcp_server" => Ok(Self::McpServer),
            "connector" => Ok(Self::Connector),
            "secret_provider" => Ok(Self::SecretProvider),
            "role_pack" => Ok(Self::RolePack),
            "sandbox_rule_pack" => Ok(Self::SandboxRulePack),
            "ui_panel" => Ok(Self::UiPanel),
            other => Err(AerieError::Invalid(format!(
                "the plugin capability {other} is not in the closed set"
            ))),
        }
    }
}

/// The exact permissions that a plugin declares.
///
/// Every list holds exact entries. A wildcard entry never passes validation,
/// because a wildcard is a permission that no review can bound.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Permission {
    /// The network hosts that the plugin may reach.
    pub network_hosts: Vec<String>,
    /// The file roots that the plugin may open.
    pub file_roots: Vec<String>,
    /// The secret names that the plugin may request.
    pub secret_names: Vec<String>,
    /// The artifact types that the plugin may produce.
    pub artifact_types: Vec<String>,
}

impl Permission {
    /// Refuses a wildcard entry in any list.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when an entry holds `*` or is empty. The
    /// message names the list and the entry.
    fn check(&self) -> Result<()> {
        let lists = [
            ("network_hosts", &self.network_hosts),
            ("file_roots", &self.file_roots),
            ("secret_names", &self.secret_names),
            ("artifact_types", &self.artifact_types),
        ];
        for (label, entries) in lists {
            for entry in entries {
                if entry.contains('*') {
                    return Err(AerieError::Invalid(format!(
                        "the permission {label} holds the wildcard entry {entry}, \
                         and the manifest allows exact entries only"
                    )));
                }
                if entry.trim().is_empty() {
                    return Err(AerieError::Invalid(format!(
                        "the permission {label} holds an empty entry, \
                         and the manifest allows exact entries only"
                    )));
                }
            }
        }
        Ok(())
    }
}

/// The sandbox requirements of a plugin.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Sandbox {
    /// Whether the plugin must run in a sandbox.
    pub required: bool,
    /// Whether the plugin needs network egress.
    pub egress: bool,
}

/// A parsed plugin manifest.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// The stable plugin identifier, in lowercase letters, digits, and hyphens.
    pub id: String,
    /// The display name.
    pub name: String,
    /// The exact version, as `major.minor.patch`.
    pub version: String,
    /// The publisher name.
    pub publisher: String,
    /// The publisher home page, when one is present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    /// The plugin kind.
    pub kind: Kind,
    /// The entry point of the plugin, such as a program or a tool name.
    pub entry_point: String,
    /// The declared capabilities.
    pub capabilities: Vec<Capability>,
    /// The declared exact permissions.
    pub permissions: Permission,
    /// The sandbox requirements.
    pub sandbox: Sandbox,
    /// The declared SHA-256 digest of the manifest content, in hex.
    pub hash: String,
    /// The detached Ed25519 signature over the canonical content, in hex.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// The identifier of the signing key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    /// The path or identifier of the SBOM for this release.
    pub sbom: String,
}

/// The outcome of a trust decision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Trust {
    /// The hash is good, the signature is good, and the publisher is known.
    ///
    /// A verified plugin loads.
    Verified,
    /// The hash is good and the signature is good, but the publisher is unknown.
    ///
    /// An unverified plugin loads only when an owner decision is recorded
    /// elsewhere. The decision is not part of this type.
    UnverifiedPublisher,
    /// The hash or the signature is bad, or the signature is missing.
    ///
    /// A refused plugin never loads. The reason names the failed check.
    Refused {
        /// The reason for the refusal.
        reason: String,
    },
}

impl Manifest {
    /// Parses and validates a manifest from JSON text.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the text is not valid JSON, when it
    /// holds an unknown field, when a required field is empty, when the version
    /// is not exact, when the identifier holds a forbidden character, or when a
    /// permission holds a wildcard entry.
    pub fn load(json_text: &str) -> Result<Self> {
        let manifest: Self = serde_json::from_str(json_text).map_err(|error| {
            AerieError::Invalid(format!("the plugin manifest is not valid: {error}"))
        })?;
        manifest.check()?;
        Ok(manifest)
    }

    /// Returns the content hash of the manifest, in hex.
    ///
    /// The hash covers the canonical JSON form of every field except `hash`,
    /// `signature`, and `key_id`. Key order and whitespace do not affect the
    /// result.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Internal`] when the manifest cannot be written as
    /// JSON, and [`AerieError::Invalid`] when a number cannot be written as
    /// canonical JSON.
    pub fn content_hash(&self) -> Result<String> {
        canonical_sha256_hex(&self.canonical_value()?)
    }

    /// Compares the content hash with the declared hash.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Integrity`] on a mismatch. The message names the
    /// declared value and the computed value.
    pub fn verify_hash(&self) -> Result<()> {
        let computed = self.content_hash()?;
        if computed == self.hash {
            return Ok(());
        }
        Err(AerieError::Integrity(format!(
            "the plugin {} declares the hash {} but its content hashes to {computed}",
            self.id, self.hash
        )))
    }

    /// Verifies the detached signature over the canonical content.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Integrity`] when the manifest holds no signature,
    /// or when the signature does not match the content or the key. The message
    /// names the plugin id.
    pub fn verify_signature(&self, key_hex: &str) -> Result<()> {
        let Some(signature) = self.signature.as_deref() else {
            return Err(AerieError::Integrity(format!(
                "the plugin {} has no signature, and an unsigned manifest never loads",
                self.id
            )));
        };
        let bytes = to_canonical_bytes(&self.canonical_value()?)?;
        aerie_installer::signature::verify_detached(&bytes, signature, key_hex).map_err(|error| {
            AerieError::Integrity(format!(
                "the signature of the plugin {} does not verify: {error}",
                self.id
            ))
        })
    }

    /// Returns true when the manifest declares the capability.
    #[must_use]
    pub fn permitted(&self, capability: &Capability) -> bool {
        self.capabilities.contains(capability)
    }

    /// Confirms that the manifest declares the capability.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::PolicyDenied`] when the manifest does not declare
    /// the capability. The message names the plugin and the capability. The
    /// host calls this before a plugin uses a capability, so an undeclared
    /// capability is always denied.
    pub fn require(&self, capability: &Capability) -> Result<()> {
        if self.permitted(capability) {
            return Ok(());
        }
        Err(AerieError::PolicyDenied(format!(
            "the plugin {} does not declare the capability {}, \
             and an undeclared capability is denied",
            self.id,
            capability.as_str()
        )))
    }

    /// Returns the exact pinned version.
    ///
    /// A manifest carries one exact `major.minor.patch` version, and there is no
    /// other form of version. [`Manifest::load`] refuses a range, a floating
    /// tag, or a pattern, so this method cannot return one.
    #[must_use]
    pub fn pinned_version(&self) -> &str {
        &self.version
    }

    /// Decides whether the host trusts the manifest.
    ///
    /// A bad hash or a bad signature gives [`Trust::Refused`]. A good signature
    /// from an unknown publisher gives [`Trust::UnverifiedPublisher`]. A good
    /// signature from a known publisher gives [`Trust::Verified`].
    #[must_use]
    pub fn trust(&self, key_hex: &str, known_publisher: bool) -> Trust {
        if let Err(error) = self.verify_hash() {
            return Trust::Refused {
                reason: error.to_string(),
            };
        }
        if let Err(error) = self.verify_signature(key_hex) {
            return Trust::Refused {
                reason: error.to_string(),
            };
        }
        if known_publisher {
            Trust::Verified
        } else {
            Trust::UnverifiedPublisher
        }
    }

    /// Loads a manifest and refuses it unless the hash and the signature hold.
    ///
    /// This is the entry point a loader should use, because it cannot be called
    /// in a way that uses an unverified manifest: a manifest with a bad hash or
    /// a bad signature is an error here and not a value the caller may ignore.
    /// A good signature from a publisher that the host does not know is
    /// returned as [`Trust::UnverifiedPublisher`], so the decision stays with
    /// the caller, and the caller has to make it.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when [`Manifest::load`] refuses the text,
    /// and [`AerieError::Integrity`] when the hash or the signature does not
    /// hold.
    pub fn open(json_text: &str, key_hex: &str, known_publisher: bool) -> Result<(Self, Trust)> {
        let manifest = Self::load(json_text)?;
        let trust = manifest.trust(key_hex, known_publisher);
        if let Trust::Refused { reason } = &trust {
            return Err(AerieError::Integrity(format!(
                "the plugin {} is refused: {reason}",
                manifest.id
            )));
        }
        Ok((manifest, trust))
    }

    /// Returns the canonical JSON value of the signed content.
    ///
    /// The value holds every field except `hash`, `signature`, and `key_id`.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Internal`] when the manifest cannot be written as
    /// JSON.
    fn canonical_value(&self) -> Result<Value> {
        let mut value = serde_json::to_value(self)
            .map_err(|error| AerieError::Internal(format!("manifest to json: {error}")))?;
        if let Some(map) = value.as_object_mut() {
            map.remove("hash");
            map.remove("signature");
            map.remove("key_id");
        }
        Ok(value)
    }

    /// Check every rule that the parser does not cover.
    fn check(&self) -> Result<()> {
        let fields = [
            ("id", &self.id),
            ("name", &self.name),
            ("version", &self.version),
            ("publisher", &self.publisher),
            ("entry_point", &self.entry_point),
            ("hash", &self.hash),
            ("sbom", &self.sbom),
        ];
        for (label, value) in fields {
            if value.trim().is_empty() {
                return Err(AerieError::Invalid(format!(
                    "the plugin manifest field {label} is empty"
                )));
            }
        }
        if let Some(homepage) = &self.homepage
            && homepage.trim().is_empty()
        {
            return Err(AerieError::Invalid(
                "the plugin manifest field homepage is empty".to_owned(),
            ));
        }
        for character in self.id.chars() {
            if !(character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-') {
                return Err(AerieError::Invalid(format!(
                    "the plugin id {} holds {character}, \
                     which is not a lowercase letter, a digit, or a hyphen",
                    self.id
                )));
            }
        }
        let parts: Vec<&str> = self.version.split('.').collect();
        let exact = parts.len() == 3
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
        if !exact {
            return Err(AerieError::Invalid(format!(
                "the plugin version {} is not an exact major.minor.patch version",
                self.version
            )));
        }
        self.permissions.check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const BASE_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

    fn base_value() -> Value {
        json!({
            "id": "example-plugin",
            "name": "Example Plugin",
            "version": "1.2.3",
            "publisher": "example-publisher",
            "homepage": "https://example.invalid/plugin",
            "kind": "mcp_server",
            "entry_point": "example-tool",
            "capabilities": ["mcp_server"],
            "permissions": {
                "network_hosts": [],
                "file_roots": [],
                "secret_names": [],
                "artifact_types": []
            },
            "sandbox": {"required": true, "egress": false},
            "hash": BASE_HASH,
            "sbom": "example-plugin.sbom.json"
        })
    }

    fn load_value(value: &Value) -> Result<Manifest> {
        Manifest::load(&value.to_string())
    }

    fn base() -> Manifest {
        load_value(&base_value()).unwrap()
    }

    fn refusal(value: &Value) -> String {
        load_value(value).unwrap_err().message().to_owned()
    }

    #[test]
    fn an_unknown_field_is_refused() {
        let mut value = base_value();
        value["surprise"] = json!(true);
        let message = refusal(&value);
        assert!(message.contains("surprise"), "{message}");
    }

    #[test]
    fn an_empty_required_field_is_refused() {
        let mut value = base_value();
        value["name"] = json!("   ");
        let message = refusal(&value);
        assert!(message.contains("name"), "{message}");
    }

    #[test]
    fn a_floating_version_is_refused() {
        for version in [
            "1.2",
            "1.2.3.4",
            "^1.2.3",
            "~1.2.3",
            "*",
            "1.2.x",
            "1.2.3-rc1",
        ] {
            let mut value = base_value();
            value["version"] = json!(version);
            let message = refusal(&value);
            assert!(message.contains(version), "{version}: {message}");
        }
    }

    #[test]
    fn an_id_with_a_forbidden_character_is_refused() {
        let mut value = base_value();
        value["id"] = json!("Example_Plugin");
        let message = refusal(&value);
        assert!(message.contains('_'), "{message}");
    }

    #[test]
    fn an_unknown_capability_is_refused() {
        let mut value = base_value();
        value["capabilities"] = json!(["telepathy"]);
        let message = refusal(&value);
        assert!(message.contains("telepathy"), "{message}");
    }

    #[test]
    fn a_wildcard_permission_is_refused() {
        for label in [
            "network_hosts",
            "file_roots",
            "secret_names",
            "artifact_types",
        ] {
            let mut value = base_value();
            value["permissions"][label] = json!(["*.example.invalid"]);
            let message = refusal(&value);
            assert!(message.contains(label), "{label}: {message}");
            assert!(message.contains("*.example.invalid"), "{label}: {message}");
        }
    }

    #[test]
    fn a_wildcard_alone_is_refused() {
        let mut value = base_value();
        value["permissions"]["network_hosts"] = json!(["*"]);
        let message = refusal(&value);
        assert!(message.contains('*'), "{message}");
    }

    #[test]
    fn the_hash_ignores_the_signature_fields() {
        let plain = base();
        let mut signed = plain.clone();
        signed.hash = "1111111111111111111111111111111111111111111111111111111111111111".to_owned();
        signed.signature = Some("22".repeat(64));
        signed.key_id = Some("example-key".to_owned());
        assert_eq!(
            plain.content_hash().unwrap(),
            signed.content_hash().unwrap()
        );
    }

    #[test]
    fn the_hash_changes_when_a_content_field_changes() {
        let reference = base().content_hash().unwrap();
        let changes: [fn(&mut Manifest); 11] = [
            |m| m.id = "other-plugin".to_owned(),
            |m| m.name = "Other Plugin".to_owned(),
            |m| m.version = "1.2.4".to_owned(),
            |m| m.publisher = "other-publisher".to_owned(),
            |m| m.homepage = None,
            |m| m.kind = Kind::Connector,
            |m| m.entry_point = "other-tool".to_owned(),
            |m| m.capabilities.push(Capability::Connector),
            |m| {
                m.permissions
                    .network_hosts
                    .push("example.invalid".to_owned())
            },
            |m| m.sandbox.egress = true,
            |m| m.sbom = "other-plugin.sbom.json".to_owned(),
        ];
        for change in changes {
            let mut manifest = base();
            change(&mut manifest);
            assert_ne!(reference, manifest.content_hash().unwrap());
        }
    }

    #[test]
    fn an_undeclared_capability_is_denied() {
        let manifest = base();
        let error = manifest.require(&Capability::Connector).unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        assert!(error.message().contains("example-plugin"), "{error}");
        assert!(error.message().contains("connector"), "{error}");
        assert!(!manifest.permitted(&Capability::Connector));
        manifest.require(&Capability::McpServer).unwrap();
        assert!(manifest.permitted(&Capability::McpServer));
    }

    #[test]
    fn trust_returns_each_value() {
        let key = aerie_installer::signature::keygen().unwrap();
        let other = aerie_installer::signature::keygen().unwrap();

        let mut manifest = base();
        manifest.hash = manifest.content_hash().unwrap();
        let bytes = to_canonical_bytes(&manifest.canonical_value().unwrap()).unwrap();
        manifest.signature =
            Some(aerie_installer::signature::sign_bytes(&bytes, &key.secret).unwrap());

        assert_eq!(manifest.trust(&key.public, true), Trust::Verified);
        assert_eq!(
            manifest.trust(&key.public, false),
            Trust::UnverifiedPublisher
        );
        assert!(matches!(
            manifest.trust(&other.public, true),
            Trust::Refused { .. }
        ));

        let mut tampered = manifest.clone();
        tampered.hash = "33".repeat(32);
        assert!(matches!(
            tampered.trust(&key.public, true),
            Trust::Refused { .. }
        ));
    }

    #[test]
    fn open_refuses_a_manifest_that_does_not_verify() {
        let key = aerie_installer::signature::keygen().unwrap();
        let mut manifest = base();
        manifest.hash = manifest.content_hash().unwrap();
        let bytes = to_canonical_bytes(&manifest.canonical_value().unwrap()).unwrap();
        manifest.signature =
            Some(aerie_installer::signature::sign_bytes(&bytes, &key.secret).unwrap());
        let text = serde_json::to_string(&manifest).unwrap();

        let (opened, trust) = Manifest::open(&text, &key.public, true).unwrap();
        assert_eq!(opened.id, "example-plugin");
        assert_eq!(trust, Trust::Verified);

        let (_, trust) = Manifest::open(&text, &key.public, false).unwrap();
        assert_eq!(trust, Trust::UnverifiedPublisher);

        // A tampered document is an error and not a value that a caller can
        // forget to check.
        let mut tampered = manifest.clone();
        tampered.entry_point = "other-tool".to_owned();
        let error = Manifest::open(
            &serde_json::to_string(&tampered).unwrap(),
            &key.public,
            true,
        )
        .unwrap_err();
        assert_eq!(error.code(), "integrity");
        assert!(error.message().contains("example-plugin"), "{error}");
    }

    #[test]
    fn an_unsigned_manifest_is_refused() {
        let manifest = base();
        let error = manifest.verify_signature(&"44".repeat(32)).unwrap_err();
        assert_eq!(error.code(), "integrity");
        assert!(error.message().contains("example-plugin"), "{error}");
    }
}
