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

impl Price {
    /// A price with a rate and no discount, which is what most tests and most rows want.
    #[must_use]
    pub fn per_million(input_micros_per_million: i64, output_micros_per_million: i64) -> Self {
        Self {
            input_micros_per_million,
            output_micros_per_million,
            discount_percent: 0,
            free: false,
            discount_until: None,
            source: None,
            confidence: Confidence::Unknown,
        }
    }

    /// A price of nothing: a local model, or a free tier.
    #[must_use]
    pub fn nothing() -> Self {
        Self {
            free: true,
            ..Self::per_million(0, 0)
        }
    }
}

/// How much a price is trusted.
///
/// Two models can cost the same and not be equally well evidenced. A price a provider published
/// through its own API is a fact for today; one an operator typed from a page is a reading; one a
/// row carries with no note at all is a number of unknown age. A route that must break a tie reads
/// this first, and an audit row that names a reason can say "the same price, better evidenced".
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Confidence {
    /// A provider reported it.
    Reported,
    /// An operator typed it from a published page.
    Published,
    /// Somebody typed it and did not say where.
    #[default]
    Unknown,
}

impl Confidence {
    /// Every value the schema accepts, best first.
    pub const ALL: [Self; 3] = [Self::Reported, Self::Published, Self::Unknown];

    /// The value as stored.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reported => "reported",
            Self::Published => "published",
            Self::Unknown => "unknown",
        }
    }

    /// Parses a stored value.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|confidence| confidence.as_str() == text.trim())
    }

    /// Returns the rank, where a larger number is better evidenced.
    ///
    /// The comparison is a number so a sort can use it; the enum is the vocabulary.
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::Reported => 2,
            Self::Published => 1,
            Self::Unknown => 0,
        }
    }
}

/// What one million tokens cost, in millionths of a dollar, and what is known about it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Price {
    /// Input tokens, per million.
    pub input_micros_per_million: i64,
    /// Output tokens, per million.
    pub output_micros_per_million: i64,
    /// A discount in whole percent.
    pub discount_percent: i64,
    /// True when the model costs nothing: a local one, or a free tier.
    ///
    /// It is a fact about the model and not a rate of zero, so a row with this set never computes a
    /// charge whatever its rates say. A provider that changes its mind clears the flag.
    pub free: bool,
    /// The second at which [`Self::discount_percent`] stops applying, or `None` for no end.
    pub discount_until: Option<i64>,
    /// Where the number came from, for a person reading it.
    pub source: Option<String>,
    /// How much the number is trusted.
    pub confidence: Confidence,
}

impl Price {
    /// Returns the cost of a call in millionths of a dollar.
    ///
    /// The multiply is done in `i128`, so a very large token count on an expensive
    /// model cannot overflow before the divide.
    ///
    /// A free price is zero, and a discount past its end does not apply. Both need the time, so
    /// this is [`Self::cost_micros_at`] at `now`.
    #[must_use]
    pub fn cost_micros(&self, input_tokens: i64, output_tokens: i64) -> i64 {
        self.cost_micros_at(now_unix(), input_tokens, output_tokens)
    }

    /// Returns the cost of a call at a given second.
    ///
    /// The time is a parameter so a test can hold a discount that has not expired and one that
    /// has, and so a route that answers "what would this cost" can ask about the second it is in
    /// rather than an hour from now.
    #[must_use]
    pub fn cost_micros_at(&self, now: i64, input_tokens: i64, output_tokens: i64) -> i64 {
        if self.free {
            return 0;
        }
        let input = i128::from(input_tokens) * i128::from(self.input_micros_per_million);
        let output = i128::from(output_tokens) * i128::from(self.output_micros_per_million);
        let base = (input + output) / 1_000_000;
        // An expired discount is not a discount. Reading it as one would route a call to a model
        // whose promotion ended yesterday, which is the cheapest option right up to the invoice.
        let discount = match self.discount_until {
            Some(until) if now > until => 0,
            _ => i128::from(self.discount_percent.clamp(0, 100)),
        };
        let charged = base * (100 - discount) / 100;
        i64::try_from(charged).unwrap_or(i64::MAX)
    }

    /// Returns true when the discount is over at `now`.
    #[must_use]
    pub fn discount_expired(&self, now: i64) -> bool {
        self.discount_until.is_some_and(|until| now > until)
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
    if price.free && (price.input_micros_per_million != 0 || price.output_micros_per_million != 0) {
        return Err(AerieError::Invalid(
            "a free price has no rate; set the rates to zero or clear `free`".to_owned(),
        ));
    }
    sqlx::query(
        "INSERT INTO model_prices (provider_id, model, input_micros_per_million, \
         output_micros_per_million, discount_percent, free, discount_until, source, confidence, \
         updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
         ON CONFLICT (provider_id, model) DO UPDATE SET \
         input_micros_per_million = $3, output_micros_per_million = $4, \
         discount_percent = $5, free = $6, discount_until = $7, source = $8, \
         confidence = $9, updated_at = $10",
    )
    .bind(provider_id)
    .bind(model)
    .bind(price.input_micros_per_million)
    .bind(price.output_micros_per_million)
    .bind(price.discount_percent)
    .bind(i64::from(price.free))
    .bind(price.discount_until)
    .bind(price.source.as_deref())
    .bind(price.confidence.as_str())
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
        "SELECT input_micros_per_million, output_micros_per_million, discount_percent, free, \
         discount_until, source, confidence \
         FROM model_prices WHERE provider_id = $1 AND model = $2",
    )
    .bind(provider_id)
    .bind(model)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let free: i64 = row.try_get("free")?;
    let confidence: String = row.try_get("confidence")?;
    Ok(Some(Price {
        input_micros_per_million: row.try_get("input_micros_per_million")?,
        output_micros_per_million: row.try_get("output_micros_per_million")?,
        discount_percent: row.try_get("discount_percent")?,
        free: free != 0,
        discount_until: row.try_get("discount_until")?,
        source: row.try_get("source")?,
        confidence: Confidence::parse(&confidence).unwrap_or_default(),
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

    #[test]
    fn a_free_price_costs_nothing_whatever_its_rates_say() {
        // A local model is free because nobody bills for it, and a free tier is free until it is
        // used up. The flag is the fact; the rates are history.
        let price = Price::nothing();
        assert_eq!(price.cost_micros(1_000_000, 1_000_000), 0);
        let odd = Price {
            input_micros_per_million: 9,
            ..Price::nothing()
        };
        assert_eq!(odd.cost_micros(1_000_000, 0), 0);
    }

    #[test]
    fn a_discount_that_has_ended_is_not_a_discount() {
        let price = Price {
            discount_percent: 50,
            discount_until: Some(1_000),
            ..Price::per_million(10_000_000, 10_000_000)
        };
        // One million tokens in and out at ten dollars per million: twenty dollars, halved.
        assert_eq!(price.cost_micros_at(999, 1_000_000, 1_000_000), 10_000_000);
        assert!(!price.discount_expired(999));
        // One second past the end, the full price applies: the cheap route was a guess about next
        // month's invoice.
        assert_eq!(
            price.cost_micros_at(1_001, 1_000_000, 1_000_000),
            20_000_000
        );
        assert!(price.discount_expired(1_001));
    }

    #[test]
    fn a_confidence_survives_a_round_trip_and_ranks_in_the_order_it_is_trusted() {
        for confidence in Confidence::ALL {
            assert_eq!(Confidence::parse(confidence.as_str()), Some(confidence));
        }
        assert_eq!(Confidence::parse("vibes"), None);
        assert!(Confidence::Reported.rank() > Confidence::Published.rank());
        assert!(Confidence::Published.rank() > Confidence::Unknown.rank());
    }
    use crate::Store;

    async fn provider(store: &Store) -> String {
        crate::providers::add(
            store.pool(),
            None,
            "main",
            crate::providers::Kind::OpenAICompatible,
            crate::providers::ReasoningDialect::OpenAi,
            "https://api.example/v1",
            "sealed",
            &["qwen3-coder".to_owned()],
        )
        .await
        .unwrap()
    }

    #[test]
    fn a_million_input_tokens_at_three_dollars_costs_three_dollars() {
        let price = Price::per_million(3_000_000, 15_000_000);
        assert_eq!(price.cost_micros(1_000_000, 0), 3_000_000);
        assert_eq!(price.cost_micros(0, 1_000_000), 15_000_000);
        assert_eq!(price.cost_micros(0, 0), 0);
    }

    #[test]
    fn a_discount_is_applied_to_the_whole_cost() {
        let price = Price {
            discount_percent: 50,
            ..Price::per_million(10_000_000, 0)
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
        let price = Price::per_million(3_000_000, 0);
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
            Price::per_million(1_000_000, 2_000_000),
        )
        .await
        .unwrap();
        assert_eq!(
            cost_micros(store.pool(), &id, "qwen3-coder", 1_000_000, 1_000_000)
                .await
                .unwrap(),
            Some(3_000_000)
        );
        // The metadata round-trips: a free flag, a discount end, the source, and the confidence.
        set(
            store.pool(),
            &id,
            "qwen3-max",
            Price {
                discount_percent: 25,
                discount_until: Some(1_760_000_000),
                source: Some("the provider's price list".to_owned()),
                confidence: Confidence::Reported,
                ..Price::per_million(4_000_000, 4_000_000)
            },
        )
        .await
        .unwrap();
        let stored = price_of(store.pool(), &id, "qwen3-max").await.unwrap();
        let stored = stored.expect("a stored price");
        assert_eq!(stored.discount_percent, 25);
        assert_eq!(stored.discount_until, Some(1_760_000_000));
        assert_eq!(stored.source.as_deref(), Some("the provider's price list"));
        assert_eq!(stored.confidence, Confidence::Reported);
        assert!(!stored.free);
        // A free price is stored as free and costs nothing.
        set(store.pool(), &id, "free-model", Price::nothing())
            .await
            .unwrap();
        assert!(
            price_of(store.pool(), &id, "free-model")
                .await
                .unwrap()
                .expect("a stored price")
                .free
        );
        assert_eq!(
            cost_micros(store.pool(), &id, "free-model", 9_000_000, 9_000_000)
                .await
                .unwrap(),
            Some(0)
        );
        // A free price with a rate is a contradiction, and it is refused rather than guessed at.
        let refused = set(
            store.pool(),
            &id,
            "contradiction",
            Price {
                input_micros_per_million: 1_000,
                ..Price::nothing()
            },
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("free price has no rate"),
            "{}",
            refused.message()
        );

        // Setting it again replaces it rather than failing.
        set(
            store.pool(),
            &id,
            "qwen3-coder",
            Price::per_million(500_000, 0),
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
        let negative = set(store.pool(), &id, "qwen3-coder", Price::per_million(-1, 0)).await;
        assert!(negative.is_err(), "a negative price was accepted");
        let discount = set(
            store.pool(),
            &id,
            "qwen3-coder",
            Price {
                discount_percent: 101,
                ..Price::per_million(1, 0)
            },
        )
        .await;
        assert!(discount.is_err(), "a discount over a hundred was accepted");
        store.close().await;
    }
}
