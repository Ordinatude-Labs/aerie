//! Model prices: what one call costs, so a cost cap can be a cap.
//!
//! A grant carries a monthly cost cap in millionths of a dollar, and until a price
//! exists the charge passes zero for it; that makes the cap a column nobody can
//! reach. This module is the missing input.
//!
//! # Integers, not floats
//!
//! A price is millionths of a dollar per million tokens, and a cost is computed with
//! one multiply and one divide over integers. `aerie_llm::Pricing` uses `f64`
//! because it is a published price and the arithmetic there is for display. Here the
//! answer is added to a column and compared with a cap, and a float that rounds down
//! by a fraction on every call is a cap that is passed slowly.
//!
//! # Unpriced is not free
//!
//! A model with no row has no price. [`cost_micros`] returns `None` for it, and the
//! caller records the call as unpriced. Recording it as zero would make an unpriced
//! model indistinguishable from a free one in the only place that spends money.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// What one million tokens cost, in millionths of a dollar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Price {
    /// Input tokens, per million.
    pub input_micros_per_million: i64,
    /// Output tokens, per million.
    pub output_micros_per_million: i64,
    /// A discount in whole percent.
    pub discount_percent: i64,
}

impl Price {
    /// Returns the cost of a call in millionths of a dollar.
    ///
    /// The multiply is done in `i128`, so a very large token count on an expensive
    /// model cannot overflow before the divide.
    #[must_use]
    pub fn cost_micros(self, input_tokens: i64, output_tokens: i64) -> i64 {
        let input = i128::from(input_tokens) * i128::from(self.input_micros_per_million);
        let output = i128::from(output_tokens) * i128::from(self.output_micros_per_million);
        let base = (input + output) / 1_000_000;
        let discount = i128::from(self.discount_percent.clamp(0, 100));
        let charged = base * (100 - discount) / 100;
        i64::try_from(charged).unwrap_or(i64::MAX)
    }
}

/// Sets the price of one model on one provider.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a negative price or a discount outside zero to
/// a hundred, and [`AerieError::NotFound`] when the provider is not there.
pub async fn set(pool: &AnyPool, provider_id: &str, model: &str, price: Price) -> Result<()> {
    let model = model.trim();
    if model.is_empty() {
        return Err(AerieError::Invalid("a price names a model".to_owned()));
    }
    if price.input_micros_per_million < 0 || price.output_micros_per_million < 0 {
        return Err(AerieError::Invalid("a price is not negative".to_owned()));
    }
    if !(0..=100).contains(&price.discount_percent) {
        return Err(AerieError::Invalid(
            "a discount is a whole percent between zero and a hundred".to_owned(),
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
        "INSERT INTO model_prices (provider_id, model, input_micros_per_million, \
         output_micros_per_million, discount_percent, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (provider_id, model) DO UPDATE SET \
         input_micros_per_million = $3, output_micros_per_million = $4, \
         discount_percent = $5, updated_at = $6",
    )
    .bind(provider_id)
    .bind(model)
    .bind(price.input_micros_per_million)
    .bind(price.output_micros_per_million)
    .bind(price.discount_percent)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns the price of one model on one provider, when it has one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn price_of(pool: &AnyPool, provider_id: &str, model: &str) -> Result<Option<Price>> {
    let row = sqlx::query(
        "SELECT input_micros_per_million, output_micros_per_million, discount_percent \
         FROM model_prices WHERE provider_id = $1 AND model = $2",
    )
    .bind(provider_id)
    .bind(model)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(Price {
        input_micros_per_million: row.try_get("input_micros_per_million")?,
        output_micros_per_million: row.try_get("output_micros_per_million")?,
        discount_percent: row.try_get("discount_percent")?,
    }))
}

/// Returns the cost of one call in millionths of a dollar, or `None` when the model
/// has no price.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the price cannot be read.
pub async fn cost_micros(
    pool: &AnyPool,
    provider_id: &str,
    model: &str,
    input_tokens: i64,
    output_tokens: i64,
) -> Result<Option<i64>> {
    Ok(price_of(pool, provider_id, model)
        .await?
        .map(|price| price.cost_micros(input_tokens, output_tokens)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    async fn provider(store: &Store) -> String {
        crate::providers::add(
            store.pool(),
            None,
            "main",
            crate::providers::Kind::OpenAICompatible,
            "https://api.example/v1",
            "sealed",
            &["qwen3-coder".to_owned()],
        )
        .await
        .unwrap()
    }

    #[test]
    fn a_million_input_tokens_at_three_dollars_costs_three_dollars() {
        let price = Price {
            input_micros_per_million: 3_000_000,
            output_micros_per_million: 15_000_000,
            discount_percent: 0,
        };
        assert_eq!(price.cost_micros(1_000_000, 0), 3_000_000);
        assert_eq!(price.cost_micros(0, 1_000_000), 15_000_000);
        assert_eq!(price.cost_micros(0, 0), 0);
    }

    #[test]
    fn a_discount_is_applied_to_the_whole_cost() {
        let price = Price {
            input_micros_per_million: 10_000_000,
            output_micros_per_million: 0,
            discount_percent: 50,
        };
        assert_eq!(price.cost_micros(1_000_000, 0), 5_000_000);
        let free = Price {
            discount_percent: 100,
            ..price
        };
        assert_eq!(free.cost_micros(1_000_000, 0), 0);
    }

    #[test]
    fn a_small_call_does_not_round_away_to_nothing() {
        // 1000 tokens at three dollars a million is three thousandths of a cent: three
        // micro-dollars, and the integer arithmetic keeps it.
        let price = Price {
            input_micros_per_million: 3_000_000,
            output_micros_per_million: 0,
            discount_percent: 0,
        };
        assert_eq!(price.cost_micros(1_000, 0), 3_000);
        // Ten such calls add to ten times that, where ten float roundings might not.
        assert_eq!(price.cost_micros(1_000, 0) * 10, 30_000);
    }

    #[tokio::test]
    async fn a_price_is_stored_and_read_back_and_an_unpriced_model_has_none() {
        let store = Store::open_memory().await.unwrap();
        let id = provider(&store).await;
        assert!(
            cost_micros(store.pool(), &id, "qwen3-coder", 1000, 0)
                .await
                .unwrap()
                .is_none(),
            "an unpriced model reported a cost"
        );
        set(
            store.pool(),
            &id,
            "qwen3-coder",
            Price {
                input_micros_per_million: 1_000_000,
                output_micros_per_million: 2_000_000,
                discount_percent: 0,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            cost_micros(store.pool(), &id, "qwen3-coder", 1_000_000, 1_000_000)
                .await
                .unwrap(),
            Some(3_000_000)
        );
        // Setting it again replaces it rather than failing.
        set(
            store.pool(),
            &id,
            "qwen3-coder",
            Price {
                input_micros_per_million: 500_000,
                output_micros_per_million: 0,
                discount_percent: 0,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            cost_micros(store.pool(), &id, "qwen3-coder", 1_000_000, 0)
                .await
                .unwrap(),
            Some(500_000)
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_negative_price_and_a_discount_over_a_hundred_are_refused() {
        let store = Store::open_memory().await.unwrap();
        let id = provider(&store).await;
        let negative = set(
            store.pool(),
            &id,
            "qwen3-coder",
            Price {
                input_micros_per_million: -1,
                output_micros_per_million: 0,
                discount_percent: 0,
            },
        )
        .await;
        assert!(negative.is_err(), "a negative price was accepted");
        let discount = set(
            store.pool(),
            &id,
            "qwen3-coder",
            Price {
                input_micros_per_million: 1,
                output_micros_per_million: 0,
                discount_percent: 101,
            },
        )
        .await;
        assert!(discount.is_err(), "a discount over a hundred was accepted");
        store.close().await;
    }
}
