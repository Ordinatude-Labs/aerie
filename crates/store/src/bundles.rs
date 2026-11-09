//! Policy and prompt bundle versions, and the run record.
//!
//! A run records the bundle version and hash that it used. A run without a
//! version cannot be audited, so this module refuses to start one.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// The status of a bundle row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BundleStatus {
    /// Written, not applied.
    Draft,
    /// In force.
    Applied,
    /// Out of force.
    Retired,
}

impl BundleStatus {
    /// Returns the stored text.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Applied => "applied",
            Self::Retired => "retired",
        }
    }
}

/// One bundle version.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BundleRef {
    /// The row identifier.
    pub id: String,
    /// The bundle name.
    pub name: String,
    /// The bundle version.
    pub version: String,
    /// The content hash, in hex.
    pub sha256: String,
}

/// Records a policy bundle version.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] on a duplicate name and version or a failed
/// insert.
pub async fn record_policy_bundle(
    pool: &AnyPool,
    name: &str,
    version: &str,
    sha256: &str,
    status: BundleStatus,
) -> Result<String> {
    record(pool, "policy_bundles", name, version, sha256, status).await
}

/// Records a prompt bundle version.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] on a duplicate name and version or a failed
/// insert.
pub async fn record_prompt_bundle(
    pool: &AnyPool,
    name: &str,
    version: &str,
    sha256: &str,
    status: BundleStatus,
) -> Result<String> {
    record(pool, "prompt_bundles", name, version, sha256, status).await
}

async fn record(
    pool: &AnyPool,
    table: &str,
    name: &str,
    version: &str,
    sha256: &str,
    status: BundleStatus,
) -> Result<String> {
    if name.is_empty() || version.is_empty() || sha256.len() != 64 {
        return Err(AerieError::Invalid(
            "a bundle needs a name, a version, and a SHA-256".to_owned(),
        ));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let sql = format!(
        "INSERT INTO {table} (id, name, version, manifest_sha256, status) VALUES ($1, $2, $3, $4, $5)"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&id)
        .bind(name)
        .bind(version)
        .bind(sha256)
        .bind(status.as_str())
        .execute(pool)
        .await?;
    Ok(id)
}

/// Looks up the applied bundle by name.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no applied bundle exists.
pub async fn applied_policy_bundle(pool: &AnyPool, name: &str) -> Result<BundleRef> {
    applied(pool, "policy_bundles", name).await
}

/// Looks up the applied prompt bundle by name.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no applied bundle exists.
pub async fn applied_prompt_bundle(pool: &AnyPool, name: &str) -> Result<BundleRef> {
    applied(pool, "prompt_bundles", name).await
}

async fn applied(pool: &AnyPool, table: &str, name: &str) -> Result<BundleRef> {
    let sql = format!(
        "SELECT id, name, version, manifest_sha256 FROM {table} WHERE name = $1 AND status = 'applied' ORDER BY applied_at DESC LIMIT 1"
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(name)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("applied bundle {name}")))?;
    Ok(BundleRef {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        version: row.try_get("version")?,
        sha256: row.try_get("manifest_sha256")?,
    })
}

/// Starts a run and pins the bundle versions.
///
/// The function looks up both applied bundles, checks that the caller passed
/// the same versions, and writes the run row.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when a bundle is not applied, and
/// [`AerieError::Invalid`] when a version does not match.
pub async fn start_run(
    pool: &AnyPool,
    conversation_id: Option<&str>,
    policy: (&str, &str),
    prompt: (&str, &str),
) -> Result<String> {
    let policy_bundle = applied_policy_bundle(pool, policy.0).await?;
    let prompt_bundle = applied_prompt_bundle(pool, prompt.0).await?;
    if policy_bundle.version != policy.1 {
        return Err(AerieError::Invalid(format!(
            "policy bundle {} is at version {}, not {}",
            policy.0, policy_bundle.version, policy.1
        )));
    }
    if prompt_bundle.version != prompt.1 {
        return Err(AerieError::Invalid(format!(
            "prompt bundle {} is at version {}, not {}",
            prompt.0, prompt_bundle.version, prompt.1
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO runs (id, conversation_id, policy_bundle_id, policy_bundle_version, \
         policy_bundle_sha256, prompt_bundle_id, prompt_bundle_version, prompt_bundle_sha256, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(&id)
    .bind(conversation_id)
    .bind(&policy_bundle.id)
    .bind(&policy_bundle.version)
    .bind(&policy_bundle.sha256)
    .bind(&prompt_bundle.id)
    .bind(&prompt_bundle.version)
    .bind(&prompt_bundle.sha256)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    fn sha(seed: char) -> String {
        seed.to_string().repeat(64)
    }

    #[tokio::test]
    async fn a_run_records_both_versions() {
        let store = Store::open_memory().await.unwrap();
        record_policy_bundle(
            store.pool(),
            "default",
            "1.0.0",
            &sha('a'),
            BundleStatus::Applied,
        )
        .await
        .unwrap();
        record_prompt_bundle(
            store.pool(),
            "planner",
            "1.0.0",
            &sha('b'),
            BundleStatus::Applied,
        )
        .await
        .unwrap();
        let run = start_run(
            store.pool(),
            None,
            ("default", "1.0.0"),
            ("planner", "1.0.0"),
        )
        .await
        .unwrap();
        let row = sqlx::query(
            "SELECT policy_bundle_version, prompt_bundle_version, policy_bundle_sha256 \
             FROM runs WHERE id = $1",
        )
        .bind(&run)
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(
            row.try_get::<String, _>("policy_bundle_version").unwrap(),
            "1.0.0"
        );
        assert_eq!(
            row.try_get::<String, _>("prompt_bundle_version").unwrap(),
            "1.0.0"
        );
        assert_eq!(
            row.try_get::<String, _>("policy_bundle_sha256").unwrap(),
            sha('a')
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_version_mismatch_is_refused() {
        let store = Store::open_memory().await.unwrap();
        record_policy_bundle(
            store.pool(),
            "default",
            "1.0.0",
            &sha('a'),
            BundleStatus::Applied,
        )
        .await
        .unwrap();
        record_prompt_bundle(
            store.pool(),
            "planner",
            "1.0.0",
            &sha('b'),
            BundleStatus::Applied,
        )
        .await
        .unwrap();
        assert!(
            start_run(
                store.pool(),
                None,
                ("default", "9.9.9"),
                ("planner", "1.0.0")
            )
            .await
            .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_draft_bundle_is_not_a_run_source() {
        let store = Store::open_memory().await.unwrap();
        record_policy_bundle(
            store.pool(),
            "default",
            "1.0.0",
            &sha('a'),
            BundleStatus::Draft,
        )
        .await
        .unwrap();
        record_prompt_bundle(
            store.pool(),
            "planner",
            "1.0.0",
            &sha('b'),
            BundleStatus::Applied,
        )
        .await
        .unwrap();
        assert!(
            start_run(
                store.pool(),
                None,
                ("default", "1.0.0"),
                ("planner", "1.0.0")
            )
            .await
            .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_duplicate_version_is_refused() {
        let store = Store::open_memory().await.unwrap();
        record_policy_bundle(
            store.pool(),
            "default",
            "1.0.0",
            &sha('a'),
            BundleStatus::Applied,
        )
        .await
        .unwrap();
        assert!(
            record_policy_bundle(
                store.pool(),
                "default",
                "1.0.0",
                &sha('a'),
                BundleStatus::Applied
            )
            .await
            .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_invalid_hash_is_refused() {
        let store = Store::open_memory().await.unwrap();
        assert!(
            record_policy_bundle(
                store.pool(),
                "default",
                "1.0.0",
                "short",
                BundleStatus::Applied
            )
            .await
            .is_err()
        );
        store.close().await;
    }
}
