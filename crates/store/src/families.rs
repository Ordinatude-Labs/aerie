//! The model family of every model that the hub knows.
//!
//! A family is a coarse identity of a model line. Two models of the same
//! family share their training and their blind spots. A reviewer from the
//! same family as the worker is therefore not an independent reviewer.
//!
//! # Fail closed
//!
//! `unknown` is not a wildcard. [`same_family`] treats `unknown` as the same
//! family as anything, because a family that is not known cannot prove that
//! two models differ. A model with no row has the family `unknown`, so a gap
//! in the registry refuses the review instead of allowing it.
//!
//! # Source of a family
//!
//! A family comes from provider metadata or from an owner override. The owner
//! wins: [`record`] never replaces an `owner_override` row with a
//! `provider_metadata` row. A caller that has no family cannot claim one, so
//! [`record`] stores `unknown` and the source `unknown` in that case.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{Row as SqlRow, SqlitePool};

/// The family value that means "not known".
pub const UNKNOWN: &str = "unknown";

/// Where a stored family came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    /// The provider reported the family for this model.
    ProviderMetadata,
    /// The owner declared the family for this model.
    OwnerOverride,
    /// No family is known for this model.
    Unknown,
}

impl Source {
    /// Every source that the schema accepts.
    pub const ALL: [Self; 3] = [Self::ProviderMetadata, Self::OwnerOverride, Self::Unknown];

    /// Returns the stored name of the source.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProviderMetadata => "provider_metadata",
            Self::OwnerOverride => "owner_override",
            Self::Unknown => "unknown",
        }
    }

    /// Returns the source for a stored name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Integrity`] for a name that the schema does not
    /// allow, which means that the row was edited by hand.
    pub fn from_stored(stored: &str) -> Result<Self> {
        match stored {
            "provider_metadata" => Ok(Self::ProviderMetadata),
            "owner_override" => Ok(Self::OwnerOverride),
            "unknown" => Ok(Self::Unknown),
            other => Err(AerieError::Integrity(format!(
                "the model family source {other} is not one that the schema allows"
            ))),
        }
    }
}

/// One row of the model family registry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Row {
    /// The model name.
    pub model: String,
    /// The family of the model, or [`UNKNOWN`].
    pub family: String,
    /// Where the family came from.
    pub source: Source,
    /// When the row was first written, in Unix seconds.
    pub created_at: i64,
}

/// The columns that [`Row`] needs, in the order of [`row_from`].
const COLUMNS: &str = "model, family, source, created_at";

fn row_from(row: &sqlx::sqlite::SqliteRow) -> Result<Row> {
    Ok(Row {
        model: row.try_get("model")?,
        family: row.try_get("family")?,
        source: Source::from_stored(&row.try_get::<String, _>("source")?)?,
        created_at: row.try_get("created_at")?,
    })
}

/// Returns the family to store for a caller value and the source it forces.
///
/// A missing or blank family becomes [`UNKNOWN`], and its source becomes
/// [`Source::Unknown`]. A caller cannot claim a family that it does not have.
fn normalise(family: Option<&str>, source: Source) -> (&str, Source) {
    match family.map(str::trim) {
        Some(value) if !value.is_empty() => (value, source),
        _ => (UNKNOWN, Source::Unknown),
    }
}

/// Records the family of one model.
///
/// The call inserts the row, or updates it when the model already has one. An
/// existing [`Source::OwnerOverride`] row is kept unless the new record is
/// also an owner override, because the owner wins over provider metadata and
/// over a record that knows nothing.
///
/// A `None` family or a blank family is stored as [`UNKNOWN`] with the source
/// [`Source::Unknown`].
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the model name is blank, and
/// [`AerieError::Storage`] when the write fails.
pub async fn record(
    pool: &SqlitePool,
    model: &str,
    family: Option<&str>,
    source: Source,
) -> Result<()> {
    let model = model.trim();
    if model.is_empty() {
        return Err(AerieError::Invalid(
            "a model family needs a model name".to_owned(),
        ));
    }
    let (family, source) = normalise(family, source);
    sqlx::query(
        "INSERT INTO model_family (model, family, source, created_at) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (model) DO UPDATE SET \
             family = excluded.family, \
             source = excluded.source \
         WHERE model_family.source != 'owner_override' \
            OR excluded.source = 'owner_override'",
    )
    .bind(model)
    .bind(family)
    .bind(source.as_str())
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns the family of one model.
///
/// A model with no row has the family [`UNKNOWN`].
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn family_of(pool: &SqlitePool, model: &str) -> Result<String> {
    let family: Option<String> =
        sqlx::query_scalar("SELECT family FROM model_family WHERE model = $1")
            .bind(model.trim())
            .fetch_optional(pool)
            .await?;
    Ok(family
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| UNKNOWN.to_owned()))
}

/// Returns true when two models share a family.
///
/// The result is true when the two families are equal, and true when either
/// family is [`UNKNOWN`]. This is the fail-closed direction: an unknown
/// family cannot show that two models differ, so the caller must treat the
/// two models as one family.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails.
pub async fn same_family(pool: &SqlitePool, one: &str, other: &str) -> Result<bool> {
    let one_family = family_of(pool, one).await?;
    let other_family = family_of(pool, other).await?;
    Ok(one_family == other_family || one_family == UNKNOWN || other_family == UNKNOWN)
}

/// Refuses a verifier that shares a family with the worker.
///
/// The call returns an error when [`same_family`] is true. It keeps the review
/// independent without a policy change, and it never lets an unknown family
/// pass.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the two models share a family,
/// and [`AerieError::Storage`] when a query fails.
pub async fn independent(pool: &SqlitePool, verifier: &str, worker: &str) -> Result<()> {
    if !same_family(pool, verifier, worker).await? {
        return Ok(());
    }
    let verifier_family = family_of(pool, verifier).await?;
    let worker_family = family_of(pool, worker).await?;
    Err(AerieError::PolicyDenied(format!(
        "verifier {verifier} is in family {verifier_family} and worker {worker} is in family \
         {worker_family}; the review is not independent"
    )))
}

/// Lists every model family row, in model order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &SqlitePool) -> Result<Vec<Row>> {
    let rows = sqlx::query(&format!(
        "SELECT {COLUMNS} FROM model_family ORDER BY model ASC"
    ))
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn store() -> Store {
        Store::open_memory().await.unwrap()
    }

    #[tokio::test]
    async fn a_record_with_no_family_stores_unknown() {
        let store = store().await;
        record(store.pool(), "model-one", None, Source::ProviderMetadata)
            .await
            .unwrap();
        assert_eq!(family_of(store.pool(), "model-one").await.unwrap(), UNKNOWN);
        let rows = list(store.pool()).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].family, UNKNOWN);
        assert_eq!(rows[0].source, Source::Unknown);
    }

    #[tokio::test]
    async fn a_blank_family_stores_unknown() {
        let store = store().await;
        record(
            store.pool(),
            "model-one",
            Some("   "),
            Source::OwnerOverride,
        )
        .await
        .unwrap();
        let rows = list(store.pool()).await.unwrap();
        assert_eq!(rows[0].family, UNKNOWN);
        assert_eq!(rows[0].source, Source::Unknown);
    }

    #[tokio::test]
    async fn provider_metadata_does_not_overwrite_an_owner_override() {
        let store = store().await;
        record(
            store.pool(),
            "model-one",
            Some("alpha"),
            Source::OwnerOverride,
        )
        .await
        .unwrap();
        record(
            store.pool(),
            "model-one",
            Some("beta"),
            Source::ProviderMetadata,
        )
        .await
        .unwrap();
        assert_eq!(family_of(store.pool(), "model-one").await.unwrap(), "alpha");
        let rows = list(store.pool()).await.unwrap();
        assert_eq!(rows[0].source, Source::OwnerOverride);
    }

    #[tokio::test]
    async fn provider_metadata_replaces_provider_metadata() {
        let store = store().await;
        record(
            store.pool(),
            "model-one",
            Some("alpha"),
            Source::ProviderMetadata,
        )
        .await
        .unwrap();
        record(
            store.pool(),
            "model-one",
            Some("beta"),
            Source::ProviderMetadata,
        )
        .await
        .unwrap();
        assert_eq!(family_of(store.pool(), "model-one").await.unwrap(), "beta");
    }

    #[tokio::test]
    async fn family_of_a_model_with_no_row_is_unknown() {
        let store = store().await;
        assert_eq!(family_of(store.pool(), "model-one").await.unwrap(), UNKNOWN);
    }

    #[tokio::test]
    async fn same_family_is_true_for_equal_families() {
        let store = store().await;
        record(
            store.pool(),
            "model-one",
            Some("alpha"),
            Source::ProviderMetadata,
        )
        .await
        .unwrap();
        record(
            store.pool(),
            "model-two",
            Some("alpha"),
            Source::ProviderMetadata,
        )
        .await
        .unwrap();
        assert!(
            same_family(store.pool(), "model-one", "model-two")
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn same_family_is_true_when_either_family_is_unknown() {
        let store = store().await;
        record(
            store.pool(),
            "model-one",
            Some("alpha"),
            Source::ProviderMetadata,
        )
        .await
        .unwrap();
        record(store.pool(), "model-two", None, Source::ProviderMetadata)
            .await
            .unwrap();
        assert!(
            same_family(store.pool(), "model-one", "model-two")
                .await
                .unwrap()
        );
        assert!(
            same_family(store.pool(), "model-two", "model-one")
                .await
                .unwrap()
        );
        assert!(
            same_family(store.pool(), "model-one", "model-three")
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn same_family_is_false_for_two_different_known_families() {
        let store = store().await;
        record(
            store.pool(),
            "model-one",
            Some("alpha"),
            Source::ProviderMetadata,
        )
        .await
        .unwrap();
        record(
            store.pool(),
            "model-two",
            Some("beta"),
            Source::ProviderMetadata,
        )
        .await
        .unwrap();
        assert!(
            !same_family(store.pool(), "model-one", "model-two")
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn independent_refuses_with_both_models_and_families_in_the_message() {
        let store = store().await;
        record(
            store.pool(),
            "model-one",
            Some("alpha"),
            Source::ProviderMetadata,
        )
        .await
        .unwrap();
        record(
            store.pool(),
            "model-two",
            Some("alpha"),
            Source::ProviderMetadata,
        )
        .await
        .unwrap();
        let error = independent(store.pool(), "model-one", "model-two")
            .await
            .unwrap_err();
        let AerieError::PolicyDenied(message) = error else {
            panic!("expected a policy denial");
        };
        for part in ["model-one", "model-two", "alpha"] {
            assert!(
                message.contains(part),
                "the message must name {part}: {message}"
            );
        }
        assert_eq!(
            independent(store.pool(), "model-two", "model-one")
                .await
                .unwrap_err()
                .code(),
            "policy_denied"
        );
    }

    #[tokio::test]
    async fn a_triage_model_in_the_worker_family_is_refused() {
        let store = store().await;
        // The worker family is not in the bundle, so the registry is the only
        // place that can tell the two apart.
        record(
            store.pool(),
            "model-one",
            Some("alpha"),
            Source::ProviderMetadata,
        )
        .await
        .unwrap();
        record(
            store.pool(),
            "model-two",
            Some("alpha"),
            Source::ProviderMetadata,
        )
        .await
        .unwrap();
        assert!(
            independent(store.pool(), "model-two", "model-one")
                .await
                .is_err()
        );

        record(
            store.pool(),
            "model-two",
            Some("beta"),
            Source::ProviderMetadata,
        )
        .await
        .unwrap();
        assert!(
            independent(store.pool(), "model-two", "model-one")
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn a_triage_model_with_an_unknown_family_is_refused() {
        let store = store().await;
        record(
            store.pool(),
            "model-one",
            Some("alpha"),
            Source::ProviderMetadata,
        )
        .await
        .unwrap();
        record(store.pool(), "model-two", None, Source::ProviderMetadata)
            .await
            .unwrap();
        assert!(
            independent(store.pool(), "model-two", "model-one")
                .await
                .is_err()
        );
        assert!(
            independent(store.pool(), "model-one", "model-two")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_record_needs_a_model_name() {
        let store = store().await;
        let error = record(store.pool(), "  ", Some("alpha"), Source::OwnerOverride)
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
    }

    #[test]
    fn an_unknown_stored_source_is_an_integrity_error() {
        assert!(matches!(
            Source::from_stored("vendor_note"),
            Err(AerieError::Integrity(_))
        ));
    }
}
