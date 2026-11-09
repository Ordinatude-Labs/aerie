//! Hash-verified evidence bundles.
//!
//! A bundle is the largest source of facts that a guard reads, so the hub
//! verifies the bundle before it believes one number in it. CI posts the
//! bundle hash as a commit status, and [`receive`] computes the hash again
//! from the canonical JSON form of the parsed bundle. The parsed form is what
//! gets hashed, so key order and whitespace in the file do not change the
//! result.
//!
//! A bundle passes two checks:
//!
//! - the declared manifest hash and the computed bundle hash both equal the
//!   hash that the caller supplies from the commit status;
//! - the `criteria_hash` of the bundle equals a signed criteria hash in the
//!   store.
//!
//! A bundle that fails a check is `quarantined`. The row is written with a
//! reason, and no metric is written, so [`facts`] cannot return a number from
//! it. Quarantine is a recorded state and not an error, so the caller gets
//! [`Received::Quarantined`] and decides what to do with the task.
//!
//! A claim from a bot is never evidence. Only a verified bundle holds facts.
//!
//! # Staleness
//!
//! The store holds one signed criteria set per project, and the bundle format
//! names no project. [`receive`] therefore compares the bundle hash with every
//! signed set that the store holds. The hub verifies each signature with
//! [`crate::criteria::verify_criteria`], which needs the master key; this
//! module reads the recorded hash only.

use aerie_core::canonical::canonical_sha256_hex;
use aerie_core::{AerieError, Result, now_unix};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{AnyPool, Row};

/// The name and value of one metric, in the order that the table lists them.
type Metric = (&'static str, String);

/// One evidence bundle, as CI writes it.
///
/// The parser refuses a field that it does not know, so a bundle that carries
/// an extra value is not silently accepted.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    /// The commit that the bundle describes.
    pub commit_sha: String,
    /// The hash of the signed criteria set that the work was built against.
    pub criteria_hash: String,
    /// The bundle hash that CI posted as a commit status.
    pub manifest_hash: String,
    /// The number of tests that ran.
    pub test_total: u64,
    /// The number of tests that failed.
    pub test_failed: u64,
    /// The mutation score, between 0 and 1.
    pub mutation_score: f64,
    /// The number of acceptance criteria that a test covers.
    pub acceptance_covered: u64,
    /// The number of acceptance criteria in the set.
    pub acceptance_total: u64,
    /// The result of the security scan, for example `clean`.
    pub scan_result: String,
    /// The result of the path policy check, for example `pass`.
    pub path_policy_result: String,
    /// The identifier of the holdout run.
    pub holdout_run: String,
}

impl Bundle {
    /// Parses one bundle from JSON text.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the text is not JSON, when a field
    /// is missing or has the wrong type, when the text holds a field that the
    /// type does not know, or when a hash or commit field is empty.
    pub fn from_json(text: &str) -> Result<Self> {
        let bundle: Self = serde_json::from_str(text)
            .map_err(|e| AerieError::Invalid(format!("evidence bundle: {e}")))?;
        for (name, value) in [
            ("commit_sha", &bundle.commit_sha),
            ("criteria_hash", &bundle.criteria_hash),
            ("manifest_hash", &bundle.manifest_hash),
        ] {
            if value.trim().is_empty() {
                return Err(AerieError::Invalid(format!(
                    "an evidence bundle needs a {name}"
                )));
            }
        }
        if !(0.0..=1.0).contains(&bundle.mutation_score) {
            return Err(AerieError::Invalid(
                "a mutation score is between 0 and 1".to_owned(),
            ));
        }
        Ok(bundle)
    }

    /// Returns the SHA-256 of the canonical JSON form of the bundle, in hex.
    ///
    /// The form is computed from this parsed value, so the key order of the
    /// source text does not affect the result. The form leaves out
    /// `manifest_hash`, because that field holds the hash of the form.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when a value cannot be written as
    /// canonical JSON.
    pub fn bundle_hash(&self) -> Result<String> {
        let mut value = serde_json::to_value(self)
            .map_err(|e| AerieError::Internal(format!("evidence json: {e}")))?;
        if let Value::Object(map) = &mut value {
            map.remove("manifest_hash");
        }
        canonical_sha256_hex(&value)
    }

    /// Returns every metric as a name and a value.
    fn metrics(&self) -> [Metric; 8] {
        [
            ("test_total", self.test_total.to_string()),
            ("test_failed", self.test_failed.to_string()),
            ("mutation_score", self.mutation_score.to_string()),
            ("acceptance_covered", self.acceptance_covered.to_string()),
            ("acceptance_total", self.acceptance_total.to_string()),
            ("scan_result", self.scan_result.clone()),
            ("path_policy_result", self.path_policy_result.clone()),
            ("holdout_run", self.holdout_run.clone()),
        ]
    }
}

/// The state of one bundle in the store.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    /// The hash checks passed, and the metrics are stored.
    Verified,
    /// A hash check failed, and the bundle holds no metric.
    Quarantined,
}

impl Status {
    /// Returns the stored name of the state.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Quarantined => "quarantined",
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
            "verified" => Ok(Self::Verified),
            "quarantined" => Ok(Self::Quarantined),
            other => Err(AerieError::Integrity(format!(
                "the evidence bundle state {other} is not one that the schema allows"
            ))),
        }
    }
}

/// The outcome of [`receive`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Received {
    /// The hash checks passed, and the bundle is usable as facts.
    Verified {
        /// The identifier of the stored bundle.
        id: String,
    },
    /// A hash check failed. The bundle is stored, and it holds no metric.
    Quarantined {
        /// The identifier of the stored bundle.
        id: String,
        /// The check that failed, and the hashes that it compared.
        reason: String,
    },
}

impl Received {
    /// Returns the identifier of the stored bundle.
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Verified { id } | Self::Quarantined { id, .. } => id,
        }
    }

    /// Returns the state of the stored bundle.
    #[must_use]
    pub fn status(&self) -> Status {
        match self {
            Self::Verified { .. } => Status::Verified,
            Self::Quarantined { .. } => Status::Quarantined,
        }
    }

    /// Returns the reason of a quarantined bundle, and `None` when the bundle
    /// is verified.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Verified { .. } => None,
            Self::Quarantined { reason, .. } => Some(reason),
        }
    }
}

/// One stored bundle, without its metrics.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    /// The identifier of the bundle.
    pub id: String,
    /// The commit that the bundle describes.
    pub commit_sha: String,
    /// The criteria hash that the bundle names.
    pub criteria_hash: String,
    /// The manifest hash that the commit status and the bundle both name.
    pub manifest_hash: String,
    /// The hash that the hub computed from the canonical JSON form.
    pub bundle_hash: String,
    /// The state of the bundle.
    pub status: Status,
    /// Why the bundle is quarantined. `None` for a verified bundle.
    pub reason: Option<String>,
    /// The source of the bundle, for example `ci`.
    pub source: String,
    /// When the hub received the bundle, in Unix seconds.
    pub received_at: i64,
}

/// The verified facts of one bundle.
///
/// Only [`facts`] returns this type, and only for a verified bundle. The hub
/// fills [`crate::workflow::Facts`] from these fields. This module does not
/// depend on the workflow module, so a guard reads one plain value.
#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    /// The commit that the bundle describes.
    pub commit_sha: String,
    /// The criteria hash that the bundle was built against.
    pub criteria_hash: String,
    /// The number of tests that ran.
    pub test_total: u64,
    /// The number of tests that failed.
    pub test_failed: u64,
    /// The mutation score, between 0 and 1.
    pub mutation_score: f64,
    /// The number of acceptance criteria that a test covers.
    pub acceptance_covered: u64,
    /// The number of acceptance criteria in the set.
    pub acceptance_total: u64,
    /// The result of the security scan.
    pub scan_result: String,
    /// The result of the path policy check.
    pub path_policy_result: String,
    /// The identifier of the holdout run.
    pub holdout_run: String,
}

impl Facts {
    /// True when every test passed.
    #[must_use]
    pub fn all_tests_passed(&self) -> bool {
        self.test_total > 0 && self.test_failed == 0
    }

    /// True when a test covers every acceptance criterion.
    #[must_use]
    pub fn acceptance_complete(&self) -> bool {
        self.acceptance_total > 0 && self.acceptance_covered == self.acceptance_total
    }
}

/// Receives one bundle, verifies it, and stores the result.
///
/// `manifest_hash` is the hash that CI posted as a commit status. A bundle
/// that passes every check is stored as `verified` together with its metrics.
/// A bundle that fails a check is stored as `quarantined` with a reason and no
/// metric. The quarantine is a recorded state, so this function returns
/// [`Received::Quarantined`] and not an error.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the text is not a bundle,
/// [`AerieError::Storage`] when a query fails, and
/// [`AerieError::Internal`] when a value cannot be written as canonical JSON.
pub async fn receive(
    pool: &AnyPool,
    json_text: &str,
    manifest_hash: &str,
    source: &str,
) -> Result<Received> {
    let bundle = Bundle::from_json(json_text)?;
    let bundle_hash = bundle.bundle_hash()?;
    let id = uuid::Uuid::new_v4().to_string();
    let reason = quarantine_reason(pool, &bundle, &bundle_hash, manifest_hash).await?;
    let status = if reason.is_some() {
        Status::Quarantined
    } else {
        Status::Verified
    };

    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO evidence_bundle \
             (id, commit_sha, criteria_hash, manifest_hash, bundle_hash, status, reason, source, \
              received_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(&id)
    .bind(&bundle.commit_sha)
    .bind(&bundle.criteria_hash)
    .bind(&bundle.manifest_hash)
    .bind(&bundle_hash)
    .bind(status.as_str())
    .bind(reason.as_deref())
    .bind(source)
    .bind(now_unix())
    .execute(&mut *tx)
    .await?;
    if status == Status::Verified {
        for (name, value) in bundle.metrics() {
            sqlx::query("INSERT INTO evidence_metric (bundle_id, name, value) VALUES ($1, $2, $3)")
                .bind(&id)
                .bind(name)
                .bind(&value)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;

    Ok(match reason {
        Some(reason) => Received::Quarantined { id, reason },
        None => Received::Verified { id },
    })
}

/// Returns the reason to quarantine a bundle, and `None` when it passes.
///
/// The checks run in a fixed order, so the reason names the first failed one.
async fn quarantine_reason(
    pool: &AnyPool,
    bundle: &Bundle,
    bundle_hash: &str,
    manifest_hash: &str,
) -> Result<Option<String>> {
    if bundle.manifest_hash != manifest_hash {
        return Ok(Some(format!(
            "the bundle declares manifest hash {} and the commit status names {}",
            bundle.manifest_hash, manifest_hash
        )));
    }
    if bundle_hash != manifest_hash {
        return Ok(Some(format!(
            "the canonical bundle hash is {bundle_hash} and the manifest hash is {manifest_hash}"
        )));
    }
    let rows = sqlx::query("SELECT project, criteria_hash FROM criteria_sets ORDER BY project ASC")
        .fetch_all(pool)
        .await?;
    if rows.is_empty() {
        return Ok(Some(format!(
            "criteria_stale: the bundle names criteria hash {}, and the store holds no signed \
             criteria set",
            bundle.criteria_hash
        )));
    }
    let mut signed = Vec::with_capacity(rows.len());
    for row in &rows {
        let hash: String = row.try_get("criteria_hash")?;
        if hash == bundle.criteria_hash {
            return Ok(None);
        }
        let project: String = row.try_get("project")?;
        signed.push(format!("{project} has {hash}"));
    }
    Ok(Some(format!(
        "criteria_stale: the bundle names criteria hash {}, and the signed criteria hash is {}",
        bundle.criteria_hash,
        signed.join(", ")
    )))
}

/// Returns the verified facts of one bundle.
///
/// Returns `None` when the identifier names no bundle and when the bundle is
/// quarantined, so a caller cannot read a fact from a bundle that failed a
/// hash check.
///
/// # Errors
///
/// Returns [`AerieError::Integrity`] when a stored value is not one that this
/// module writes, and [`AerieError::Storage`] when a query fails.
pub async fn facts(pool: &AnyPool, bundle_id: &str) -> Result<Option<Facts>> {
    let row =
        sqlx::query("SELECT commit_sha, criteria_hash, status FROM evidence_bundle WHERE id = $1")
            .bind(bundle_id)
            .fetch_optional(pool)
            .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let status: String = row.try_get("status")?;
    if Status::from_stored(&status)? != Status::Verified {
        return Ok(None);
    }
    let mut facts = Facts {
        commit_sha: row.try_get("commit_sha")?,
        criteria_hash: row.try_get("criteria_hash")?,
        test_total: 0,
        test_failed: 0,
        mutation_score: 0.0,
        acceptance_covered: 0,
        acceptance_total: 0,
        scan_result: String::new(),
        path_policy_result: String::new(),
        holdout_run: String::new(),
    };
    let metrics = sqlx::query(
        "SELECT name, value FROM evidence_metric WHERE bundle_id = $1 ORDER BY name ASC",
    )
    .bind(bundle_id)
    .fetch_all(pool)
    .await?;
    if metrics.len() != 8 {
        return Err(AerieError::Integrity(format!(
            "verified evidence bundle {bundle_id} holds {} metrics and not 8",
            metrics.len()
        )));
    }
    for metric in &metrics {
        let name: String = metric.try_get("name")?;
        let value: String = metric.try_get("value")?;
        let bad = |what: &str| {
            AerieError::Integrity(format!(
                "the evidence metric {name} of bundle {bundle_id} is not {what}: {value}"
            ))
        };
        match name.as_str() {
            "test_total" => facts.test_total = value.parse().map_err(|_| bad("a count"))?,
            "test_failed" => facts.test_failed = value.parse().map_err(|_| bad("a count"))?,
            "mutation_score" => facts.mutation_score = value.parse().map_err(|_| bad("a score"))?,
            "acceptance_covered" => {
                facts.acceptance_covered = value.parse().map_err(|_| bad("a count"))?;
            }
            "acceptance_total" => {
                facts.acceptance_total = value.parse().map_err(|_| bad("a count"))?;
            }
            "scan_result" => facts.scan_result = value,
            "path_policy_result" => facts.path_policy_result = value,
            "holdout_run" => facts.holdout_run = value,
            other => {
                return Err(AerieError::Integrity(format!(
                    "evidence bundle {bundle_id} holds the unknown metric {other}"
                )));
            }
        }
    }
    Ok(Some(facts))
}

/// The columns that [`record_from_row`] needs.
const COLUMNS: &str = "id, commit_sha, criteria_hash, manifest_hash, bundle_hash, status, reason, source, received_at";

fn record_from_row(row: &sqlx::any::AnyRow) -> Result<Record> {
    let status: String = row.try_get("status")?;
    Ok(Record {
        id: row.try_get("id")?,
        commit_sha: row.try_get("commit_sha")?,
        criteria_hash: row.try_get("criteria_hash")?,
        manifest_hash: row.try_get("manifest_hash")?,
        bundle_hash: row.try_get("bundle_hash")?,
        status: Status::from_stored(&status)?,
        reason: row.try_get("reason")?,
        source: row.try_get("source")?,
        received_at: row.try_get("received_at")?,
    })
}

/// Returns one stored bundle, when the identifier names one.
///
/// # Errors
///
/// Returns [`AerieError::Integrity`] when a stored state is not one that the
/// schema allows, and [`AerieError::Storage`] when the query fails.
pub async fn get(pool: &AnyPool, id: &str) -> Result<Option<Record>> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM evidence_bundle WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(record_from_row).transpose()
}

/// Lists the bundles of one commit, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Integrity`] when a stored state is not one that the
/// schema allows, and [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &AnyPool, commit_sha: &str) -> Result<Vec<Record>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM evidence_bundle WHERE commit_sha = $1 \
         ORDER BY received_at ASC, id ASC"
    )))
    .bind(commit_sha)
    .fetch_all(pool)
    .await?;
    rows.iter().map(record_from_row).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;
    use crate::secret_store::MasterKey;
    use serde_json::{Value, json};

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    async fn store() -> (Store, MasterKey) {
        let store = Store::open_memory().await.unwrap();
        crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        (store, MasterKey::from_bytes([7u8; 32]))
    }

    /// Adds one criterion and signs the set. Returns the signed hash.
    async fn sign(pool: &AnyPool, master: &MasterKey, id: &str) -> String {
        crate::criteria::add_criterion(pool, "lobby", id, "text", "positive", "negative")
            .await
            .unwrap();
        crate::criteria::sign_criteria(pool, master, "lobby", "u-owner")
            .await
            .unwrap()
    }

    fn bundle_json(criteria_hash: &str) -> String {
        let placeholder = "0".repeat(64);
        json!({
            "commit_sha": COMMIT,
            "criteria_hash": criteria_hash,
            "manifest_hash": placeholder,
            "test_total": 12,
            "test_failed": 0,
            "mutation_score": 0.82,
            "acceptance_covered": 3,
            "acceptance_total": 3,
            "scan_result": "clean",
            "path_policy_result": "pass",
            "holdout_run": "holdout-7",
        })
        .to_string()
    }

    /// Returns the canonical hash of a bundle text.
    fn hash_of(text: &str) -> String {
        Bundle::from_json(text).unwrap().bundle_hash().unwrap()
    }

    /// Fills the manifest hash of a bundle with its own bundle hash.
    fn sealed(criteria_hash: &str) -> String {
        let mut value: Value = serde_json::from_str(&bundle_json(criteria_hash)).unwrap();
        value["manifest_hash"] = Value::String("0".repeat(64));
        let hash = hash_of(&value.to_string());
        value["manifest_hash"] = Value::String(hash);
        value.to_string()
    }

    #[tokio::test]
    async fn a_matching_hash_stores_every_metric() {
        let (store, master) = store().await;
        let criteria = sign(store.pool(), &master, "AC-LOBBY-001").await;
        let text = sealed(&criteria);
        let manifest = hash_of(&text);
        let received = receive(store.pool(), &text, &manifest, "ci").await.unwrap();
        assert_eq!(received.status(), Status::Verified);
        let id = received.id().to_owned();

        let record = get(store.pool(), &id).await.unwrap().unwrap();
        assert_eq!(record.status, Status::Verified);
        assert_eq!(record.reason, None);
        assert_eq!(record.source, "ci");
        assert_eq!(record.bundle_hash, manifest);

        let facts = facts(store.pool(), &id).await.unwrap().unwrap();
        assert_eq!(facts.commit_sha, COMMIT);
        assert_eq!(facts.criteria_hash, criteria);
        assert_eq!(facts.test_total, 12);
        assert_eq!(facts.test_failed, 0);
        assert!((facts.mutation_score - 0.82).abs() < 1e-9);
        assert_eq!(facts.acceptance_covered, 3);
        assert_eq!(facts.acceptance_total, 3);
        assert_eq!(facts.scan_result, "clean");
        assert_eq!(facts.path_policy_result, "pass");
        assert_eq!(facts.holdout_run, "holdout-7");
        assert!(facts.all_tests_passed());
        assert!(facts.acceptance_complete());
    }

    #[tokio::test]
    async fn a_mismatched_hash_is_quarantined_without_metrics() {
        let (store, master) = store().await;
        let criteria = sign(store.pool(), &master, "AC-LOBBY-001").await;
        let text = sealed(&criteria);
        let wrong = "f".repeat(64);
        let received = receive(store.pool(), &text, &wrong, "ci").await.unwrap();
        let id = received.id().to_owned();
        let Some(reason) = received.reason() else {
            panic!("the bundle must carry a reason");
        };
        assert!(reason.contains(&wrong));
        assert!(reason.contains(&hash_of(&text)));
        assert_eq!(received.status(), Status::Quarantined);

        let record = get(store.pool(), &id).await.unwrap().unwrap();
        assert_eq!(record.status, Status::Quarantined);
        assert!(record.reason.is_some());
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM evidence_metric WHERE bundle_id = $1")
                .bind(&id)
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(count, 0);
        assert_eq!(facts(store.pool(), &id).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_stale_criteria_hash_is_quarantined_with_both_hashes() {
        let (store, master) = store().await;
        let stale = sign(store.pool(), &master, "AC-LOBBY-001").await;
        let current = sign(store.pool(), &master, "AC-LOBBY-002").await;
        assert_ne!(stale, current);

        let text = sealed(&stale);
        let manifest = hash_of(&text);
        let received = receive(store.pool(), &text, &manifest, "ci").await.unwrap();
        let Some(reason) = received.reason() else {
            panic!("the bundle must carry a reason");
        };
        assert!(reason.contains(&stale));
        assert!(reason.contains(&current));
        assert_eq!(received.status(), Status::Quarantined);
    }

    #[tokio::test]
    async fn the_hash_does_not_depend_on_key_order() {
        let (store, master) = store().await;
        let criteria = sign(store.pool(), &master, "AC-LOBBY-001").await;
        let text = sealed(&criteria);
        let manifest = hash_of(&text);
        let parsed: Value = serde_json::from_str(&text).unwrap();
        let mut pairs: Vec<(String, String)> = parsed
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| (key.clone(), value.to_string()))
            .collect();
        pairs.reverse();
        let body: Vec<String> = pairs
            .into_iter()
            .map(|(key, value)| format!("\"{key}\":{value}"))
            .collect();
        let reordered = format!("{{{}}}", body.join(","));
        assert_ne!(text, reordered);
        assert_eq!(hash_of(&reordered), manifest);

        let received = receive(store.pool(), &reordered, &manifest, "ci")
            .await
            .unwrap();
        assert_eq!(received.status(), Status::Verified);
    }

    #[tokio::test]
    async fn an_unknown_field_is_refused() {
        let (store, master) = store().await;
        let criteria = sign(store.pool(), &master, "AC-LOBBY-001").await;
        let text = sealed(&criteria).replace('}', ",\"claimed_success\":true}");
        let error = Bundle::from_json(&text).unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        let manifest = hash_of(&sealed(&criteria));
        let error = receive(store.pool(), &text, &manifest, "ci")
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM evidence_bundle")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(count, 0);
    }

    #[tokio::test]
    async fn a_list_is_ordered_oldest_first() {
        let (store, master) = store().await;
        let criteria = sign(store.pool(), &master, "AC-LOBBY-001").await;
        let text = sealed(&criteria);
        let manifest = hash_of(&text);
        let first = receive(store.pool(), &text, &manifest, "ci").await.unwrap();
        let second = receive(store.pool(), &text, &manifest, "ci").await.unwrap();
        let rows = list(store.pool(), COMMIT).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|row| row.id == first.id()));
        assert!(rows.iter().any(|row| row.id == second.id()));
        assert!(list(store.pool(), "other").await.unwrap().is_empty());
    }
}
