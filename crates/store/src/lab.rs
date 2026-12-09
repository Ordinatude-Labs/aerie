//! The lab: resources, the reservation on an exclusive one, and evidence with provenance.
//!
//! §7.15 inventories lab resources — build servers, test VMs, appliances, network units, shared
//! directories — and gives each one labels, an owner, an access path, a snapshot baseline, a config
//! hash, and a status. This module is that row, the validation of every field, and the lock.
//!
//! # The lock is a lease, not a second table
//!
//! "Exclusive resources use a lock with a TTL and an owner." A TTL with an owner is the row
//! `leases` (migration `0037`) already is: [`crate::leases::acquire`] takes a lease that has expired
//! or is the caller's own, in one statement, and [`crate::leases::holder`] reports who holds it and
//! until when. A `lab_locks` table would be a second way to hold work back, and the second one is the
//! one a caller forgets. So a resource's lock is the lease [`lease_name`] names, and nothing here
//! stores a second copy of "who has it".
//!
//! **The difference from a fleet hold is real, and it is in the ending.** `fleet::hold` is an
//! operator's stop: no end, no owner, and an emergency stop cancels the jobs already running. A lab
//! lock is a booking: it ends by itself, it names the person who made it, and it cancels nothing —
//! a job that is already running is not stopped by somebody else's later reservation. The two meet
//! in one place, the gate that refuses a job ([`crate::lab`]'s caller in `crates/hub/src/tasks.rs`),
//! so there is one answer to "why was this refused" and not two.
//!
//! **A lock that outlived its holder is visible as stale.** [`LockState`] has a `Stale` arm that the
//! window, the command line, and the status command draw with the holder and the time it ended. It
//! is not honoured: work is refused only by a `Held` lock. A stale lock is not silently treated as
//! free either — it stays in the answer until somebody releases it, because a lock that vanished
//! would take the question "did that run finish?" with it.
//!
//! # What this module refuses to pretend
//!
//! There is no hypervisor here. [`NewResource::snapshot_baseline`] is a **recorded value** — a commit
//! id, an image digest, a hash a person typed — and nothing restores it. No function in this module
//! deletes a VM, a snapshot, or a file. §7.15 puts snapshot and restore at R3, and a tool that does
//! either is not in this build; [`crate::lab`]'s guide says so in the product's own words.
//!
//! A [`Snapshot`] is a **record** of one of those values, not a VM image: a label, a hash, the
//! operator, and the time. [`restore_snapshot`] marks one record as the current baseline and clears
//! the mark on the others, and writes that hash into `lab_resources.snapshot_baseline`; it calls no
//! hypervisor and restores nothing. The word "restore" names the decision a person recorded, and
//! [`Snapshot::baseline_at`] is when they recorded it.
//!
//! # The binding to work
//!
//! The dispatcher's rule (`crates/hub/src/dispatch.rs`) is not this module's to change: a target is
//! a **connected machine**. So a resource that is a machine carries the identifier of the machine row
//! it is (`machine_id`), and [`refusal_for_machine`] is asked in the same gate the fleet hold is
//! asked in. A network unit or a shared directory is not a machine, and it cannot carry a
//! `machine_id`; a lock on one is a reservation that refuses no job, and [`Lock::enforced`] says so
//! in the answer rather than leaving a person to assume otherwise.
//!
//! # The gateway, and why there is no adapter
//!
//! §7.15 wants a lab network reached "through the agent on a gateway machine". That is the existing
//! agent boundary: an enrolled machine, a job, and the gate. This module adds no second path. It also
//! adds **no gateway adapter**, because a safe adapter needs one of two things this build does not
//! have: a hypervisor whose API says what a snapshot, restore, or delete is, or a declared protocol
//! that names the result of each call. A command runner with an address and a credential would be a
//! host-write surface wearing the word "adapter", so there is none.
//!
//! Every resource therefore answers [`GatewayStatus::none`], with the sentence
//! [`NO_GATEWAY_ADAPTER`]. [`gateway_status`] reads that answer, and [`refuse_gateway_operation`]
//! is what a surface calls when somebody asks it to take, restore, or delete through a gateway. It
//! refuses and changes nothing. The recording operations stay what they are: `lab snapshot` writes a
//! record, and `lab restore --label` moves a baseline pointer.

use std::collections::BTreeSet;

use aerie_core::{AerieError, Result, now_unix};
use serde_json::json;
use sqlx::{AnyPool, Row as _};

/// The columns a [`Resource`] is built from.
///
/// Every query that reads a resource names them through this constant, so a column added to one
/// reader is added to all of them.
pub const COLUMNS: &str = "id, kind, name, labels, owner, access_path, snapshot_baseline, \
     config_hash, status, machine_id, secret_ref, created_at, updated_at";

/// The columns a [`Snapshot`] is built from.
pub const SNAPSHOT_COLUMNS: &str =
    "id, resource_id, label, hash, operator, recorded_at, baseline_at";

/// The kinds of resource §7.15 names, in the order it names them.
pub const KINDS: [&str; 5] = [
    "build_server",
    "test_vm",
    "appliance",
    "network_unit",
    "shared_directory",
];

/// The kinds that are a **machine**: a resource the dispatcher can be asked about.
///
/// A `machine_id` on any other kind is refused, because the dispatcher chooses a machine and a lock
/// on something else cannot refuse the work it exists to refuse.
pub const MACHINE_KINDS: [&str; 3] = ["build_server", "test_vm", "appliance"];

/// The states a resource is in. Readiness, not use: who has it is the lease.
pub const STATUSES: [&str; 3] = ["ready", "maintenance", "retired"];

/// The adapter kind a resource has when no gateway adapter is configured.
pub const GATEWAY_NONE: &str = "none";

/// The sentence every surface uses when a gateway operation has no adapter to call.
pub const NO_GATEWAY_ADAPTER: &str = "no gateway adapter configured";

/// The operations that would need a gateway adapter.
///
/// They are named here once so the command line, the route, and the tests refuse the same three
/// things. None of them is implemented by this build.
pub const GATEWAY_OPERATIONS: [&str; 3] = ["snapshot", "restore", "delete"];

/// The longest name a resource may have.
pub const MAX_NAME: usize = 64;

/// The longest access path a resource may have.
pub const MAX_ACCESS_PATH: usize = 256;

/// The most labels one resource may carry.
pub const MAX_LABELS: usize = 8;

/// The longest label.
pub const MAX_LABEL: usize = 32;

/// The lock a person gets when they do not say how long.
pub const DEFAULT_TTL_SECS: i64 = 60 * 60;

/// The longest a lock may run. A week is a booking; a year is a second hold.
pub const MAX_TTL_SECS: i64 = 7 * 24 * 60 * 60;

/// The prefix of the lease that is a resource's lock.
const LEASE_PREFIX: &str = "lab:";

/// One lab resource.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Resource {
    /// The identifier, which no command asks for; [`name`](Self::name) is the handle.
    pub id: String,
    /// One of [`KINDS`].
    pub kind: String,
    /// The handle a person types.
    pub name: String,
    /// Comma-separated, normalised, sorted labels.
    pub labels: String,
    /// The person answerable for it.
    pub owner: String,
    /// How to reach it. Never a credential.
    pub access_path: String,
    /// The starting point a person wrote down. Nothing restores it.
    pub snapshot_baseline: String,
    /// The hash a person typed, or empty.
    pub config_hash: String,
    /// One of [`STATUSES`].
    pub status: String,
    /// The enrolled machine this resource is, or empty.
    pub machine_id: String,
    /// The **name** of a vault entry, or empty.
    pub secret_ref: String,
    /// When it was inventoried, in Unix seconds.
    pub created_at: i64,
    /// When a field last changed.
    pub updated_at: i64,
}

impl Resource {
    /// Whether a lock on this resource can refuse a dispatched job.
    #[must_use]
    pub fn enforceable(&self) -> bool {
        !self.machine_id.trim().is_empty() && MACHINE_KINDS.contains(&self.kind.as_str())
    }

    /// The state of this resource's gateway adapter.
    ///
    /// A resource row carries no adapter and no credential, so the honest answer is always
    /// [`GatewayStatus::none`]. The method exists so a surface asks one question rather than
    /// assuming what a missing field means.
    #[must_use]
    pub fn gateway(&self) -> GatewayStatus {
        GatewayStatus::none()
    }
}

/// Whether one resource has a gateway adapter that can act on its machine.
///
/// There are no executable adapter kinds in this build: [`adapter`](Self::adapter) is always
/// [`GATEWAY_NONE`] and [`configured`](Self::configured) is always false. The fields are stable so a
/// surface can draw the answer today and the same answer tomorrow, when a declared adapter protocol
/// exists.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GatewayStatus {
    /// The adapter kind, or [`GATEWAY_NONE`].
    pub adapter: &'static str,
    /// Whether an adapter is configured. False in this build.
    pub configured: bool,
    /// The sentence a person reads, always [`NO_GATEWAY_ADAPTER`].
    pub detail: &'static str,
}

impl GatewayStatus {
    /// The status of a resource with no gateway adapter.
    #[must_use]
    pub fn none() -> Self {
        Self {
            adapter: GATEWAY_NONE,
            configured: false,
            detail: NO_GATEWAY_ADAPTER,
        }
    }
}

impl Default for GatewayStatus {
    fn default() -> Self {
        Self::none()
    }
}

/// The state of one resource's lock, as a reader of the inventory sees it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LockState {
    /// Nobody holds it.
    Unlocked,
    /// Held by somebody, and the end has not passed.
    Held {
        /// Who took it.
        owner: String,
        /// When it ends, in Unix seconds.
        until: i64,
    },
    /// The end has passed. Visible, and not honoured.
    Stale {
        /// Who took it, and did not release it.
        owner: String,
        /// When it ended, in Unix seconds.
        ended: i64,
    },
}

impl LockState {
    /// Whether this state refuses work.
    #[must_use]
    pub fn is_live(&self) -> bool {
        matches!(self, Self::Held { .. })
    }

    /// The stored word a reader sees.
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Unlocked => "unlocked",
            Self::Held { .. } => "held",
            Self::Stale { .. } => "stale",
        }
    }

    /// Who holds it, or who left it, when there is somebody to name.
    #[must_use]
    pub fn owner(&self) -> &str {
        match self {
            Self::Unlocked => "",
            Self::Held { owner, .. } | Self::Stale { owner, .. } => owner,
        }
    }
}

/// One lock, after it was taken.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Lock {
    /// The resource's identifier.
    pub resource: String,
    /// The resource's handle.
    pub name: String,
    /// Who holds it.
    pub owner: String,
    /// When it ends, in Unix seconds.
    pub until: i64,
    /// Whether the dispatcher refuses a job for this resource's machine while it is held.
    pub enforced: bool,
}

/// The fields of a new resource.
#[derive(Clone, Debug, Default)]
pub struct NewResource<'a> {
    /// One of [`KINDS`].
    pub kind: &'a str,
    /// The handle, unique across the lab.
    pub name: &'a str,
    /// Comma-separated labels, normalised on write.
    pub labels: &'a str,
    /// The person answerable for it.
    pub owner: &'a str,
    /// How to reach it, in the words an operator uses.
    pub access_path: &'a str,
    /// A value a person typed. Nothing restores it.
    pub snapshot_baseline: &'a str,
    /// A hash a person typed, or empty.
    pub config_hash: &'a str,
    /// One of [`STATUSES`], or empty for `ready`.
    pub status: &'a str,
    /// The enrolled machine this resource is, or empty.
    pub machine_id: &'a str,
    /// The **name** of a vault entry, or empty.
    pub secret_ref: &'a str,
}

/// A lock that refuses a job, as the gate reports it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Refusal {
    /// The resource's handle.
    pub resource: String,
    /// The resource's identifier.
    pub id: String,
    /// Who holds it.
    pub owner: String,
    /// When it ends.
    pub until: i64,
}

/// The fields of one piece of test evidence.
#[derive(Clone, Debug, Default)]
pub struct NewEvidence<'a> {
    /// The resource's handle or identifier.
    pub resource: &'a str,
    /// The machine the command ran on.
    pub machine: &'a str,
    /// The command, verbatim.
    pub command: &'a str,
    /// Who ran it.
    pub operator: &'a str,
    /// The path of the verified artefact that holds the output.
    pub artefact_path: &'a str,
}

/// One piece of test evidence with its provenance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Evidence {
    /// The identifier.
    pub id: String,
    /// The resource it was taken on.
    pub resource: String,
    /// The machine the command ran on.
    pub machine: String,
    /// The command, verbatim.
    pub command: String,
    /// Who ran it.
    pub operator: String,
    /// The verified artefact that holds the output.
    pub artefact_path: String,
    /// When it was recorded, in Unix seconds.
    pub recorded_at: i64,
}

/// The fields of a snapshot a person recorded.
#[derive(Clone, Debug, Default)]
pub struct NewSnapshot<'a> {
    /// The resource's handle or identifier.
    pub resource: &'a str,
    /// The name a person uses for this record.
    pub label: &'a str,
    /// The hash of what they say was there.
    pub hash: &'a str,
    /// Who recorded it.
    pub operator: &'a str,
}

/// One recorded snapshot: a value a person wrote down, not a VM image.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    /// The identifier.
    pub id: String,
    /// The resource it belongs to.
    pub resource: String,
    /// The name a person uses for it.
    pub label: String,
    /// The recorded hash.
    pub hash: String,
    /// Who recorded it.
    pub operator: String,
    /// When it was recorded, in Unix seconds.
    pub recorded_at: i64,
    /// When it was marked the current baseline, in Unix seconds, or 0.
    pub baseline_at: i64,
}

impl Snapshot {
    /// Whether this record is the resource's current baseline.
    #[must_use]
    pub fn is_baseline(&self) -> bool {
        self.baseline_at > 0
    }
}

/// Returns the name of the lease that is one resource's lock.
///
/// The name is one function so the lock is taken, read, and released under the same string. A second
/// spelling would be a lock nobody could see.
#[must_use]
pub fn lease_name(id: &str) -> String {
    format!("{LEASE_PREFIX}{}", id.trim())
}

/// Returns the canonical spelling of a kind, or an error naming the ones that exist.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a kind the lab does not have.
pub fn parse_kind(kind: &str) -> Result<&'static str> {
    let normalised = kind.trim().to_ascii_lowercase();
    KINDS
        .iter()
        .find(|known| **known == normalised)
        .copied()
        .ok_or_else(|| {
            AerieError::Invalid(format!(
                "{kind:?} is not a lab resource kind; the kinds are {}",
                KINDS.join(", ")
            ))
        })
}

/// Returns the canonical spelling of a status, or an error naming the ones that exist.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a status the lab does not have.
pub fn parse_status(status: &str) -> Result<&'static str> {
    let normalised = status.trim().to_ascii_lowercase();
    if normalised.is_empty() {
        return Ok("ready");
    }
    STATUSES
        .iter()
        .find(|known| **known == normalised)
        .copied()
        .ok_or_else(|| {
            AerieError::Invalid(format!(
                "{status:?} is not a lab resource status; the statuses are {}",
                STATUSES.join(", ")
            ))
        })
}

/// Checks a resource name.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty name, one longer than [`MAX_NAME`], or one holding a
/// control character.
pub fn validate_name(name: &str) -> Result<()> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AerieError::Invalid(
            "a lab resource needs a name, because every other command names it".to_owned(),
        ));
    }
    if name.chars().count() > MAX_NAME {
        return Err(AerieError::Invalid(format!(
            "a lab resource name is at most {MAX_NAME} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(AerieError::Invalid(
            "a lab resource name holds a control character".to_owned(),
        ));
    }
    Ok(())
}

/// Normalises a comma-separated label list: trimmed, lowercased, de-duplicated, sorted.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for more than [`MAX_LABELS`] labels, a label longer than
/// [`MAX_LABEL`], or one that is not a word a person can search for.
pub fn normalise_labels(labels: &str) -> Result<String> {
    let mut unique = BTreeSet::new();
    for label in labels.split(',') {
        let label = label.trim().to_ascii_lowercase();
        if label.is_empty() {
            continue;
        }
        if label.chars().count() > MAX_LABEL {
            return Err(AerieError::Invalid(format!(
                "the label {label:?} is longer than {MAX_LABEL} characters"
            )));
        }
        if !label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(AerieError::Invalid(format!(
                "the label {label:?} holds a character that is not a letter, a digit, `-`, `_`, or `.`"
            )));
        }
        if let Some(reason) = looks_like_secret(&label) {
            return Err(AerieError::Invalid(format!(
                "the label {label:?} looks like a credential ({reason}); a label is a word, and a \
                 secret belongs in the vault"
            )));
        }
        unique.insert(label);
    }
    if unique.len() > MAX_LABELS {
        return Err(AerieError::Invalid(format!(
            "a lab resource carries at most {MAX_LABELS} labels; this one names {}",
            unique.len()
        )));
    }
    Ok(unique.into_iter().collect::<Vec<_>>().join(","))
}

/// Normalises a snapshot label: one word, trimmed, lowercased.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty label, one longer than [`MAX_LABEL`], one with a
/// character a label cannot carry, or one that looks like a credential.
pub fn normalise_snapshot_label(label: &str) -> Result<String> {
    let label = label.trim();
    if label.is_empty() {
        return Err(AerieError::Invalid(
            "a snapshot needs a label, because it is how a person names the record to restore"
                .to_owned(),
        ));
    }
    let normalised = normalise_labels(label)?;
    if normalised.contains(',') {
        return Err(AerieError::Invalid(
            "a snapshot has one label, not a list; a comma is not part of a snapshot label"
                .to_owned(),
        ));
    }
    Ok(normalised)
}

/// Returns why a value looks like a credential, or `None` when it does not.
///
/// §7.15: "Do not store lab credentials in chat or workspace files." A resource row is a workspace
/// file's neighbour — the window draws it — so the fields that hold a path, a label, a baseline, or
/// a reference refuse a value that looks like a secret. This is a **shape** test and not a proof: a
/// secret is not recognised by its meaning, only by the forms a person types. It is the reason a row
/// cannot quietly carry one, and the vault is where the value goes.
#[must_use]
pub fn looks_like_secret(value: &str) -> Option<&'static str> {
    const MARKERS: [&str; 9] = [
        "password=",
        "passwd=",
        "pwd=",
        "token=",
        "secret=",
        "api_key=",
        "apikey=",
        "authorization:",
        "private key",
    ];
    let lower = value.to_ascii_lowercase();
    if let Some(marker) = MARKERS.iter().find(|marker| lower.contains(**marker)) {
        return Some(match *marker {
            "private key" => "it says it is a private key",
            _ => "it holds a `name=value` credential",
        });
    }
    if value.contains("-----BEGIN") {
        return Some("it is a PEM block");
    }
    // `scheme://user:pass@host` is the shape of a credential embedded in a URL.
    if let Some((_, rest)) = value.split_once("://")
        && let Some((authority, _)) = rest.split_once('@')
        && authority.contains(':')
    {
        return Some("it embeds a password in a URL");
    }
    const PREFIXES: [&str; 10] = [
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "sk-",
        "sk_live_",
        "xoxb-",
        "xoxp-",
        "akia",
    ];
    if let Some(prefix) = PREFIXES.iter().find(|prefix| lower.starts_with(**prefix)) {
        return Some(match *prefix {
            "akia" => "it starts with an access-key identifier",
            _ => "it starts with a credential prefix",
        });
    }
    if value.split_whitespace().any(opaque_token) {
        return Some("it is a long opaque token");
    }
    None
}

/// Whether one word has the shape of a generated secret and not of a name or a path.
fn opaque_token(word: &str) -> bool {
    const MIN: usize = 32;
    word.chars().count() >= MIN
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_' | '-' | '.'))
        && word.chars().any(|c| c.is_ascii_digit())
        && word.chars().any(|c| c.is_ascii_uppercase())
        && word.chars().any(|c| c.is_ascii_lowercase())
}

/// Checks a secret reference: the **name** of a vault entry, and never a value.
///
/// A name is letters, digits, `-`, `_`, `.`, and `/` — the shapes a vault entry's name takes. That
/// grammar has no `=`, no `:`, no space, and no `+`, so an encoded value, a URL with a password, and
/// a `name=value` pair are refused before [`looks_like_secret`] is asked at all.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a value the grammar refuses, or one that looks like a secret
/// anyway.
pub fn validate_secret_ref(reference: &str) -> Result<()> {
    let reference = reference.trim();
    if reference.is_empty() {
        return Ok(());
    }
    if reference.chars().count() > MAX_NAME {
        return Err(AerieError::Invalid(format!(
            "a secret reference is the name of a vault entry and is at most {MAX_NAME} characters"
        )));
    }
    if !reference
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':'))
    {
        return Err(AerieError::Invalid(
            "a secret reference is the name of a vault entry: letters, digits, `-`, `_`, `.`, `/`, \
             and `:`. It is not the value."
                .to_owned(),
        ));
    }
    if let Some(reason) = looks_like_secret(reference) {
        return Err(AerieError::Invalid(format!(
            "a secret reference looks like the secret itself ({reason}); a resource holds the name \
             of a vault entry and never the value"
        )));
    }
    Ok(())
}

/// Checks a config hash: a hash a person typed, or empty.
///
/// The grammar is the exemption from [`looks_like_secret`]: a real SHA-256 is a long opaque token and
/// would be refused as one. A hash is `sha256:` or `sha1:` followed by hex, a bare hex string, or a
/// `git:` commit id. Anything else — including a password — is refused, so the exemption cannot be
/// used to carry a secret.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a value that is not one of those shapes.
pub fn validate_config_hash(hash: &str) -> Result<()> {
    let hash = hash.trim();
    if hash.is_empty() {
        return Ok(());
    }
    let body = hash
        .strip_prefix("sha256:")
        .or_else(|| hash.strip_prefix("sha1:"))
        .or_else(|| hash.strip_prefix("git:"))
        .unwrap_or(hash);
    let hex = body.chars().all(|c| c.is_ascii_hexdigit())
        && (body.chars().count() == 40 || body.chars().count() == 64 || body.chars().count() == 7);
    if hex {
        return Ok(());
    }
    Err(AerieError::Invalid(
        "a config hash is `sha256:<hex>`, `sha1:<hex>`, `git:<commit>`, or a bare hex hash of 7, \
         40, or 64 characters; it is a value a person typed, and a secret is not one"
            .to_owned(),
    ))
}

/// Checks one free-text field: present when it must be, and not a credential.
fn validate_text(value: &str, field: &str, must: bool) -> Result<()> {
    let value = value.trim();
    if must && value.is_empty() {
        return Err(AerieError::Invalid(format!("a lab resource needs {field}")));
    }
    if value.chars().any(char::is_control) {
        return Err(AerieError::Invalid(format!(
            "the {field} holds a control character"
        )));
    }
    if let Some(reason) = looks_like_secret(value) {
        return Err(AerieError::Invalid(format!(
            "the {field} looks like a credential ({reason}); store the value in the vault and name \
             it with --secret"
        )));
    }
    Ok(())
}

/// Adds one resource and returns its identifier.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a field that does not validate, including a `machine_id` on a
/// kind that is not a machine; [`AerieError::NotFound`] for a `machine_id` that names no machine
/// row; and [`AerieError::Invalid`] for a name the lab already has.
pub async fn add(pool: &AnyPool, new: &NewResource<'_>) -> Result<String> {
    let kind = parse_kind(new.kind)?;
    validate_name(new.name)?;
    let status = parse_status(new.status)?;
    let labels = normalise_labels(new.labels)?;
    validate_text(new.owner, "owner", true)?;
    validate_text(new.access_path, "access path", true)?;
    if new.access_path.trim().chars().count() > MAX_ACCESS_PATH {
        return Err(AerieError::Invalid(format!(
            "an access path is at most {MAX_ACCESS_PATH} characters"
        )));
    }
    validate_text(new.snapshot_baseline, "snapshot baseline", false)?;
    validate_config_hash(new.config_hash)?;
    validate_secret_ref(new.secret_ref)?;

    let machine_id = new.machine_id.trim();
    if !machine_id.is_empty() {
        if !MACHINE_KINDS.contains(&kind) {
            return Err(AerieError::Invalid(format!(
                "a {kind} is not a machine, so it carries no machine; the dispatcher chooses a \
                 connected machine and a lock on anything else would refuse no job"
            )));
        }
        let known: Option<String> = sqlx::query_scalar("SELECT id FROM machines WHERE id = $1")
            .bind(machine_id)
            .fetch_optional(pool)
            .await?;
        if known.is_none() {
            return Err(AerieError::NotFound(format!(
                "machine {machine_id}: a lab resource names an enrolled machine, and this hub has \
                 no machine by that name; enrol it first with `aerie-hub machine`"
            )));
        }
    }

    let existing: Option<String> =
        sqlx::query_scalar("SELECT id FROM lab_resources WHERE name = $1")
            .bind(new.name.trim())
            .fetch_optional(pool)
            .await?;
    if let Some(id) = existing {
        return Err(AerieError::Invalid(format!(
            "the lab already has a resource named {}; its identifier is {id}",
            new.name.trim()
        )));
    }

    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    sqlx::query(
        "INSERT INTO lab_resources \
             (id, kind, name, labels, owner, access_path, snapshot_baseline, config_hash, status, \
              machine_id, secret_ref, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $12)",
    )
    .bind(&id)
    .bind(kind)
    .bind(new.name.trim())
    .bind(&labels)
    .bind(new.owner.trim())
    .bind(new.access_path.trim())
    .bind(new.snapshot_baseline.trim())
    .bind(new.config_hash.trim())
    .bind(status)
    .bind(machine_id)
    .bind(new.secret_ref.trim())
    .bind(now)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Returns one resource by its name or its identifier.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when neither names a resource, and [`AerieError::Storage`] when
/// the row cannot be read.
pub async fn get(pool: &AnyPool, name_or_id: &str) -> Result<Resource> {
    let handle = name_or_id.trim();
    if handle.is_empty() {
        return Err(AerieError::Invalid(
            "a lab command names a resource".to_owned(),
        ));
    }
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM lab_resources WHERE name = $1 OR id = $1"
    )))
    .bind(handle)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AerieError::NotFound(format!("lab resource {handle}")))?;
    Ok(resource_of(&row))
}

/// Returns every resource, in the order they were inventoried.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool) -> Result<Vec<Resource>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM lab_resources ORDER BY kind, name"
    )))
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(resource_of).collect())
}

/// Builds one resource from a row.
fn resource_of(row: &sqlx::any::AnyRow) -> Resource {
    Resource {
        id: row.get("id"),
        kind: row.get("kind"),
        name: row.get("name"),
        labels: row.get("labels"),
        owner: row.get("owner"),
        access_path: row.get("access_path"),
        snapshot_baseline: row.get("snapshot_baseline"),
        config_hash: row.get("config_hash"),
        status: row.get("status"),
        machine_id: row.get("machine_id"),
        secret_ref: row.get("secret_ref"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    }
}

/// Returns one resource's gateway status.
///
/// A resource that does not exist is [`AerieError::NotFound`], because "no adapter" is not the same
/// answer as "no resource". A resource that exists has no adapter in this build.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no resource has that name or identifier, and
/// [`AerieError::Storage`] when the row cannot be read.
pub async fn gateway_status(pool: &AnyPool, name_or_id: &str) -> Result<GatewayStatus> {
    let resource = get(pool, name_or_id).await?;
    Ok(resource.gateway())
}

/// Refuses a snapshot, restore, or delete that would have to go through a gateway adapter.
///
/// This is the whole implementation of the gateway half in this build. No adapter is configured,
/// no hypervisor is called, and no command is run: the caller gets a refusal naming the resource and
/// the operation, and nothing on the machine changes.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no resource has that name or identifier,
/// [`AerieError::Invalid`] when the operation is not one of [`GATEWAY_OPERATIONS`], and
/// [`AerieError::PolicyDenied`] with [`NO_GATEWAY_ADAPTER`] for every real gateway operation.
pub async fn refuse_gateway_operation(
    pool: &AnyPool,
    resource: &str,
    operation: &str,
) -> Result<()> {
    let resource = get(pool, resource).await?;
    let operation = operation.trim().to_ascii_lowercase();
    if !GATEWAY_OPERATIONS.contains(&operation.as_str()) {
        return Err(AerieError::Invalid(format!(
            "{operation:?} is not a gateway operation; the operations are {}",
            GATEWAY_OPERATIONS.join(", ")
        )));
    }
    Err(AerieError::PolicyDenied(format!(
        "{NO_GATEWAY_ADAPTER}: resource {} has no gateway adapter, because this build declares no \
         adapter protocol and has no hypervisor; {operation} was not attempted and nothing on the \
         machine changed. A snapshot record is written with `lab snapshot` without --execute, and a \
         resource leaves the inventory with `lab retire`.",
        resource.name
    )))
}

/// Returns the state of one resource's lock.
///
/// A lease whose end has passed is [`LockState::Stale`]: still in the row, still naming the person
/// who took it, and not honoured.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the lease cannot be read.
pub async fn lock_state(pool: &AnyPool, id: &str, now: i64) -> Result<LockState> {
    let Some((owner, until)) = crate::leases::holder(pool, &lease_name(id)).await? else {
        return Ok(LockState::Unlocked);
    };
    Ok(if until > now {
        LockState::Held { owner, until }
    } else {
        LockState::Stale {
            owner,
            ended: until,
        }
    })
}

/// Changes one resource's status, and returns whether a row changed.
///
/// Retiring is how a resource leaves the lab: the row stays, its evidence stays, and its lock refuses
/// nothing more. A live lock is refused first, because a resource somebody is using is not one a
/// second person can take out from under them. `ready` brings a retired or maintenance resource back.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a status the lab does not take or a live lock on retirement,
/// [`AerieError::NotFound`] when no resource has that name, and [`AerieError::Storage`] when the
/// write fails.
pub async fn set_status(pool: &AnyPool, name: &str, status: &str) -> Result<bool> {
    let status = parse_status(status)?;
    let resource = get(pool, name).await?;
    if status == "retired" && lock_state(pool, &resource.id, now_unix()).await?.is_live() {
        return Err(AerieError::Invalid(format!(
            "resource {} is locked; release the lock before retiring it",
            resource.name
        )));
    }
    let changed = sqlx::query(
        "UPDATE lab_resources SET status = $2, updated_at = $3 WHERE id = $1 AND status <> $2",
    )
    .bind(&resource.id)
    .bind(status)
    .bind(now_unix())
    .execute(pool)
    .await?
    .rows_affected();
    Ok(changed > 0)
}

/// Takes the lock on one resource, or says who has it.
///
/// A resource that is `retired` or `maintenance` is not booked. A resource that is a machine but
/// names no enrolled machine is refused, because its lock would refuse nothing — the honest answer is
/// to enrol the machine first, not to hand back a lock with no effect.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an owner or a TTL the lab does not take or a resource that is
/// not bookable, [`AerieError::Busy`] naming the holder when a live lock is already there, and
/// [`AerieError::Storage`] when the write fails.
pub async fn lock(pool: &AnyPool, name: &str, owner: &str, ttl_secs: i64) -> Result<Lock> {
    let resource = get(pool, name).await?;
    let owner = owner.trim();
    validate_text(owner, "lock owner", true)?;
    if ttl_secs < 1 {
        return Err(AerieError::Invalid(
            "a lock needs a positive lifetime in seconds; a lock with no end is a fleet hold"
                .to_owned(),
        ));
    }
    if ttl_secs > MAX_TTL_SECS {
        return Err(AerieError::Invalid(format!(
            "a lock may run for at most {} seconds (a week); a longer hold is a fleet hold",
            MAX_TTL_SECS
        )));
    }
    if resource.status != "ready" {
        return Err(AerieError::Invalid(format!(
            "resource {} is {}; it is not booked until it is ready",
            resource.name, resource.status
        )));
    }
    if MACHINE_KINDS.contains(&resource.kind.as_str()) && !resource.enforceable() {
        return Err(AerieError::Invalid(format!(
            "resource {} names no enrolled machine, so a lock on it would refuse no job; enrol the \
             machine and set --machine first, or record the reservation without a lock",
            resource.name
        )));
    }
    let now = now_unix();
    let taken =
        crate::leases::acquire(pool, &lease_name(&resource.id), owner, now, ttl_secs).await?;
    if !taken {
        let state = lock_state(pool, &resource.id, now).await?;
        let (holder, until) = match &state {
            LockState::Held { owner, until } => (owner.as_str(), *until),
            _ => ("somebody", now),
        };
        return Err(AerieError::Busy(format!(
            "resource {} is held by {holder} until {until}; it is released by that holder, or when \
             it ends",
            resource.name
        )));
    }
    let enforced = resource.enforceable();
    Ok(Lock {
        resource: resource.id,
        name: resource.name,
        owner: owner.to_owned(),
        until: now + ttl_secs,
        enforced,
    })
}

/// Releases a lock, and returns whether there was one.
///
/// A live lock is released only by the person holding it. A lock that has ended is released by
/// anyone, because its holder is gone and leaving it in the answer forever is a stale row nobody can
/// clear.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when somebody else holds a live lock, naming the holder, and
/// [`AerieError::Storage`] when the write fails.
pub async fn unlock(pool: &AnyPool, name: &str, owner: &str) -> Result<bool> {
    let resource = get(pool, name).await?;
    let owner = owner.trim();
    let now = now_unix();
    match lock_state(pool, &resource.id, now).await? {
        LockState::Unlocked => Ok(false),
        LockState::Held {
            owner: holder,
            until,
        } if holder != owner => Err(AerieError::PolicyDenied(format!(
            "resource {} is held by {holder} until {until}; only {holder} releases it before then, \
             or it ends",
            resource.name
        ))),
        _ => {
            sqlx::query("DELETE FROM leases WHERE name = $1")
                .bind(lease_name(&resource.id))
                .execute(pool)
                .await?;
            Ok(true)
        }
    }
}

/// Returns the live lock that refuses work on one machine, when there is one.
///
/// This is the whole of "no bot runs on a locked resource" where the dispatcher can act on it: a
/// resource that is this machine and a lease on it whose end has not passed. A resource that is not a
/// machine cannot be named by a dispatch and is not consulted — [`Lock::enforced`] says so when the
/// lock is taken.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn refusal_for_machine(
    pool: &AnyPool,
    machine: &str,
    now: i64,
) -> Result<Option<Refusal>> {
    let machine = machine.trim();
    if machine.is_empty() {
        return Ok(None);
    }
    let rows =
        sqlx::query("SELECT id, name FROM lab_resources WHERE machine_id = $1 ORDER BY name")
            .bind(machine)
            .fetch_all(pool)
            .await?;
    for row in &rows {
        let id: String = row.get("id");
        if let LockState::Held { owner, until } = lock_state(pool, &id, now).await? {
            return Ok(Some(Refusal {
                resource: row.get("name"),
                id,
                owner,
                until,
            }));
        }
    }
    Ok(None)
}

/// Records one piece of test evidence and returns its identifier.
///
/// The artefact is **referenced**, not copied: it must already be a row in `verified_artefacts`,
/// which `aerie-hub artefact verify` writes after computing the file's SHA-256 and checking its
/// signature. Evidence whose file this hub has not verified proves nothing, so it is refused.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty field or a command that looks like a credential,
/// [`AerieError::NotFound`] for a resource or an artefact that is not there, and
/// [`AerieError::Storage`] when the write fails.
pub async fn record_evidence(pool: &AnyPool, new: &NewEvidence<'_>) -> Result<String> {
    let resource = get(pool, new.resource).await?;
    validate_text(new.machine, "evidence machine", true)?;
    validate_text(new.command, "evidence command", true)?;
    validate_text(new.operator, "evidence operator", true)?;
    let artefact = new.artefact_path.trim();
    if artefact.is_empty() {
        return Err(AerieError::Invalid(
            "test evidence names the artefact that holds it; record the file with `aerie-hub \
             artefact verify` first"
                .to_owned(),
        ));
    }
    let verified: Option<String> =
        sqlx::query_scalar("SELECT path FROM verified_artefacts WHERE path = $1")
            .bind(artefact)
            .fetch_optional(pool)
            .await?;
    if verified.is_none() {
        return Err(AerieError::NotFound(format!(
            "artefact {artefact}: test evidence references a file this hub verified, and it has \
             no record of that one; run `aerie-hub artefact verify {artefact} --signature <file> \
             --public-key <file>` first"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO lab_evidence \
             (id, resource_id, machine, command, operator, artefact_path, recorded_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(&id)
    .bind(&resource.id)
    .bind(new.machine.trim())
    .bind(new.command.trim())
    .bind(new.operator.trim())
    .bind(artefact)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(id)
}

/// Returns one resource's evidence, newest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn evidence(pool: &AnyPool, resource: &str) -> Result<Vec<Evidence>> {
    let resource = get(pool, resource).await?;
    let rows = sqlx::query(
        "SELECT id, resource_id, machine, command, operator, artefact_path, recorded_at \
         FROM lab_evidence WHERE resource_id = $1 ORDER BY recorded_at DESC, id",
    )
    .bind(&resource.id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| Evidence {
            id: row.get("id"),
            resource: row.get("resource_id"),
            machine: row.get("machine"),
            command: row.get("command"),
            operator: row.get("operator"),
            artefact_path: row.get("artefact_path"),
            recorded_at: row.get("recorded_at"),
        })
        .collect())
}

/// Refuses a resource that cannot hold a snapshot record.
///
/// A snapshot is about a machine's state, so only a kind in [`MACHINE_KINDS`] may carry one, and a
/// resource with no access path is not reachable enough for the record to mean anything. The second
/// check is defensive: [`add`] already requires an access path, and an older row is still a row.
fn require_snapshot_target(resource: &Resource) -> Result<()> {
    if !MACHINE_KINDS.contains(&resource.kind.as_str()) {
        return Err(AerieError::Invalid(format!(
            "resource {} is a {}, not a machine; a snapshot records the state of a machine",
            resource.name, resource.kind
        )));
    }
    if resource.access_path.trim().is_empty() {
        return Err(AerieError::Invalid(format!(
            "resource {} has no access path, so a snapshot record would name nothing reachable; \
             set the access path first",
            resource.name
        )));
    }
    Ok(())
}

/// Checks a snapshot's hash: one of the shapes [`validate_config_hash`] takes, and not empty.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty value or one that is not a hash.
pub fn validate_snapshot_hash(hash: &str) -> Result<()> {
    let hash = hash.trim();
    if hash.is_empty() {
        return Err(AerieError::Invalid(
            "a snapshot records a hash of what was there; an empty hash is not a record".to_owned(),
        ));
    }
    validate_config_hash(hash)
}

/// Records one snapshot and returns its identifier.
///
/// This writes a row. It does not take a snapshot, call a hypervisor, or touch the machine named by
/// the resource's access path. The hash is the value the operator says was there.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a resource that is not a machine, a resource with no access
/// path, an empty or invalid label or hash, an operator that does not validate, or a label the
/// resource already uses; [`AerieError::NotFound`] when the resource does not exist; and
/// [`AerieError::Storage`] when the write or its audit row fails.
pub async fn record_snapshot(pool: &AnyPool, new: &NewSnapshot<'_>) -> Result<String> {
    let resource = get(pool, new.resource).await?;
    require_snapshot_target(&resource)?;
    let label = normalise_snapshot_label(new.label)?;
    validate_snapshot_hash(new.hash)?;
    validate_text(new.operator, "snapshot operator", true)?;
    let hash = new.hash.trim();

    let existing: Option<String> =
        sqlx::query_scalar("SELECT id FROM lab_snapshots WHERE resource_id = $1 AND label = $2")
            .bind(&resource.id)
            .bind(&label)
            .fetch_optional(pool)
            .await?;
    if existing.is_some() {
        return Err(AerieError::Invalid(format!(
            "resource {} already has a snapshot labelled {label}; restore it, or record this one \
             under another label",
            resource.name
        )));
    }

    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO lab_snapshots \
             (id, resource_id, label, hash, operator, recorded_at, baseline_at) \
         VALUES ($1, $2, $3, $4, $5, $6, 0)",
    )
    .bind(&id)
    .bind(&resource.id)
    .bind(&label)
    .bind(hash)
    .bind(new.operator.trim())
    .bind(now)
    .execute(&mut *tx)
    .await?;
    crate::audit::append_audit_in_transaction(
        &mut tx,
        None,
        None,
        "lab.snapshot",
        &json!({
            "resource": resource.name,
            "snapshot": id,
            "label": label,
            "hash": hash,
            "operator": new.operator.trim(),
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(id)
}

/// Returns one resource's recorded snapshots, newest first.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the resource does not exist and [`AerieError::Storage`]
/// when the rows cannot be read.
pub async fn snapshots(pool: &AnyPool, resource: &str) -> Result<Vec<Snapshot>> {
    let resource = get(pool, resource).await?;
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {SNAPSHOT_COLUMNS} FROM lab_snapshots \
         WHERE resource_id = $1 ORDER BY recorded_at DESC, id"
    )))
    .bind(&resource.id)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(snapshot_of).collect())
}

/// Marks one recorded snapshot as the resource's current baseline.
///
/// This is what "restore" means in this build: the chosen record becomes the baseline pointer, the
/// others stop being it, and `lab_resources.snapshot_baseline` is set to the chosen hash so the
/// status view shows the decision. **Nothing on the machine changes.** No hypervisor is called, no
/// VM is returned to a state, and no file is written on the resource's access path.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a resource that is not a machine, a resource with no access
/// path, an empty or invalid label, or an operator that does not validate;
/// [`AerieError::NotFound`] when the resource or the labelled snapshot does not exist;
/// and [`AerieError::Storage`] when the write or its audit row fails.
pub async fn restore_snapshot(
    pool: &AnyPool,
    resource: &str,
    label: &str,
    operator: &str,
) -> Result<Snapshot> {
    let resource = get(pool, resource).await?;
    require_snapshot_target(&resource)?;
    let label = normalise_snapshot_label(label)?;
    validate_text(operator, "snapshot operator", true)?;

    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {SNAPSHOT_COLUMNS} FROM lab_snapshots WHERE resource_id = $1 AND label = $2"
    )))
    .bind(&resource.id)
    .bind(&label)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| {
        AerieError::NotFound(format!(
            "snapshot {label} on resource {}: record it first with `aerie-hub lab snapshot {} \
             --label {label} --hash <hash>`",
            resource.name, resource.name
        ))
    })?;
    let snapshot = snapshot_of(&row);
    let now = now_unix();
    let mut tx = pool.begin().await?;
    // Clear the old pointer before setting the new one: the partial unique index allows one marked
    // record per resource, so a single statement could pass through two marked rows.
    sqlx::query("UPDATE lab_snapshots SET baseline_at = 0 WHERE resource_id = $1")
        .bind(&resource.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE lab_snapshots SET baseline_at = $2 WHERE id = $1")
        .bind(&snapshot.id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE lab_resources SET snapshot_baseline = $2, updated_at = $3 WHERE id = $1")
        .bind(&resource.id)
        .bind(&snapshot.hash)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    crate::audit::append_audit_in_transaction(
        &mut tx,
        None,
        None,
        "lab.snapshot.restore",
        &json!({
            "resource": resource.name,
            "snapshot": snapshot.id,
            "label": snapshot.label,
            "hash": snapshot.hash,
            "operator": operator.trim(),
            "baseline_at": now,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Snapshot {
        baseline_at: now,
        ..snapshot
    })
}

/// Builds one snapshot record from a row.
fn snapshot_of(row: &sqlx::any::AnyRow) -> Snapshot {
    Snapshot {
        id: row.get("id"),
        resource: row.get("resource_id"),
        label: row.get("label"),
        hash: row.get("hash"),
        operator: row.get("operator"),
        recorded_at: row.get("recorded_at"),
        baseline_at: row.get("baseline_at"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn pool() -> AnyPool {
        crate::pool::Store::open_memory()
            .await
            .unwrap()
            .pool()
            .clone()
    }

    async fn machine(pool: &AnyPool, id: &str) {
        sqlx::query(
            "INSERT INTO machines (id, name, hostname, os, arch, agent_version, status, created_at) \
             VALUES ($1, 'm', 'h', 'linux', 'x86_64', '0', 'active', 0)",
        )
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn server(pool: &AnyPool, name: &str, machine_id: &str) -> String {
        if !machine_id.is_empty() {
            machine(pool, machine_id).await;
        }
        add(
            pool,
            &NewResource {
                kind: "build_server",
                name,
                labels: "x86, build",
                owner: "alice",
                access_path: "ssh build01.lab",
                snapshot_baseline: "git:4f4e4f6",
                config_hash: "git:4f4e4f6",
                status: "ready",
                machine_id,
                secret_ref: "",
            },
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn an_inventory_row_carries_the_six_things_the_plan_names() {
        let pool = pool().await;
        machine(&pool, "m1").await;
        add(
            &pool,
            &NewResource {
                kind: "Build_Server",
                name: "build-01",
                labels: "x86, build, X86, arm",
                owner: "alice",
                access_path: "ssh build01.lab",
                snapshot_baseline: "git:4f4e4f6",
                config_hash: "git:4f4e4f6",
                status: "ready",
                machine_id: "m1",
                secret_ref: "lab/build-01/root",
            },
        )
        .await
        .unwrap();

        let resource = get(&pool, "build-01").await.unwrap();
        assert_eq!(resource.kind, "build_server", "the kind is canonicalised");
        assert_eq!(
            resource.labels, "arm,build,x86",
            "labels are sorted and unique"
        );
        assert_eq!(resource.owner, "alice");
        assert_eq!(resource.access_path, "ssh build01.lab");
        assert_eq!(resource.snapshot_baseline, "git:4f4e4f6");
        assert_eq!(resource.config_hash, "git:4f4e4f6");
        assert_eq!(resource.status, "ready");
        assert_eq!(resource.machine_id, "m1");
        assert_eq!(resource.secret_ref, "lab/build-01/root");
        assert!(resource.enforceable());
        assert_eq!(list(&pool).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_name_the_lab_already_has_is_refused_and_the_row_is_named() {
        let pool = pool().await;
        server(&pool, "build-01", "m1").await;
        let error = add(
            &pool,
            &NewResource {
                kind: "test_vm",
                name: "build-01",
                owner: "bob",
                access_path: "ssh other",
                ..NewResource::default()
            },
        )
        .await
        .unwrap_err();
        assert!(
            error
                .message()
                .contains("already has a resource named build-01")
        );
    }

    #[tokio::test]
    async fn a_resource_cannot_carry_a_value_that_looks_like_a_secret() {
        // §7.15 says not to store lab credentials in a workspace file. The window draws these rows,
        // so a field that takes a password is a credential on a screen.
        let pool = pool().await;
        let secrets = [
            "ssh://root:hunter2@build01.lab",
            "password=hunter2",
            "ghp_0123456789abcdefghijklmnopqrstuvwxyz",
            "sk-live-0123456789abcdefghijklmnop",
            "AKIAIOSFODNN7EXAMPLE",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            "Zx9Qm2Lp7Rt4Vb8Nc3Kd6Wf1Yh5Jg0Sa",
        ];
        for secret in secrets {
            assert!(
                looks_like_secret(secret).is_some(),
                "{secret:?} must be recognised as a credential"
            );
        }
        // The access path is the field a person would paste a URL into.
        let error = add(
            &pool,
            &NewResource {
                kind: "appliance",
                name: "pdu-3",
                owner: "alice",
                access_path: "https://admin:hunter2@pdu-3.lab",
                ..NewResource::default()
            },
        )
        .await
        .unwrap_err();
        assert!(
            error
                .message()
                .contains("access path looks like a credential"),
            "{}",
            error.message()
        );

        // The baseline is the field a person would paste the thing they copied.
        let error = add(
            &pool,
            &NewResource {
                kind: "shared_directory",
                name: "scratch",
                owner: "alice",
                access_path: "/srv/lab/scratch",
                snapshot_baseline: "token=abc123",
                ..NewResource::default()
            },
        )
        .await
        .unwrap_err();
        assert!(
            error
                .message()
                .contains("snapshot baseline looks like a credential")
        );

        // A reference is accepted, and the same grammar refuses the value it names.
        validate_secret_ref("lab/build-01/root").unwrap();
        assert!(validate_secret_ref("lab/build-01/root=hunter2").is_err());
        assert!(validate_secret_ref("Zx9Qm2Lp7Rt4Vb8Nc3Kd6Wf1Yh5Jg0Sa").is_err());

        // And a real row carries the reference and no value.
        server(&pool, "build-01", "m1").await;
        let resource = get(&pool, "build-01").await.unwrap();
        assert_eq!(resource.secret_ref, "");
    }

    #[tokio::test]
    async fn a_config_hash_is_a_hash_and_a_password_is_not_one() {
        validate_config_hash("").unwrap();
        validate_config_hash("4f4e4f6").unwrap();
        validate_config_hash(
            "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        )
        .unwrap();
        validate_config_hash("git:91e5f55740b400164dc90d0d66ae9f7dc27b0207").unwrap();
        assert!(validate_config_hash("hunter2").is_err());
        assert!(validate_config_hash("sha256:hunter2").is_err());
    }

    #[tokio::test]
    async fn a_shared_directory_cannot_claim_a_machine() {
        let pool = pool().await;
        machine(&pool, "m1").await;
        let error = add(
            &pool,
            &NewResource {
                kind: "shared_directory",
                name: "scratch",
                owner: "alice",
                access_path: "/srv/lab/scratch",
                machine_id: "m1",
                ..NewResource::default()
            },
        )
        .await
        .unwrap_err();
        assert!(
            error
                .message()
                .contains("is not a machine, so it carries no machine"),
            "{}",
            error.message()
        );
    }

    #[tokio::test]
    async fn a_resource_that_names_no_enrolled_machine_is_refused() {
        let pool = pool().await;
        let error = add(
            &pool,
            &NewResource {
                kind: "test_vm",
                name: "vm-7",
                owner: "alice",
                access_path: "virsh console vm-7",
                machine_id: "m-unknown",
                ..NewResource::default()
            },
        )
        .await
        .unwrap_err();
        assert!(error.message().contains("no machine by that name"));
    }

    #[tokio::test]
    async fn a_lock_has_an_owner_and_an_end_and_refuses_a_second_holder() {
        let pool = pool().await;
        let id = server(&pool, "build-01", "m1").await;
        let now = now_unix();
        assert_eq!(
            lock_state(&pool, &id, now).await.unwrap(),
            LockState::Unlocked
        );

        let taken = lock(&pool, "build-01", "alice", 600).await.unwrap();
        assert_eq!(taken.owner, "alice");
        assert!(taken.until > now);
        assert!(taken.enforced, "a build server with a machine refuses work");

        let state = lock_state(&pool, &id, now).await.unwrap();
        assert_eq!(
            state,
            LockState::Held {
                owner: "alice".to_owned(),
                until: taken.until
            }
        );
        assert!(state.is_live());

        // A second holder is refused in a sentence naming the first and the end.
        let error = lock(&pool, "build-01", "bob", 600).await.unwrap_err();
        assert!(matches!(error, AerieError::Busy(_)));
        assert!(error.message().contains("held by alice until"));

        // The holder may extend their own lock; the end moves and the owner does not.
        let extended = lock(&pool, "build-01", "alice", 1200).await.unwrap();
        assert!(extended.until >= taken.until);
        assert_eq!(extended.owner, "alice");
    }

    #[tokio::test]
    async fn a_lock_that_outlived_its_holder_is_stale_and_does_not_refuse_work() {
        let pool = pool().await;
        let id = server(&pool, "build-01", "m1").await;
        let taken = lock(&pool, "build-01", "alice", 60).await.unwrap();

        let later = now_unix() + 120;
        assert_eq!(
            lock_state(&pool, &id, later).await.unwrap(),
            LockState::Stale {
                owner: "alice".to_owned(),
                ended: taken.until
            }
        );
        // The stale lock is visible, and it refuses nothing.
        let state = lock_state(&pool, &id, later).await.unwrap();
        assert!(!state.is_live());
        assert_eq!(state.as_str(), "stale");
        assert!(
            refusal_for_machine(&pool, "m1", later)
                .await
                .unwrap()
                .is_none()
        );

        // Somebody else may take it once it has ended, and the stale row is replaced. The end is
        // moved in the table because `lock` reads the real clock: the row is what must be old.
        sqlx::query("UPDATE leases SET expires_at = 1 WHERE name = $1")
            .bind(lease_name(&id))
            .execute(&pool)
            .await
            .unwrap();
        let taken = lock(&pool, "build-01", "bob", 600).await.unwrap();
        assert_eq!(taken.owner, "bob");
        assert_eq!(
            lock_state(&pool, &id, now_unix()).await.unwrap().owner(),
            "bob"
        );
    }

    #[tokio::test]
    async fn a_live_lock_is_released_only_by_its_holder_and_a_stale_one_by_anyone() {
        let pool = pool().await;
        let id = server(&pool, "build-01", "m1").await;
        lock(&pool, "build-01", "alice", 600).await.unwrap();

        let error = unlock(&pool, "build-01", "bob").await.unwrap_err();
        assert!(matches!(error, AerieError::PolicyDenied(_)));
        assert!(error.message().contains("only alice releases it"));

        assert!(unlock(&pool, "build-01", "alice").await.unwrap());
        assert_eq!(
            lock_state(&pool, &id, now_unix()).await.unwrap(),
            LockState::Unlocked
        );
        assert!(!unlock(&pool, "build-01", "alice").await.unwrap());

        // A stale lock is cleared by whoever finds it, because its holder is gone.
        lock(&pool, "build-01", "alice", 60).await.unwrap();
        sqlx::query("UPDATE leases SET expires_at = 1 WHERE name = $1")
            .bind(lease_name(&id))
            .execute(&pool)
            .await
            .unwrap();
        assert!(unlock(&pool, "build-01", "bob").await.unwrap());
        assert_eq!(
            lock_state(&pool, &id, now_unix()).await.unwrap(),
            LockState::Unlocked
        );
    }

    #[tokio::test]
    async fn the_refusal_names_the_resource_the_holder_and_the_end() {
        let pool = pool().await;
        server(&pool, "build-01", "m1").await;
        let taken = lock(&pool, "build-01", "alice", 600).await.unwrap();
        let refusal = refusal_for_machine(&pool, "m1", now_unix())
            .await
            .unwrap()
            .expect("a live lock refuses");
        assert_eq!(refusal.resource, "build-01");
        assert_eq!(refusal.owner, "alice");
        assert_eq!(refusal.until, taken.until);
        // Another machine is not refused by this resource.
        assert!(
            refusal_for_machine(&pool, "m2", now_unix())
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_lock_on_a_resource_that_is_not_a_machine_says_it_refuses_nothing() {
        let pool = pool().await;
        add(
            &pool,
            &NewResource {
                kind: "shared_directory",
                name: "scratch",
                owner: "alice",
                access_path: "/srv/lab/scratch",
                ..NewResource::default()
            },
        )
        .await
        .unwrap();
        let taken = lock(&pool, "scratch", "alice", 600).await.unwrap();
        assert!(!taken.enforced);
        assert!(taken.owner == "alice");
    }

    #[tokio::test]
    async fn a_machine_resource_without_an_enrolled_machine_is_not_booked() {
        let pool = pool().await;
        add(
            &pool,
            &NewResource {
                kind: "test_vm",
                name: "vm-7",
                owner: "alice",
                access_path: "virsh console vm-7",
                ..NewResource::default()
            },
        )
        .await
        .unwrap();
        let error = lock(&pool, "vm-7", "alice", 600).await.unwrap_err();
        assert!(error.message().contains("names no enrolled machine"));
    }

    #[tokio::test]
    async fn a_retired_resource_is_not_booked() {
        let pool = pool().await;
        machine(&pool, "m1").await;
        add(
            &pool,
            &NewResource {
                kind: "build_server",
                name: "build-01",
                owner: "alice",
                access_path: "ssh build01.lab",
                machine_id: "m1",
                status: "retired",
                ..NewResource::default()
            },
        )
        .await
        .unwrap();
        let error = lock(&pool, "build-01", "alice", 600).await.unwrap_err();
        assert!(error.message().contains("is retired"));
        assert!(lock(&pool, "build-01", "alice", 0).await.is_err());
    }

    async fn artefact(pool: &AnyPool, path: &str) {
        crate::artefacts::record(pool, std::path::Path::new(path), "ab", "sig", "key")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn evidence_records_machine_time_command_and_operator() {
        let pool = pool().await;
        server(&pool, "build-01", "m1").await;
        artefact(&pool, "/lab/build-01/test.log").await;
        let id = record_evidence(
            &pool,
            &NewEvidence {
                resource: "build-01",
                machine: "m1",
                command: "cargo test -p aerie-store",
                operator: "alice",
                artefact_path: "/lab/build-01/test.log",
            },
        )
        .await
        .unwrap();
        let rows = evidence(&pool, "build-01").await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, id);
        assert_eq!(rows[0].machine, "m1");
        assert_eq!(rows[0].command, "cargo test -p aerie-store");
        assert_eq!(rows[0].operator, "alice");
        assert_eq!(rows[0].artefact_path, "/lab/build-01/test.log");
        assert!(rows[0].recorded_at > 0);
        // The artefact is the verified row, not a copy of it.
        let recorded: String =
            sqlx::query_scalar("SELECT sha256 FROM verified_artefacts WHERE path = $1")
                .bind("/lab/build-01/test.log")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(recorded, "ab");
    }

    #[tokio::test]
    async fn evidence_for_an_unverified_artefact_is_refused() {
        let pool = pool().await;
        server(&pool, "build-01", "m1").await;
        let error = record_evidence(
            &pool,
            &NewEvidence {
                resource: "build-01",
                machine: "m1",
                command: "cargo test",
                operator: "alice",
                artefact_path: "/lab/nobody-checked-this.log",
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)));
        assert!(error.message().contains("artefact verify"));
    }

    #[tokio::test]
    async fn evidence_whose_command_looks_like_a_credential_is_refused() {
        let pool = pool().await;
        server(&pool, "build-01", "m1").await;
        artefact(&pool, "/lab/build-01/test.log").await;
        let error = record_evidence(
            &pool,
            &NewEvidence {
                resource: "build-01",
                machine: "m1",
                command: "ansible-playbook site.yml --extra-vars password=hunter2",
                operator: "alice",
                artefact_path: "/lab/build-01/test.log",
            },
        )
        .await
        .unwrap_err();
        assert!(
            error
                .message()
                .contains("evidence command looks like a credential"),
            "{}",
            error.message()
        );
        // The evidence the operator meant to leave is named, not the value.
        assert!(!error.message().contains("hunter2"));
    }
    #[tokio::test]
    async fn retiring_a_resource_keeps_its_row_and_waits_for_a_live_lock() {
        let pool = pool().await;
        machine(&pool, "m1").await;
        add(
            &pool,
            &NewResource {
                kind: "test_vm",
                name: "vm-9",
                owner: "alice",
                access_path: "ssh vm-9.lab",
                machine_id: "m1",
                ..NewResource::default()
            },
        )
        .await
        .unwrap();
        lock(&pool, "vm-9", "alice", 600).await.unwrap();
        let refused = set_status(&pool, "vm-9", "retired").await.unwrap_err();
        assert!(
            refused.message().contains("locked"),
            "{}",
            refused.message()
        );
        unlock(&pool, "vm-9", "alice").await.unwrap();
        assert!(set_status(&pool, "vm-9", "retired").await.unwrap());
        assert_eq!(get(&pool, "vm-9").await.unwrap().status, "retired");
        assert!(!set_status(&pool, "vm-9", "retired").await.unwrap());
        let refused = lock(&pool, "vm-9", "alice", 600).await.unwrap_err();
        assert!(refused.message().contains("retired"));
        // Restoring makes it bookable again, and the row is the same one.
        assert!(set_status(&pool, "vm-9", "ready").await.unwrap());
        assert!(lock(&pool, "vm-9", "bob", 60).await.is_ok());
    }

    async fn audit_detail(pool: &AnyPool, action: &str) -> Vec<serde_json::Value> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = $1 ORDER BY id",
        )
        .bind(action)
        .fetch_all(pool)
        .await
        .unwrap();
        rows.iter()
            .map(|row| serde_json::from_str(row).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn a_snapshot_records_a_label_a_hash_a_time_and_an_operator() {
        let pool = pool().await;
        server(&pool, "build-01", "m1").await;
        let id = record_snapshot(
            &pool,
            &NewSnapshot {
                resource: "build-01",
                label: "Before_Upgrade",
                hash: "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                operator: "alice",
            },
        )
        .await
        .unwrap();
        let rows = snapshots(&pool, "build-01").await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, id);
        assert_eq!(rows[0].label, "before_upgrade", "a label is normalised");
        assert!(rows[0].hash.starts_with("sha256:"));
        assert_eq!(rows[0].operator, "alice");
        assert!(rows[0].recorded_at > 0);
        assert!(!rows[0].is_baseline(), "recording is not restoring");
        // The record is a row, and the resource's baseline is unchanged until somebody restores it.
        assert_eq!(
            get(&pool, "build-01").await.unwrap().snapshot_baseline,
            "git:4f4e4f6"
        );
        let audit = audit_detail(&pool, "lab.snapshot").await;
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0]["label"], "before_upgrade");
        assert_eq!(audit[0]["operator"], "alice");
    }

    #[tokio::test]
    async fn a_snapshot_needs_a_hash_a_label_and_a_machine() {
        let pool = pool().await;
        server(&pool, "build-01", "m1").await;
        add(
            &pool,
            &NewResource {
                kind: "shared_directory",
                name: "scratch",
                owner: "alice",
                access_path: "/srv/lab/scratch",
                ..NewResource::default()
            },
        )
        .await
        .unwrap();

        let no_hash = record_snapshot(
            &pool,
            &NewSnapshot {
                resource: "build-01",
                label: "empty",
                hash: "",
                operator: "alice",
            },
        )
        .await
        .unwrap_err();
        assert!(no_hash.message().contains("an empty hash is not a record"));

        let no_label = record_snapshot(
            &pool,
            &NewSnapshot {
                resource: "build-01",
                label: " ",
                hash: "git:4f4e4f6",
                operator: "alice",
            },
        )
        .await
        .unwrap_err();
        assert!(no_label.message().contains("a snapshot needs a label"));

        let not_machine = record_snapshot(
            &pool,
            &NewSnapshot {
                resource: "scratch",
                label: "before",
                hash: "git:4f4e4f6",
                operator: "alice",
            },
        )
        .await
        .unwrap_err();
        assert!(not_machine.message().contains("not a machine"));

        record_snapshot(
            &pool,
            &NewSnapshot {
                resource: "build-01",
                label: "before",
                hash: "git:4f4e4f6",
                operator: "alice",
            },
        )
        .await
        .unwrap();
        let duplicate = record_snapshot(
            &pool,
            &NewSnapshot {
                resource: "build-01",
                label: "before",
                hash: "git:91e5f55",
                operator: "bob",
            },
        )
        .await
        .unwrap_err();
        assert!(
            duplicate
                .message()
                .contains("already has a snapshot labelled before")
        );
    }

    #[tokio::test]
    async fn a_snapshot_of_a_resource_with_no_access_path_is_refused() {
        let pool = pool().await;
        server(&pool, "build-01", "m1").await;
        sqlx::query("UPDATE lab_resources SET access_path = '' WHERE name = 'build-01'")
            .execute(&pool)
            .await
            .unwrap();
        let error = record_snapshot(
            &pool,
            &NewSnapshot {
                resource: "build-01",
                label: "before",
                hash: "git:4f4e4f6",
                operator: "alice",
            },
        )
        .await
        .unwrap_err();
        assert!(error.message().contains("has no access path"));
    }

    #[tokio::test]
    async fn restore_marks_a_recorded_snapshot_as_the_baseline_and_restores_no_machine() {
        let pool = pool().await;
        server(&pool, "build-01", "m1").await;
        record_snapshot(
            &pool,
            &NewSnapshot {
                resource: "build-01",
                label: "before",
                hash: "git:4f4e4f6",
                operator: "alice",
            },
        )
        .await
        .unwrap();
        record_snapshot(
            &pool,
            &NewSnapshot {
                resource: "build-01",
                label: "after",
                hash: "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                operator: "alice",
            },
        )
        .await
        .unwrap();

        let restored = restore_snapshot(&pool, "build-01", "Before", "alice")
            .await
            .unwrap();
        assert_eq!(restored.label, "before");
        assert_eq!(restored.hash, "git:4f4e4f6");
        assert!(restored.is_baseline());

        let rows = snapshots(&pool, "build-01").await.unwrap();
        let before = rows.iter().find(|row| row.label == "before").unwrap();
        let after = rows.iter().find(|row| row.label == "after").unwrap();
        assert!(before.is_baseline());
        assert!(!after.is_baseline(), "only one record is the baseline");
        assert_eq!(
            get(&pool, "build-01").await.unwrap().snapshot_baseline,
            "git:4f4e4f6",
            "the status view shows the chosen baseline"
        );

        // The audit names the decision and the operator; it never claims a machine changed.
        let audit = audit_detail(&pool, "lab.snapshot.restore").await;
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0]["label"], "before");
        assert_eq!(audit[0]["operator"], "alice");

        // A label nobody recorded is refused by name, and nothing moves.
        let missing = restore_snapshot(&pool, "build-01", "never-recorded", "alice")
            .await
            .unwrap_err();
        assert!(matches!(missing, AerieError::NotFound(_)));
        assert!(missing.message().contains("record it first"));
        assert_eq!(
            snapshots(&pool, "build-01")
                .await
                .unwrap()
                .iter()
                .filter(|row| row.is_baseline())
                .count(),
            1
        );

        // A record on a resource that is not a machine is refused, whatever the label.
        add(
            &pool,
            &NewResource {
                kind: "network_unit",
                name: "switch-1",
                owner: "alice",
                access_path: "ssh switch-1.lab",
                ..NewResource::default()
            },
        )
        .await
        .unwrap();
        let not_machine = restore_snapshot(&pool, "switch-1", "before", "alice")
            .await
            .unwrap_err();
        assert!(not_machine.message().contains("not a machine"));
    }

    #[tokio::test]
    async fn a_resource_has_no_gateway_adapter_and_gateway_operations_are_refused() {
        let pool = pool().await;
        server(&pool, "build-01", "m1").await;

        let status = gateway_status(&pool, "build-01").await.unwrap();
        assert!(!status.configured, "this build configures no adapter");
        assert_eq!(status.adapter, GATEWAY_NONE);
        assert_eq!(status.detail, NO_GATEWAY_ADAPTER);

        for operation in GATEWAY_OPERATIONS {
            let error = refuse_gateway_operation(&pool, "build-01", operation)
                .await
                .unwrap_err();
            assert!(matches!(error, AerieError::PolicyDenied(_)));
            assert!(
                error.message().contains("no gateway adapter configured"),
                "{}",
                error.message()
            );
            assert!(
                error.message().contains(operation),
                "the refusal names the operation: {}",
                error.message()
            );
            assert!(
                error.message().contains("nothing on the machine changed"),
                "{}",
                error.message()
            );
        }

        // An operation that is not a gateway operation is a bad request, and it says which ones
        // exist rather than borrowing the gateway sentence.
        let unknown = refuse_gateway_operation(&pool, "build-01", "reboot")
            .await
            .unwrap_err();
        assert!(matches!(unknown, AerieError::Invalid(_)));
        assert!(unknown.message().contains("snapshot, restore, delete"));

        // A missing resource is not "no adapter": it is a resource that does not exist.
        let missing = refuse_gateway_operation(&pool, "nobody", "snapshot")
            .await
            .unwrap_err();
        assert!(matches!(missing, AerieError::NotFound(_)));
    }
}
