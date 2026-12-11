//! A day's spend that is out of line with the days before it.
//!
//! Cost caps are a ceiling, not an alarm. A cap is set high enough that ordinary work never touches
//! it, which means a runaway loop or a model that started charging ten times its old rate stays
//! inside the cap for as long as the month lasts. This module compares a day against the days
//! before it and reports the difference once.
//!
//! # The baseline is arithmetic a person can check
//!
//! The baseline is the mean of the previous [`WINDOW_DAYS`] days that had any spend. A median would
//! resist a single wild day better and is harder to explain; a mean over a bounded window is a
//! sentence an operator can reproduce with a calculator, which matters more for a number that
//! leads to a decision about money.
//!
//! # A report is written once
//!
//! The sweep runs repeatedly. The primary key of `cost_anomaly_reports` is `(provider, day)`, so the
//! second run finds the row and reports nothing, and an operator is not woken every five minutes
//! for the same day. That is the same rule the escalation sweep uses for a review that is overdue.

use aerie_core::{Result, now_unix};
use sqlx::{AnyPool, Row};

/// How many days the baseline averages.
///
/// Two weeks is long enough that one flat Sunday does not move it much and short enough that a
/// price change last month has washed out.
pub const WINDOW_DAYS: i64 = 14;

/// How many times the baseline a day must be before it is reported.
///
/// Three is deliberately blunt. A tighter multiplier reports ordinary variation and teaches an
/// operator to ignore the report, and an alarm nobody reads costs more than the day it missed.
pub const MULTIPLIER_PERCENT: i64 = 300;

/// The smallest daily spend that can be reported, in millionths of a dollar.
///
/// Ten dollars: below that a ratio is arithmetic on noise, and a first day of use is not a finding.
pub const FLOOR_MICROS: i64 = 10_000_000;

/// What one provider spent on one day and what the days before it spent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Spend {
    /// The day, as `YYYY-MM-DD`.
    pub day: String,
    /// What the day cost, in millionths of a dollar.
    pub spent_micros: i64,
    /// The mean of the previous days, in millionths of a dollar.
    pub baseline_micros: i64,
    /// How many days the baseline averaged. Zero means there is nothing to compare with.
    pub baseline_days: i64,
}

/// The outcome of one comparison.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    /// Nothing to report, and why not, so a caller can say why it said nothing.
    Quiet(Quiet),
    /// The day is out of line.
    Anomalous {
        /// The day's spend as a percentage of the baseline.
        ratio_percent: i64,
    },
}

/// Why a comparison reported nothing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Quiet {
    /// The day is below the floor: a ratio on a few cents is noise.
    BelowFloor,
    /// There are no earlier days to compare with.
    NoBaseline,
    /// The day is within the multiplier.
    WithinRange,
}

impl Quiet {
    /// The reason as a person reads it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BelowFloor => "the day is below the floor",
            Self::NoBaseline => "there is no earlier day to compare with",
            Self::WithinRange => "the day is within its baseline",
        }
    }
}

/// Compares one day with its baseline.
///
/// The order matters: the floor is checked first, because a day of two cents against a baseline of
/// half a cent is a ratio of four hundred percent and an operator cannot do anything with it.
#[must_use]
pub fn judge(spend: &Spend, floor_micros: i64, multiplier_percent: i64) -> Decision {
    if spend.spent_micros < floor_micros {
        return Decision::Quiet(Quiet::BelowFloor);
    }
    if spend.baseline_days == 0 || spend.baseline_micros <= 0 {
        return Decision::Quiet(Quiet::NoBaseline);
    }
    // Integer arithmetic, rounded down, so the comparison cannot report a ratio the stored numbers
    // do not support.
    let ratio_percent = spend
        .spent_micros
        .saturating_mul(100)
        .saturating_div(spend.baseline_micros);
    if ratio_percent < multiplier_percent {
        return Decision::Quiet(Quiet::WithinRange);
    }
    Decision::Anomalous { ratio_percent }
}

/// One provider's spend for a day, with the baseline it is judged against.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails.
pub async fn spend(pool: &AnyPool, provider_id: &str, day: &str) -> Result<Spend> {
    let spent: i64 = sqlx::query_scalar(
        "SELECT CAST(COALESCE(SUM(u.cost_micros), 0) AS BIGINT) \
         FROM grant_usage u JOIN provider_grants g ON g.id = u.grant_id \
         WHERE g.provider_id = $1 AND u.day = $2",
    )
    .bind(provider_id)
    .bind(day)
    .fetch_one(pool)
    .await?;
    let row = sqlx::query(
        "SELECT CAST(COALESCE(AVG(day_total), 0) AS BIGINT) AS baseline, COUNT(*) AS days \
         FROM (SELECT u.day AS day, SUM(u.cost_micros) AS day_total \
               FROM grant_usage u JOIN provider_grants g ON g.id = u.grant_id \
               WHERE g.provider_id = $1 AND u.day < $2 \
               GROUP BY u.day ORDER BY u.day DESC LIMIT $3) AS recent",
    )
    .bind(provider_id)
    .bind(day)
    .bind(WINDOW_DAYS)
    .fetch_one(pool)
    .await?;
    Ok(Spend {
        day: day.to_owned(),
        spent_micros: spent,
        baseline_micros: row.try_get("baseline")?,
        baseline_days: row.try_get("days")?,
    })
}

/// One report, as it was written.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Anomaly {
    /// The provider's name, for the person reading the report.
    pub provider: String,
    /// The day.
    pub day: String,
    /// What the day cost.
    pub spent_micros: i64,
    /// The mean of the days before it.
    pub baseline_micros: i64,
    /// The day as a percentage of the baseline.
    pub ratio_percent: i64,
}

impl Anomaly {
    /// One line for a terminal or a notification.
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "{} spent {} micros on {}, {} percent of the {} it usually spends",
            self.provider, self.spent_micros, self.day, self.ratio_percent, self.baseline_micros
        )
    }
}

/// Compares every provider's spend for one day, records the new findings, and returns them.
///
/// A finding already recorded is not returned: the sweep runs repeatedly and an operator is woken
/// once per day and provider.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails.
pub async fn sweep(pool: &AnyPool, day: &str) -> Result<Vec<Anomaly>> {
    let providers = sqlx::query("SELECT id, name FROM model_providers ORDER BY name")
        .fetch_all(pool)
        .await?;
    let mut found = Vec::new();
    for provider in &providers {
        let id: String = provider.try_get("id")?;
        let name: String = provider.try_get("name")?;
        let spend = spend(pool, &id, day).await?;
        let Decision::Anomalous { ratio_percent } = judge(&spend, FLOOR_MICROS, MULTIPLIER_PERCENT)
        else {
            continue;
        };
        // The insert is the claim: `rows_affected == 0` means this day was already reported, and a
        // second report of the same day would be the alarm an operator learns to ignore.
        let inserted = sqlx::query(
            "INSERT INTO cost_anomaly_reports \
             (provider_id, day, spent_micros, baseline_micros, ratio_percent, reported_at) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (provider_id, day) DO NOTHING",
        )
        .bind(&id)
        .bind(day)
        .bind(spend.spent_micros)
        .bind(spend.baseline_micros)
        .bind(ratio_percent)
        .bind(now_unix())
        .execute(pool)
        .await?
        .rows_affected();
        if inserted == 0 {
            continue;
        }
        found.push(Anomaly {
            provider: name,
            day: day.to_owned(),
            spent_micros: spend.spent_micros,
            baseline_micros: spend.baseline_micros,
            ratio_percent,
        });
    }
    Ok(found)
}

/// Returns the reports for one day or month.
///
/// `day` is matched as a prefix: `2026-11` lists the month, `2026-11-07` the day.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn reports(pool: &AnyPool, day: &str) -> Result<Vec<Anomaly>> {
    let rows = sqlx::query(
        "SELECT p.name, r.day, r.spent_micros, r.baseline_micros, r.ratio_percent \
         FROM cost_anomaly_reports r JOIN model_providers p ON p.id = r.provider_id \
         WHERE r.day = $1 OR r.day LIKE $2 ORDER BY r.day DESC, p.name",
    )
    .bind(day)
    .bind(format!("{day}%"))
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(Anomaly {
                provider: row.try_get("name")?,
                day: row.try_get("day")?,
                spent_micros: row.try_get("spent_micros")?,
                baseline_micros: row.try_get("baseline_micros")?,
                ratio_percent: row.try_get("ratio_percent")?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    fn spend_of(day: &str, spent: i64, baseline: i64, days: i64) -> Spend {
        Spend {
            day: day.to_owned(),
            spent_micros: spent,
            baseline_micros: baseline,
            baseline_days: days,
        }
    }

    #[test]
    fn a_day_inside_its_baseline_is_quiet_and_says_which_reason_applied() {
        let quiet = judge(
            &spend_of("2026-11-07", 20_000_000, 10_000_000, 5),
            FLOOR_MICROS,
            300,
        );
        assert_eq!(quiet, Decision::Quiet(Quiet::WithinRange));
        // Below the floor, a large ratio is still noise: two cents against half a cent is 400%.
        let floor = judge(&spend_of("2026-11-07", 200, 50, 5), FLOOR_MICROS, 300);
        assert_eq!(floor, Decision::Quiet(Quiet::BelowFloor));
        // No earlier day is not an anomaly; it is a first day.
        let empty = judge(&spend_of("2026-11-07", 50_000_000, 0, 0), FLOOR_MICROS, 300);
        assert_eq!(empty, Decision::Quiet(Quiet::NoBaseline));
    }

    #[test]
    fn a_day_three_times_its_baseline_is_reported_with_the_ratio() {
        let found = judge(
            &spend_of("2026-11-07", 30_000_000, 10_000_000, 9),
            FLOOR_MICROS,
            300,
        );
        assert_eq!(found, Decision::Anomalous { ratio_percent: 300 });
        // Just under the multiplier is quiet; the boundary is not a rounding matter.
        let under = judge(
            &spend_of("2026-11-07", 29_999_999, 10_000_000, 9),
            FLOOR_MICROS,
            300,
        );
        assert_eq!(under, Decision::Quiet(Quiet::WithinRange));
    }

    /// A store with one provider and one grant to charge.
    async fn store_with_grant() -> (Store, String, String) {
        let store = Store::open_memory().await.unwrap();
        let owner = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let grantor = owner.user_id.to_string();
        let team = crate::teams::create(store.pool(), "Lab", "lab", &grantor)
            .await
            .unwrap();
        let provider = crate::providers::add(
            store.pool(),
            Some(&grantor),
            "cloud",
            crate::providers::Kind::OpenAICompatible,
            crate::providers::ReasoningDialect::OpenAi,
            "https://api.example/v1",
            "sealed",
            &["big".to_owned()],
        )
        .await
        .unwrap();
        let grant = crate::grants::grant(
            store.pool(),
            &crate::grants::NewGrant {
                grantor: &grantor,
                provider_name: "cloud",
                grantee: crate::grants::Grantee::Team(&team),
                models: &["big".to_owned()],
                purposes: &[crate::grants::Purpose::General],
                caps: crate::grants::Caps {
                    tokens_per_day: None,
                    tokens_per_month: None,
                    micros_per_month: Some(1_000_000_000),
                },
                expires_at: aerie_core::now_unix() + 86_400,
            },
        )
        .await
        .unwrap();
        (store, provider, grant)
    }

    async fn charge_day(pool: &AnyPool, grant: &str, provider_id: &str, day: &str, micros: i64) {
        sqlx::query(
            "INSERT INTO grant_usage (grant_id, day, tokens, cost_micros) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (grant_id, day) DO UPDATE SET \
             tokens = grant_usage.tokens + $3, cost_micros = grant_usage.cost_micros + $4",
        )
        .bind(grant)
        .bind(day)
        .bind(micros / 1_000)
        .bind(micros)
        .execute(pool)
        .await
        .unwrap();
        let _ = provider_id;
    }

    #[tokio::test]
    async fn a_sweep_reports_one_day_once_and_names_the_provider() {
        let (store, provider, grant) = store_with_grant().await;
        for day in ["2026-11-01", "2026-11-02", "2026-11-03"] {
            charge_day(store.pool(), &grant, &provider, day, 20_000_000).await;
        }
        charge_day(store.pool(), &grant, &provider, "2026-11-04", 90_000_000).await;

        let found = sweep(store.pool(), "2026-11-04").await.unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].provider, "cloud");
        assert_eq!(found[0].ratio_percent, 450);
        assert!(found[0].summary().contains("450 percent"));

        // The second sweep finds the day already reported and reports nothing.
        let again = sweep(store.pool(), "2026-11-04").await.unwrap();
        assert!(again.is_empty(), "the same day was reported twice");
        assert_eq!(reports(store.pool(), "2026-11").await.unwrap().len(), 1);

        // A quiet day is not recorded at all.
        let quiet = sweep(store.pool(), "2026-11-02").await.unwrap();
        assert!(quiet.is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn a_first_day_and_a_tiny_day_produce_no_report() {
        let (store, provider, grant) = store_with_grant().await;
        charge_day(store.pool(), &grant, &provider, "2026-11-04", 90_000_000).await;
        assert!(
            sweep(store.pool(), "2026-11-04").await.unwrap().is_empty(),
            "a day with nothing before it is not an anomaly"
        );
        for day in ["2026-11-01", "2026-11-02"] {
            charge_day(store.pool(), &grant, &provider, day, 1_000).await;
        }
        charge_day(store.pool(), &grant, &provider, "2026-11-03", 4_000).await;
        assert!(
            sweep(store.pool(), "2026-11-03").await.unwrap().is_empty(),
            "four micros against one is a ratio on noise"
        );
        store.close().await;
    }
}
