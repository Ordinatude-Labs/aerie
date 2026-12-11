//! Where a provider processes a call, and what it promises about it.
//!
//! A cost router answers "what is cheapest". It does not answer "may this call go there", and the
//! two questions have different answers: the cheapest model in a region the work may not leave is
//! not a candidate at all. This module is the record of what each provider says about its
//! processing, and the comparison that a route uses to exclude one.
//!
//! # A missing row is not a pass
//!
//! A provider with no row has made no statement. A requirement is satisfied by a stored statement
//! and by nothing else, so a provider nobody has described is excluded and the refusal says *that*:
//! "no residency record", not "the region is wrong". An operator who reads the second sentence goes
//! looking for a typo.
//!
//! # The region is a label
//!
//! [`Region`] is stored as text and compared as text. The build knows three labels and does not
//! claim they are the whole taxonomy: `eu`, `us`, and `local`. Any other label is stored and
//! compared like them, because deciding what regions exist is a policy question the operator owns.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// A region label that this build names.
///
/// The label is a `&'static str` because a comparison is all it is used for; anything else is
/// [`Region::Other`] and is carried as it was typed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Region {
    /// The European Union.
    Eu,
    /// The United States.
    Us,
    /// This machine: a loopback provider, where nothing leaves the host.
    Local,
    /// A label this build does not know, carried as written.
    Other(&'static str),
}

impl Region {
    /// The usual labels, for a prompt and a help line.
    pub const NAMED: [&'static str; 3] = ["eu", "us", "local"];

    /// Parses a stored or typed label. A label is compared case-insensitively and trimmed.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" => None,
            "eu" => Some(Self::Eu),
            "us" => Some(Self::Us),
            "local" => Some(Self::Local),
            _ => None,
        }
    }

    /// The label as it is stored.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Eu => "eu",
            Self::Us => "us",
            Self::Local => "local",
            Self::Other(label) => label,
        }
    }
}

/// What one provider says about where and how it processes a call.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Record {
    /// The provider's own label for where it processes.
    pub region: String,
    /// True when the provider states it does not train on the data.
    pub no_training: bool,
    /// The provider's retention statement, in its own words. Displayed, never parsed.
    pub retention_hint: Option<String>,
    /// Where this statement came from, for a person reading it.
    pub source: Option<String>,
}

/// What one call requires of the provider that answers it.
///
/// An empty requirement admits every provider, which is what an installation that has described
/// nothing gets: the filter is off until somebody turns it on.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Requirement {
    /// The region the work may be processed in. Empty admits any region.
    pub region: Option<String>,
    /// True when the provider must state that it does not train on the data.
    pub no_training: bool,
}

impl Requirement {
    /// Returns true when nothing is required.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.region.is_none() && !self.no_training
    }

    /// Returns why a candidate fails this requirement, or `None` when it passes.
    ///
    /// The sentence names what is missing, because the two ways to fail need different work: a
    /// provider with no record needs somebody to write one, and a provider with a record needs a
    /// different provider.
    ///
    /// `label` is how the caller names the thing being refused. A route passes `provider/model`,
    /// because the same provider can serve a model that is allowed and one that is not, and a
    /// sentence that names only the provider sends the reader to the wrong row.
    #[must_use]
    pub fn fails(&self, label: &str, record: Option<&Record>) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let Some(record) = record else {
            return Some(format!(
                "{label}: no residency record, and this call requires one"
            ));
        };
        if let Some(wanted) = self.region.as_deref()
            && !record.region.trim().eq_ignore_ascii_case(wanted.trim())
        {
            return Some(format!(
                "{label}: processes in {:?}, and this call requires {wanted:?}",
                record.region
            ));
        }
        if self.no_training && !record.no_training {
            return Some(format!(
                "{label}: does not state that it does not train on the data"
            ));
        }
        None
    }
}

/// Stores what one provider says about its processing.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the region is empty, and [`AerieError::NotFound`] when the
/// provider is not there.
pub async fn set(pool: &AnyPool, provider_id: &str, record: &Record) -> Result<()> {
    let region = record.region.trim();
    if region.is_empty() {
        return Err(AerieError::Invalid(
            "a residency record names a region; use eu, us, local, or your own label".to_owned(),
        ));
    }
    if region.len() > 64 {
        return Err(AerieError::Invalid(
            "a region label is at most 64 characters".to_owned(),
        ));
    }
    let exists: Option<String> = sqlx::query_scalar("SELECT id FROM model_providers WHERE id = $1")
        .bind(provider_id)
        .fetch_optional(pool)
        .await?;
    if exists.is_none() {
        return Err(AerieError::NotFound(format!("provider {provider_id}")));
    }
    sqlx::query(
        "INSERT INTO provider_residency \
         (provider_id, region, no_training, retention_hint, source, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (provider_id) DO UPDATE SET region = $2, no_training = $3, \
         retention_hint = $4, source = $5, updated_at = $6",
    )
    .bind(provider_id)
    .bind(region)
    .bind(i64::from(record.no_training))
    .bind(record.retention_hint.as_deref())
    .bind(record.source.as_deref())
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns what one provider says, or `None` when it has said nothing.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn get(pool: &AnyPool, provider_id: &str) -> Result<Option<Record>> {
    let row = sqlx::query(
        "SELECT region, no_training, retention_hint, source FROM provider_residency \
         WHERE provider_id = $1",
    )
    .bind(provider_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let no_training: i64 = row.try_get("no_training")?;
    Ok(Some(Record {
        region: row.try_get("region")?,
        no_training: no_training != 0,
        retention_hint: row.try_get("retention_hint")?,
        source: row.try_get("source")?,
    }))
}

/// Returns every provider that has said something, by provider name.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read.
pub async fn list(pool: &AnyPool) -> Result<Vec<(String, Record)>> {
    let rows = sqlx::query(
        "SELECT p.name, r.region, r.no_training, r.retention_hint, r.source \
         FROM provider_residency r JOIN model_providers p ON p.id = r.provider_id \
         ORDER BY p.name",
    )
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let no_training: i64 = row.try_get("no_training")?;
            Ok((
                row.try_get("name")?,
                Record {
                    region: row.try_get("region")?,
                    no_training: no_training != 0,
                    retention_hint: row.try_get("retention_hint")?,
                    source: row.try_get("source")?,
                },
            ))
        })
        .collect()
}

/// Removes one provider's statement, so a requirement excludes it again.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the provider has no record.
pub async fn clear(pool: &AnyPool, provider_id: &str) -> Result<()> {
    let affected = sqlx::query("DELETE FROM provider_residency WHERE provider_id = $1")
        .bind(provider_id)
        .execute(pool)
        .await?
        .rows_affected();
    if affected == 0 {
        return Err(AerieError::NotFound(format!(
            "a residency record for provider {provider_id}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    async fn store_with_provider() -> (Store, String) {
        let store = Store::open_memory().await.unwrap();
        let owner = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let id = crate::providers::add(
            store.pool(),
            Some(&owner.user_id.to_string()),
            "cloud",
            crate::providers::Kind::OpenAICompatible,
            crate::providers::ReasoningDialect::OpenAi,
            "https://api.example/v1",
            "sealed",
            &["big".to_owned()],
        )
        .await
        .unwrap();
        (store, id)
    }

    #[tokio::test]
    async fn a_record_is_stored_read_back_and_cleared() {
        let (store, id) = store_with_provider().await;
        assert!(get(store.pool(), &id).await.unwrap().is_none());
        set(
            store.pool(),
            &id,
            &Record {
                region: "eu".to_owned(),
                no_training: true,
                retention_hint: Some("deleted after 30 days".to_owned()),
                source: Some("the provider's data page".to_owned()),
            },
        )
        .await
        .unwrap();
        let record = get(store.pool(), &id).await.unwrap().expect("a record");
        assert_eq!(record.region, "eu");
        assert!(record.no_training);
        assert_eq!(
            record.retention_hint.as_deref(),
            Some("deleted after 30 days")
        );

        // A second set replaces the first rather than adding a row.
        set(
            store.pool(),
            &id,
            &Record {
                region: "us".to_owned(),
                ..Record::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(list(store.pool()).await.unwrap().len(), 1);
        assert_eq!(get(store.pool(), &id).await.unwrap().unwrap().region, "us");

        clear(store.pool(), &id).await.unwrap();
        assert!(get(store.pool(), &id).await.unwrap().is_none());
        let refused = clear(store.pool(), &id).await.unwrap_err();
        assert_eq!(refused.code(), "not_found");
        store.close().await;
    }

    #[tokio::test]
    async fn a_requirement_names_the_provider_that_has_no_record() {
        let requirement = Requirement {
            region: Some("eu".to_owned()),
            no_training: true,
        };
        let none = requirement.fails("cloud", None).expect("no record fails");
        assert!(none.contains("no residency record"), "{none}");

        let wrong_region = requirement
            .fails(
                "cloud",
                Some(&Record {
                    region: "us".to_owned(),
                    no_training: true,
                    ..Record::default()
                }),
            )
            .expect("a wrong region fails");
        assert!(wrong_region.contains("\"us\""), "{wrong_region}");

        let trains = requirement
            .fails(
                "cloud",
                Some(&Record {
                    region: "eu".to_owned(),
                    no_training: false,
                    ..Record::default()
                }),
            )
            .expect("training fails");
        assert!(trains.contains("does not state"), "{trains}");

        let passes = Record {
            region: "EU".to_owned(),
            no_training: true,
            ..Record::default()
        };
        assert!(requirement.fails("cloud", Some(&passes)).is_none());

        // An empty requirement admits everything, including a provider that has said nothing.
        assert!(Requirement::default().fails("cloud", None).is_none());
        assert!(Requirement::default().is_empty());
    }

    #[tokio::test]
    async fn a_region_is_trimmed_and_a_blank_one_is_refused() {
        let (store, id) = store_with_provider().await;
        let refused = set(
            store.pool(),
            &id,
            &Record {
                region: "   ".to_owned(),
                ..Record::default()
            },
        )
        .await
        .unwrap_err();
        assert_eq!(refused.code(), "invalid");
        set(
            store.pool(),
            &id,
            &Record {
                region: "  apac  ".to_owned(),
                ..Record::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            get(store.pool(), &id).await.unwrap().unwrap().region,
            "apac",
            "a label this build does not know is still stored, as written"
        );
        store.close().await;
    }
}
