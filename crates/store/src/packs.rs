//! Domain packs: signed data that proposes a configuration, and the rows it is installed as.
//!
//! §7.19: "A domain pack is a signed data bundle with role templates and aliases, task types and
//! evidence rules, workspace file templates, prompt fragments and checklists, connector presets,
//! example routines, and a sandbox profile preset." This module is that document's **shape**, its
//! strict parser, its canonical hash, and the rows an installed pack lives in. The signature check
//! is `crates/hub/src/packs.rs`, because the Ed25519 verifier is a dependency of the hub and not of
//! the store: a store that could verify signatures would be a second place that decides what is
//! trusted.
//!
//! # A pack is data, not code
//!
//! There is no `impl` of anything here that does work for a pack: no capability, no tool, no hook.
//! The document is parsed into values and written to a row, and the only thing the rest of the
//! product does with it is **read templates**. That is §7.19's first rule as a shape: there is
//! nowhere in this type for a pack to say "I may run this".
//!
//! # Nothing a pack says takes effect by itself
//!
//! Three parts of §7.19's "Rules" are enforced here rather than explained in a document:
//!
//!   * a connector preset and an example routine carry `enabled`, and [`Pack::check`] refuses a
//!     pack that sets either to true — a pack proposes a preset and never switches one on;
//!   * [`Pack::check`] refuses a document that names a capability, a risk class, or a policy
//!     override, even though the struct would reject the field anyway, so the caller gets a
//!     sentence about authority rather than about JSON;
//!   * [`install`] writes `state = 'proposed'` and `enabled = 0`, and migration `0125`'s `CHECK`
//!     refuses an approved-flag on an unapproved row. Approving is [`approve`], a separate act by a
//!     named person, and enabling is a third.
//!
//! # A user can run more than one pack
//!
//! Rows are keyed by `(pack_id, version)`, so two packs coexist, and [`task_template`] resolves a
//! task's declared type across every **enabled** pack. A task declares its type; the pack supplies
//! the template and the evidence rule, and nothing else.

use aerie_core::canonical::canonical_sha256_hex;
use aerie_core::{AerieError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{AnyPool, Row};

/// A pack that ships inside the binary.
pub const SOURCE_BUILT_IN: &str = "built-in";
/// A pack that was installed from a file, and therefore had to be signed.
pub const SOURCE_FILE: &str = "file";
/// Installed, and waiting for a person.
pub const STATE_PROPOSED: &str = "proposed";
/// Approved by a named person, and only now allowed to be enabled.
pub const STATE_APPROVED: &str = "approved";

/// The keys a pack may not use, and the sentence for each.
///
/// The struct refuses these as unknown fields already. This table exists so the refusal says *why*
/// rather than "unknown field `capabilities`": a pack claiming a capability is not a typo, it is a
/// pack trying to be a permission model, and §7.19 says it cannot be one.
const FORBIDDEN: [(&str, &str); 6] = [
    (
        "capabilities",
        "a pack cannot grant a capability; it proposes a configuration and a person approves it",
    ),
    (
        "capability",
        "a pack cannot grant a capability; it proposes a configuration and a person approves it",
    ),
    (
        "policy",
        "a pack cannot change policy; the policy bundle and the security floor are not a pack's to change",
    ),
    (
        "policies",
        "a pack cannot change policy; the policy bundle and the security floor are not a pack's to change",
    ),
    (
        "risk",
        "a pack cannot change a risk class; the classifier is the floor and a pack is a preference",
    ),
    (
        "risk_classes",
        "a pack cannot change a risk class; the classifier is the floor and a pack is a preference",
    ),
];

/// A role a pack suggests.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RoleTemplate {
    /// The role's identifier, as a bot's `role` would hold it.
    pub id: String,
    /// The title a person reads.
    pub title: String,
    /// The instruction text the role starts from.
    #[serde(default)]
    pub instructions: String,
}

/// Another name for a role in this pack.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Alias {
    /// The alias.
    pub alias: String,
    /// The role it means.
    pub role: String,
}

/// One task type and the evidence it requires.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskType {
    /// The type's identifier, which a task declares.
    pub id: String,
    /// The title a person reads.
    pub title: String,
    /// What a finished task of this type has to show.
    #[serde(default)]
    pub evidence: Vec<String>,
}

/// One file a pack suggests for a workspace.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FileTemplate {
    /// A path relative to the workspace.
    pub path: String,
    /// The starting contents.
    #[serde(default)]
    pub content: String,
}

/// One prompt fragment.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Prompt {
    /// The fragment's identifier.
    pub id: String,
    /// The text.
    pub text: String,
}

/// One checklist.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Checklist {
    /// The checklist's identifier.
    pub id: String,
    /// Its items, in order.
    #[serde(default)]
    pub items: Vec<String>,
}

/// A connector a pack suggests. It is **never** enabled by the pack.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectorPreset {
    /// The name the connector would be added under.
    pub name: String,
    /// The host it would reach.
    pub host: String,
    /// The path prefixes it would be scoped to.
    #[serde(default)]
    pub path_prefixes: Vec<String>,
    /// The credential **reference**, never a value.
    #[serde(default)]
    pub credential: String,
    /// Whether the preset is on. A pack may only say `false`; [`Pack::check`] refuses `true`.
    #[serde(default)]
    pub enabled: bool,
}

/// A sandbox profile a pack suggests.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxProfile {
    /// The profile's name.
    pub name: String,
    /// `none`, `hub`, or `allowlist` — the agent's own words for the bot's network.
    pub network: String,
}

/// An example routine a pack suggests. It is **never** enabled by the pack.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RoutineExample {
    /// The routine's name.
    pub name: String,
    /// What it would be asked to do.
    pub instructions: String,
    /// Whether it is on. A pack may only say `false`; [`Pack::check`] refuses `true`.
    #[serde(default)]
    pub enabled: bool,
}

/// A domain pack, as a document.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pack {
    /// The stable identifier, lowercase letters, digits, and hyphens.
    pub id: String,
    /// The display name.
    pub name: String,
    /// The exact version, as `major.minor.patch`.
    pub version: String,
    /// What the pack is for.
    #[serde(default)]
    pub description: String,
    /// The roles it suggests.
    #[serde(default)]
    pub roles: Vec<RoleTemplate>,
    /// Other names for those roles.
    #[serde(default)]
    pub aliases: Vec<Alias>,
    /// The task types it supplies, with their evidence rules.
    #[serde(default)]
    pub task_types: Vec<TaskType>,
    /// Files it suggests for a workspace.
    #[serde(default)]
    pub workspace_files: Vec<FileTemplate>,
    /// Prompt fragments.
    #[serde(default)]
    pub prompts: Vec<Prompt>,
    /// Checklists.
    #[serde(default)]
    pub checklists: Vec<Checklist>,
    /// Connector presets, disabled by default.
    #[serde(default)]
    pub connector_presets: Vec<ConnectorPreset>,
    /// A sandbox profile preset.
    #[serde(default)]
    pub sandbox_profile: Option<SandboxProfile>,
    /// Example routines, disabled by default.
    #[serde(default)]
    pub example_routines: Vec<RoutineExample>,
    /// The detached Ed25519 signature over the canonical content, in hex.
    ///
    /// Absent only for a pack that ships inside the binary, which is trusted by construction the
    /// way the default policy bundle is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// The identifier of the signing key, when the document carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
}

/// An installed pack, as a row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Installed {
    /// The row identifier.
    pub id: String,
    /// The pack's own identifier.
    pub pack_id: String,
    /// The display name.
    pub name: String,
    /// The exact version.
    pub version: String,
    /// `built-in` or `file`.
    pub source: String,
    /// The canonical SHA-256 of the document, in hex.
    pub sha256: String,
    /// The signature, and empty for a built-in pack.
    pub signature: String,
    /// The key identifier, and empty for a built-in pack.
    pub key_id: String,
    /// `proposed` or `approved`.
    pub state: String,
    /// Whether the pack is on. Never true before approval.
    pub enabled: bool,
    /// When it was installed.
    pub installed_at: i64,
    /// Who approved it, and `None` while it is proposed.
    pub approved_by: Option<String>,
    /// When it was approved.
    pub approved_at: Option<i64>,
}

impl Pack {
    /// Parses and validates a pack document.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::PolicyDenied`] when the document names a capability, a risk class, or
    /// a policy override, and [`AerieError::Invalid`] for anything else [`check`](Pack::check)
    /// refuses, for an unknown field, or for invalid JSON.
    pub fn parse(text: &str) -> Result<Self> {
        let value: Value = serde_json::from_str(text)
            .map_err(|error| AerieError::Invalid(format!("the pack is not valid JSON: {error}")))?;
        if let Some(object) = value.as_object() {
            for (key, reason) in FORBIDDEN {
                if object.contains_key(key) {
                    return Err(AerieError::PolicyDenied(format!(
                        "the pack uses {:?}, and {reason}",
                        key
                    )));
                }
            }
        }
        let pack: Self = serde_json::from_value(value).map_err(|error| {
            AerieError::Invalid(format!(
                "the pack is not one this build understands: {error}"
            ))
        })?;
        pack.check()?;
        Ok(pack)
    }

    /// Checks every rule a pack has to obey.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::PolicyDenied`] for a connector preset or example routine that is
    /// enabled, and [`AerieError::Invalid`] for an identifier or version that is not in the shape
    /// the rest of the product assumes, a sandbox profile that names an unknown network, or a
    /// duplicate identifier inside one section.
    pub fn check(&self) -> Result<()> {
        self.check_shape()?;
        self.check_proposals()?;
        self.check_unique_ids()
    }

    /// Checks the pack's own identifier, version, and name.
    fn check_shape(&self) -> Result<()> {
        if !is_slug(&self.id) {
            return Err(AerieError::Invalid(format!(
                "the pack id {:?} is not lowercase letters, digits, and hyphens",
                self.id
            )));
        }
        if !is_version(&self.version) {
            return Err(AerieError::Invalid(format!(
                "the pack version {:?} is not an exact major.minor.patch",
                self.version
            )));
        }
        if self.name.trim().is_empty() {
            return Err(AerieError::Invalid("a pack needs a name".to_owned()));
        }
        Ok(())
    }

    /// Checks that the pack proposes connectors and routines rather than enabling them.
    fn check_proposals(&self) -> Result<()> {
        // The first rule of §7.19 as a check: a pack proposes, and a proposal that is already on is
        // not a proposal.
        for preset in &self.connector_presets {
            if preset.enabled {
                return Err(AerieError::PolicyDenied(format!(
                    "the pack enables the connector preset {:?}, and a pack proposes a connector \
                     with the preset off; a person approves it",
                    preset.name
                )));
            }
        }
        for routine in &self.example_routines {
            if routine.enabled {
                return Err(AerieError::PolicyDenied(format!(
                    "the pack enables the example routine {:?}, and a pack proposes a routine with \
                     it off; a person turns it on",
                    routine.name
                )));
            }
        }
        if let Some(profile) = &self.sandbox_profile
            && !matches!(profile.network.as_str(), "none" | "hub" | "allowlist")
        {
            return Err(AerieError::Invalid(format!(
                "the sandbox profile {:?} names the network {:?}, and the agent's three are \
                 none, hub, and allowlist",
                profile.name, profile.network
            )));
        }
        Ok(())
    }

    /// Checks that no section names the same identifier twice.
    fn check_unique_ids(&self) -> Result<()> {
        let mut seen = std::collections::BTreeSet::new();
        for role in &self.roles {
            insert_id(&mut seen, "role", &role.id)?;
        }
        for task in &self.task_types {
            insert_id(&mut seen, "task type", &task.id)?;
            if !is_slug(&task.id) {
                return Err(AerieError::Invalid(format!(
                    "the task type {:?} is not a word a task can declare",
                    task.id
                )));
            }
        }
        for fragment in &self.prompts {
            insert_id(&mut seen, "prompt", &fragment.id)?;
        }
        for checklist in &self.checklists {
            insert_id(&mut seen, "checklist", &checklist.id)?;
        }
        Ok(())
    }

    /// Returns the canonical SHA-256 of the pack, in hex.
    ///
    /// The hash covers the canonical JSON of every field except `signature` and `key_id`, which is
    /// the same rule the plugin manifest uses: a signature cannot cover itself, and a key id that
    /// were covered could not be corrected on a re-key.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Internal`] when the pack cannot be written as JSON.
    pub fn content_hash(&self) -> Result<String> {
        canonical_sha256_hex(&self.canonical_value()?)
    }

    /// Returns the value the hash and the signature cover.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Internal`] when the pack cannot be written as JSON.
    pub fn canonical_value(&self) -> Result<Value> {
        let mut value = serde_json::to_value(self)
            .map_err(|error| AerieError::Internal(format!("pack to json: {error}")))?;
        if let Some(object) = value.as_object_mut() {
            object.remove("signature");
            object.remove("key_id");
        }
        Ok(value)
    }

    /// Returns the task type a task declares, when this pack supplies it.
    #[must_use]
    pub fn task_type(&self, id: &str) -> Option<&TaskType> {
        self.task_types.iter().find(|task| task.id == id)
    }
}

/// Returns true for the identifier shape a pack and its task types use.
fn is_slug(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !text.starts_with('-')
        && !text.ends_with('-')
}

/// Records a section identifier and refuses a second use of it.
fn insert_id<'a>(
    seen: &mut std::collections::BTreeSet<(&'static str, &'a str)>,
    kind: &'static str,
    id: &'a str,
) -> Result<()> {
    if !seen.insert((kind, id)) {
        return Err(AerieError::Invalid(format!(
            "the pack names the {kind} {id:?} twice"
        )));
    }
    Ok(())
}

/// Returns true for `major.minor.patch`, with no range, tag, or wildcard.
fn is_version(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

/// Installs one pack as **proposed**, and returns the row.
///
/// The signature is verified by the caller (`crates/hub/src/packs.rs`) before this is reached, and
/// the hash stored here is the one computed from the document that was verified. Nothing takes
/// effect: the row is `proposed` and disabled, and migration `0125` refuses any other shape.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when this exact `(pack_id, version)` is already installed, and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn install(
    pool: &AnyPool,
    pack: &Pack,
    source: &str,
    sha256: &str,
    document: &str,
) -> Result<Installed> {
    if !matches!(source, SOURCE_BUILT_IN | SOURCE_FILE) {
        return Err(AerieError::Invalid(format!(
            "the pack source {source:?} is not one of {SOURCE_BUILT_IN}, {SOURCE_FILE}"
        )));
    }
    let signature = pack.signature.clone().unwrap_or_default();
    if source == SOURCE_FILE && signature.is_empty() {
        return Err(AerieError::Integrity(
            "a pack installed from a file has to be signed, and this document is not".to_owned(),
        ));
    }
    let existing: Option<String> =
        sqlx::query_scalar("SELECT id FROM domain_packs WHERE pack_id = $1 AND version = $2")
            .bind(&pack.id)
            .bind(&pack.version)
            .fetch_optional(pool)
            .await?;
    if let Some(existing) = existing {
        return Err(AerieError::Invalid(format!(
            "the pack {} {} is already installed as row {existing}, and a pinned version installs \
             once; install the new version instead",
            pack.id, pack.version
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = aerie_core::now_unix();
    sqlx::query(
        "INSERT INTO domain_packs \
         (id, pack_id, name, version, source, sha256, signature, key_id, document, state, enabled, \
          installed_at, approved_at, approved_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 0, $11, NULL, NULL)",
    )
    .bind(&id)
    .bind(&pack.id)
    .bind(&pack.name)
    .bind(&pack.version)
    .bind(source)
    .bind(sha256)
    .bind(&signature)
    .bind(pack.key_id.clone().unwrap_or_default())
    .bind(document)
    .bind(STATE_PROPOSED)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(Installed {
        id,
        pack_id: pack.id.clone(),
        name: pack.name.clone(),
        version: pack.version.clone(),
        source: source.to_owned(),
        sha256: sha256.to_owned(),
        signature,
        key_id: pack.key_id.clone().unwrap_or_default(),
        state: STATE_PROPOSED.to_owned(),
        enabled: false,
        installed_at: now,
        approved_by: None,
        approved_at: None,
    })
}

/// Lists every installed pack, by identifier and version.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool) -> Result<Vec<Installed>> {
    let rows = sqlx::query(
        "SELECT id, pack_id, name, version, source, sha256, signature, key_id, state, enabled, \
         installed_at, approved_by, approved_at FROM domain_packs ORDER BY pack_id, version",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(row_to_installed).collect())
}

/// Returns one installed pack by row identifier.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn get(pool: &AnyPool, id: &str) -> Result<Option<Installed>> {
    let row = sqlx::query(
        "SELECT id, pack_id, name, version, source, sha256, signature, key_id, state, enabled, \
         installed_at, approved_by, approved_at FROM domain_packs WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(row_to_installed))
}

/// Returns the document of one installed pack, so a caller can read its templates.
///
/// The document is what was verified, and it is re-parsed by the caller: a row that was hand-edited
/// would fail the hash check, and the parser is the same one an install used.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when there is no such row, and [`AerieError::Storage`] when the
/// query fails.
pub async fn document(pool: &AnyPool, id: &str) -> Result<Pack> {
    let text: Option<String> =
        sqlx::query_scalar("SELECT document FROM domain_packs WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    let Some(text) = text else {
        return Err(AerieError::NotFound(format!("the pack row {id}")));
    };
    Pack::parse(&text)
}

/// Approves one pack: this is the person's act, and the only way a pack can ever be enabled.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when there is no such row, [`AerieError::Invalid`] when it is
/// already approved, and [`AerieError::Storage`] when the row cannot be written.
pub async fn approve(pool: &AnyPool, id: &str, by: &str) -> Result<Installed> {
    if by.trim().is_empty() {
        return Err(AerieError::Invalid(
            "an approval names the person who gave it".to_owned(),
        ));
    }
    let now = aerie_core::now_unix();
    let changed = sqlx::query(
        "UPDATE domain_packs SET state = $1, approved_by = $2, approved_at = $3 \
         WHERE id = $4 AND state = $5",
    )
    .bind(STATE_APPROVED)
    .bind(by.trim())
    .bind(now)
    .bind(id)
    .bind(STATE_PROPOSED)
    .execute(pool)
    .await?
    .rows_affected();
    if changed == 0 {
        let Some(row) = get(pool, id).await? else {
            return Err(AerieError::NotFound(format!("the pack row {id}")));
        };
        return Err(AerieError::Invalid(format!(
            "the pack {} {} is already {}; approving it again changes nothing",
            row.pack_id, row.version, row.state
        )));
    }
    get(pool, id)
        .await?
        .ok_or_else(|| AerieError::Storage(format!("the pack row {id} vanished")))
}

/// Turns one approved pack on or off.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the pack is not approved — nothing takes effect before
/// a person approves it — [`AerieError::NotFound`] when there is no such row, and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn set_enabled(pool: &AnyPool, id: &str, enabled: bool) -> Result<Installed> {
    let Some(row) = get(pool, id).await? else {
        return Err(AerieError::NotFound(format!("the pack row {id}")));
    };
    if row.state != STATE_APPROVED {
        return Err(AerieError::PolicyDenied(format!(
            "the pack {} {} is {}, and a pack proposes a configuration until a person approves \
             it; nothing it says takes effect before then",
            row.pack_id, row.version, row.state
        )));
    }
    sqlx::query("UPDATE domain_packs SET enabled = $1 WHERE id = $2")
        .bind(i64::from(enabled))
        .bind(id)
        .execute(pool)
        .await?;
    get(pool, id)
        .await?
        .ok_or_else(|| AerieError::Storage(format!("the pack row {id} vanished")))
}

/// Removes one installed pack. Returns true when a row was removed.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the delete fails.
pub async fn remove(pool: &AnyPool, id: &str) -> Result<bool> {
    let changed = sqlx::query("DELETE FROM domain_packs WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?
        .rows_affected();
    Ok(changed == 1)
}

/// Returns the packs that are on: approved, enabled, and nothing else.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read or a document cannot be parsed.
pub async fn enabled(pool: &AnyPool) -> Result<Vec<Pack>> {
    let texts: Vec<String> = sqlx::query_scalar(
        "SELECT document FROM domain_packs \
         WHERE state = 'approved' AND enabled = 1 ORDER BY pack_id, version",
    )
    .fetch_all(pool)
    .await?;
    let mut packs = Vec::with_capacity(texts.len());
    for text in texts {
        packs.push(Pack::parse(&text)?);
    }
    Ok(packs)
}

/// Returns the template for a task type a task declares, looked up across every enabled pack.
///
/// This is §7.19's fourth rule as code: more than one pack can be on, a task says what type it is,
/// and what it gets back is a **template with an evidence rule** — not a capability, not a policy,
/// and not a tool. When two packs supply the same type the first by pack identifier answers, and
/// that is said here rather than being an accident of row order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read or a document cannot be parsed.
pub async fn task_template(pool: &AnyPool, task_type: &str) -> Result<Option<TaskType>> {
    for pack in enabled(pool).await? {
        if let Some(found) = pack.task_type(task_type) {
            return Ok(Some(found.clone()));
        }
    }
    Ok(None)
}

/// Turns one row into a value.
fn row_to_installed(row: &sqlx::any::AnyRow) -> Installed {
    Installed {
        id: row.try_get("id").unwrap_or_default(),
        pack_id: row.try_get("pack_id").unwrap_or_default(),
        name: row.try_get("name").unwrap_or_default(),
        version: row.try_get("version").unwrap_or_default(),
        source: row.try_get("source").unwrap_or_default(),
        sha256: row.try_get("sha256").unwrap_or_default(),
        signature: row.try_get("signature").unwrap_or_default(),
        key_id: row.try_get("key_id").unwrap_or_default(),
        state: row.try_get("state").unwrap_or_default(),
        enabled: row.try_get::<i64, _>("enabled").unwrap_or(0) != 0,
        installed_at: row.try_get("installed_at").unwrap_or_default(),
        approved_by: row.try_get("approved_by").ok().flatten(),
        approved_at: row.try_get("approved_at").ok().flatten(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn pool() -> AnyPool {
        Store::open_memory().await.unwrap().pool().clone()
    }

    fn document(id: &str, version: &str) -> String {
        format!(
            r#"{{
                "id": "{id}",
                "name": "A pack",
                "version": "{version}",
                "task_types": [
                    {{"id": "change", "title": "Change", "evidence": ["a diff", "a test run"]}}
                ],
                "connector_presets": [{{"name": "tracker", "host": "tracker.example"}}],
                "example_routines": [{{"name": "daily", "instructions": "look"}}]
            }}"#
        )
    }

    #[test]
    fn a_pack_that_names_a_capability_a_risk_class_or_a_policy_is_refused_by_name() {
        for key in ["capabilities", "risk", "policy"] {
            let text =
                format!(r#"{{"id": "x", "name": "X", "version": "1.0.0", "{key}": ["anything"]}}"#);
            let error = Pack::parse(&text).unwrap_err();
            assert!(
                matches!(error, AerieError::PolicyDenied(_)),
                "{key}: {error:?}"
            );
            assert!(
                error.message().contains(key),
                "the refusal names the field: {}",
                error.message()
            );
        }
    }

    #[test]
    fn a_pack_cannot_switch_on_its_own_preset_or_routine() {
        let mut pack = Pack::parse(&document("generic", "1.0.0")).unwrap();
        assert!(
            !pack.connector_presets[0].enabled,
            "a preset is off when the pack says nothing"
        );
        assert!(!pack.example_routines[0].enabled);

        pack.connector_presets[0].enabled = true;
        let error = pack.check().unwrap_err();
        assert!(matches!(error, AerieError::PolicyDenied(_)), "{error:?}");
        assert!(error.message().contains("proposes"), "{}", error.message());

        pack.connector_presets[0].enabled = false;
        pack.example_routines[0].enabled = true;
        let error = pack.check().unwrap_err();
        assert!(matches!(error, AerieError::PolicyDenied(_)), "{error:?}");
    }

    #[test]
    fn an_unknown_field_is_refused_rather_than_ignored() {
        let text = r#"{"id": "x", "name": "X", "version": "1.0.0", "tools": ["run"]}"#;
        assert!(Pack::parse(text).is_err());
    }

    #[test]
    fn a_version_is_exact_and_a_sandbox_profile_names_a_real_network() {
        assert!(Pack::parse(&document("x", "1.0")).is_err());
        assert!(Pack::parse(&document("x", "1.0.0-rc1")).is_err());
        let text = r#"{"id": "x", "name": "X", "version": "1.0.0",
                       "sandbox_profile": {"name": "bench", "network": "host"}}"#;
        let error = Pack::parse(text).unwrap_err();
        assert!(error.message().contains("allowlist"), "{}", error.message());
    }

    #[test]
    fn the_hash_covers_the_document_and_not_the_signature() {
        let mut pack = Pack::parse(&document("generic", "1.0.0")).unwrap();
        let before = pack.content_hash().unwrap();
        pack.signature = Some("ab".repeat(64));
        pack.key_id = Some("k1".to_owned());
        assert_eq!(pack.content_hash().unwrap(), before);
        pack.task_types[0].title = "Something else".to_owned();
        assert_ne!(pack.content_hash().unwrap(), before);
    }

    #[tokio::test]
    async fn installing_proposes_and_only_a_person_can_approve_and_enable() {
        let pool = pool().await;
        let text = document("generic", "1.0.0");
        let pack = Pack::parse(&text).unwrap();
        let sha = pack.content_hash().unwrap();
        let row = install(&pool, &pack, SOURCE_BUILT_IN, &sha, &text)
            .await
            .unwrap();
        assert_eq!(row.state, STATE_PROPOSED);
        assert!(!row.enabled, "an installed pack is not on");

        // Enabling before approval is refused, and the sentence says why.
        let error = set_enabled(&pool, &row.id, true).await.unwrap_err();
        assert!(matches!(error, AerieError::PolicyDenied(_)), "{error:?}");
        assert!(error.message().contains("approves"), "{}", error.message());

        // The database refuses the same thing, so a bug in a later function cannot do it either.
        let bypass = sqlx::query("UPDATE domain_packs SET enabled = 1 WHERE id = $1")
            .bind(&row.id)
            .execute(&pool)
            .await;
        assert!(
            bypass.is_err(),
            "the CHECK refuses an enabled unapproved pack"
        );

        let approved = approve(&pool, &row.id, "owner").await.unwrap();
        assert_eq!(approved.state, STATE_APPROVED);
        assert_eq!(approved.approved_by.as_deref(), Some("owner"));
        let on = set_enabled(&pool, &row.id, true).await.unwrap();
        assert!(on.enabled);
        assert_eq!(enabled(&pool).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_second_install_of_one_version_is_refused_and_another_version_is_a_new_row() {
        let pool = pool().await;
        let text = document("generic", "1.0.0");
        let pack = Pack::parse(&text).unwrap();
        let sha = pack.content_hash().unwrap();
        install(&pool, &pack, SOURCE_BUILT_IN, &sha, &text)
            .await
            .unwrap();
        let error = install(&pool, &pack, SOURCE_BUILT_IN, &sha, &text)
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)), "{error:?}");
        assert!(
            error.message().contains("already installed"),
            "{}",
            error.message()
        );
        assert_eq!(list(&pool).await.unwrap().len(), 1);

        let text = document("generic", "1.0.1");
        let pack = Pack::parse(&text).unwrap();
        let sha = pack.content_hash().unwrap();
        install(&pool, &pack, SOURCE_BUILT_IN, &sha, &text)
            .await
            .unwrap();
        assert_eq!(
            list(&pool).await.unwrap().len(),
            2,
            "a new version is a new row"
        );
    }

    #[tokio::test]
    async fn a_pack_from_a_file_with_no_signature_is_refused_at_the_row() {
        let pool = pool().await;
        let text = document("generic", "1.0.0");
        let pack = Pack::parse(&text).unwrap();
        let sha = pack.content_hash().unwrap();
        let error = install(&pool, &pack, SOURCE_FILE, &sha, &text)
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Integrity(_)), "{error:?}");
        assert!(error.message().contains("signed"), "{}", error.message());
    }

    #[tokio::test]
    async fn two_packs_run_at_once_and_a_task_s_type_resolves_to_one_template() {
        let pool = pool().await;
        let left = document("generic", "1.0.0");
        let right = r#"{"id": "lab", "name": "Lab", "version": "1.0.0",
                        "task_types": [{"id": "measure", "title": "Measure",
                                        "evidence": ["a reading", "an instrument log"]}]}"#
            .to_owned();
        for (text, id) in [(&left, "generic"), (&right, "lab")] {
            let pack = Pack::parse(text).unwrap();
            let sha = pack.content_hash().unwrap();
            let row = install(&pool, &pack, SOURCE_BUILT_IN, &sha, text)
                .await
                .unwrap();
            approve(&pool, &row.id, "owner").await.unwrap();
            set_enabled(&pool, &row.id, true).await.unwrap();
            assert_eq!(row.pack_id, id);
        }
        assert_eq!(enabled(&pool).await.unwrap().len(), 2, "two packs are on");

        let change = task_template(&pool, "change").await.unwrap().unwrap();
        assert_eq!(
            change.evidence,
            vec!["a diff".to_owned(), "a test run".to_owned()]
        );
        let measure = task_template(&pool, "measure").await.unwrap().unwrap();
        assert_eq!(measure.title, "Measure");
        assert!(
            task_template(&pool, "nobody-declares-this")
                .await
                .unwrap()
                .is_none()
        );

        // Only enabled packs answer: switching one off takes its templates away.
        let row = list(&pool).await.unwrap().into_iter().next().unwrap();
        set_enabled(&pool, &row.id, false).await.unwrap();
        assert!(task_template(&pool, "change").await.unwrap().is_none());
        assert!(task_template(&pool, "measure").await.unwrap().is_some());
    }
}
