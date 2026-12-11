//! A provider's keys as a pool: selection by health and quota, quarantine, and what each key spent.
//!
//! A provider's own `sealed_credential` is the key when this table has no row for it, so a pool is
//! additive: an installation that never adds a second key keeps exactly the behaviour it had. A key
//! in this table is another credential for the same endpoint, sealed with the same master key and
//! attributed by its own identifier.
//!
//! # What a key is not
//!
//! A key is **not** a permission. The grant gate decides who may spend a provider at all; this module
//! only decides which of the provider's own credentials makes the call. A key quarantined by a 401 is
//! skipped, not deleted, and its usage stays readable.
//!
//! # Selection
//!
//! [`next`] picks the enabled key that is not in quarantine and is under both of its caps, least
//! recently used first. Least-recently-used is round-robin without a cursor and spreads calls over a
//! pool whose sizes change between calls.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// One key in a provider's pool.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Key {
    /// The key's identifier. The credential itself is never read here.
    pub id: String,
    /// The provider that serves it.
    pub provider_id: String,
    /// A label a person chose, unique within the provider.
    pub label: String,
    /// False once a person turns it off.
    pub enabled: bool,
    /// Tokens per UTC day the key may spend, or zero for no cap.
    pub tokens_per_day: i64,
    /// Millionths of a dollar per calendar month the key may spend, or zero for no cap.
    pub micros_per_month: i64,
    /// Requests per rolling minute the key may make, or zero for no limit.
    pub requests_per_minute: i64,
    /// The second quarantine ends, or `None`.
    pub quarantined_until: Option<i64>,
    /// Why it was quarantined, for a person reading the list.
    pub last_error: Option<String>,
    /// When it was last chosen, or `None` when it never has been.
    pub last_used_at: Option<i64>,
}

/// One call's spend, as the store records it.
#[derive(Clone, Copy, Debug)]
pub struct Spend<'a> {
    /// The provider that served the call.
    pub provider_id: &'a str,
    /// The model that answered.
    pub model: &'a str,
    /// The UTC day the call belongs to.
    pub day: &'a str,
    /// Input tokens the provider reported.
    pub input_tokens: i64,
    /// Output tokens the provider reported.
    pub output_tokens: i64,
    /// What the call cost, in millionths of a dollar.
    pub cost_micros: i64,
}

/// What one key spent on one model on one day.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ModelUsage {
    /// The model that answered.
    pub model: String,
    /// Calls made.
    pub calls: i64,
    /// Input tokens.
    pub input_tokens: i64,
    /// Output tokens.
    pub output_tokens: i64,
    /// Millionths of a dollar.
    pub cost_micros: i64,
}

/// What one key spent on one day.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Used {
    /// How many calls it made.
    pub calls: i64,
    /// Input tokens the provider reported.
    pub input_tokens: i64,
    /// Output tokens the provider reported.
    pub output_tokens: i64,
    /// What the calls cost, in millionths of a dollar.
    pub cost_micros: i64,
}

impl Used {
    /// The tokens the key spent, which is the number a token cap reads.
    #[must_use]
    pub fn tokens(&self) -> i64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

/// A key chosen for one call, and the rate-window row that reserves its slot.
///
/// The row is written when the key is chosen rather than after the reply, so two calls that start
/// together cannot both spend the last request of a rolling window. A call that never reaches the
/// provider still holds its slot for one minute, which is the same window the cap measures and the
/// conservative side of it.
#[derive(Clone, Debug)]
pub struct Reservation {
    /// The key that should make the call.
    pub key: Key,
    /// The `provider_key_calls` row this call holds.
    pub call_id: String,
}

fn row_to_key(row: &sqlx::any::AnyRow) -> Key {
    Key {
        id: row.get("id"),
        provider_id: row.get("provider_id"),
        label: row.get("label"),
        enabled: row.get::<i64, _>("enabled") != 0,
        tokens_per_day: row.get("tokens_per_day"),
        micros_per_month: row.get("micros_per_month"),
        requests_per_minute: row.get("requests_per_minute"),
        quarantined_until: row.get("quarantined_until"),
        last_error: row.get("last_error"),
        last_used_at: row.get("last_used_at"),
    }
}

/// Adds one key to a provider's pool.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty label or a negative cap, and
/// [`AerieError::Storage`] when the row cannot be written or the label is taken.
pub async fn add(
    pool: &AnyPool,
    provider_id: &str,
    label: &str,
    sealed_credential: &str,
    tokens_per_day: i64,
    micros_per_month: i64,
) -> Result<Key> {
    let label = label.trim();
    if label.is_empty() {
        return Err(AerieError::Invalid(
            "a key needs a label, so a person can tell two apart".to_owned(),
        ));
    }
    if sealed_credential.is_empty() {
        return Err(AerieError::Invalid("a key needs a credential".to_owned()));
    }
    if tokens_per_day < 0 || micros_per_month < 0 {
        return Err(AerieError::Invalid(
            "a key's cap is not negative".to_owned(),
        ));
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO provider_keys (id, provider_id, label, sealed_credential, enabled, \
         tokens_per_day, micros_per_month, created_at) VALUES ($1, $2, $3, $4, 1, $5, $6, $7)",
    )
    .bind(&id)
    .bind(provider_id)
    .bind(label)
    .bind(sealed_credential)
    .bind(tokens_per_day)
    .bind(micros_per_month)
    .bind(now_unix())
    .execute(pool)
    .await
    .map_err(|error| {
        if error.to_string().to_lowercase().contains("unique") {
            AerieError::Invalid(format!(
                "this provider already has a key labelled {label:?}"
            ))
        } else {
            AerieError::Storage(format!("the key: {error}"))
        }
    })?;
    get(pool, &id).await
}

/// Returns one key by identifier.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no such key exists, and [`AerieError::Storage`] when the row
/// cannot be read.
pub async fn get(pool: &AnyPool, id: &str) -> Result<Key> {
    let row = sqlx::query("SELECT * FROM provider_keys WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("the provider key {id}")))?;
    Ok(row_to_key(&row))
}

/// Returns one key's sealed credential, for the one caller that can open it.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the key is not there, and [`AerieError::Storage`] when the
/// row cannot be read.
pub async fn sealed_credential(pool: &AnyPool, id: &str) -> Result<String> {
    sqlx::query_scalar("SELECT sealed_credential FROM provider_keys WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("the provider key {id}")))
}

/// Returns the keys of one provider, in label order. No credential is read.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool, provider_id: &str) -> Result<Vec<Key>> {
    let rows = sqlx::query(
        "SELECT * FROM provider_keys WHERE provider_id = $1 ORDER BY label ASC, id ASC",
    )
    .bind(provider_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(row_to_key).collect())
}

/// Turns one key on or off.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the key is not there, and [`AerieError::Storage`] when the
/// row cannot be written.
pub async fn set_enabled(pool: &AnyPool, id: &str, enabled: bool) -> Result<Key> {
    let changed = sqlx::query("UPDATE provider_keys SET enabled = $2 WHERE id = $1")
        .bind(id)
        .bind(i64::from(enabled))
        .execute(pool)
        .await?;
    if changed.rows_affected() == 0 {
        return Err(AerieError::NotFound(format!("the provider key {id}")));
    }
    get(pool, id).await
}

/// Changes one key's caps without replacing its credential.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a negative cap, [`AerieError::NotFound`] when the key is not
/// there, and [`AerieError::Storage`] when the row cannot be written.
pub async fn set_caps(
    pool: &AnyPool,
    id: &str,
    tokens_per_day: i64,
    micros_per_month: i64,
) -> Result<Key> {
    if tokens_per_day < 0 || micros_per_month < 0 {
        return Err(AerieError::Invalid(
            "a key's cap is not negative".to_owned(),
        ));
    }
    let changed = sqlx::query(
        "UPDATE provider_keys SET tokens_per_day = $2, micros_per_month = $3 WHERE id = $1",
    )
    .bind(id)
    .bind(tokens_per_day)
    .bind(micros_per_month)
    .execute(pool)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(AerieError::NotFound(format!("the provider key {id}")));
    }
    get(pool, id).await
}

/// Changes one key's rolling request rate without replacing its credential.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a negative rate and the store's refusal when the key is not
/// there.
pub async fn set_rate_limit(pool: &AnyPool, id: &str, requests_per_minute: i64) -> Result<Key> {
    if requests_per_minute < 0 {
        return Err(AerieError::Invalid(
            "a key's rate is not negative".to_owned(),
        ));
    }
    let changed = sqlx::query("UPDATE provider_keys SET requests_per_minute = $2 WHERE id = $1")
        .bind(id)
        .bind(requests_per_minute)
        .execute(pool)
        .await?;
    if changed.rows_affected() == 0 {
        return Err(AerieError::NotFound(format!("the provider key {id}")));
    }
    get(pool, id).await
}

/// Removes one key. Returns whether a row went.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be deleted.
pub async fn remove(pool: &AnyPool, id: &str) -> Result<bool> {
    let result = sqlx::query("DELETE FROM provider_keys WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Quarantines one key until a second, with the reason a person reads.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the key is not there, and [`AerieError::Storage`] when the
/// row cannot be written.
pub async fn quarantine(pool: &AnyPool, id: &str, seconds: i64, reason: &str) -> Result<Key> {
    if seconds <= 0 {
        return Err(AerieError::Invalid(
            "a quarantine lasts at least one second".to_owned(),
        ));
    }
    let until = now_unix().saturating_add(seconds);
    let changed = sqlx::query(
        "UPDATE provider_keys SET quarantined_until = $2, last_error = $3 WHERE id = $1",
    )
    .bind(id)
    .bind(until)
    .bind(reason.trim())
    .execute(pool)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(AerieError::NotFound(format!("the provider key {id}")));
    }
    get(pool, id).await
}

/// Lifts one key's quarantine.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the key is not there, and [`AerieError::Storage`] when the
/// row cannot be written.
pub async fn clear_quarantine(pool: &AnyPool, id: &str) -> Result<Key> {
    let changed = sqlx::query(
        "UPDATE provider_keys SET quarantined_until = NULL, last_error = NULL WHERE id = $1",
    )
    .bind(id)
    .execute(pool)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(AerieError::NotFound(format!("the provider key {id}")));
    }
    get(pool, id).await
}

/// Returns the key that should make the next call for one provider, or `None` when the pool is empty.
///
/// This is the read the panel uses: it changes nothing, so opening a drawer cannot spend a rate
/// slot. A caller about to make a request uses [`reserve`], which also holds the window slot.
///
/// A key is skipped when it is disabled, still quarantined at `now`, or over its day or month cap.
/// The keys are considered least-recently-used first, so the pool is used evenly.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows or their usage cannot be read.
pub async fn next(pool: &AnyPool, provider_id: &str, day: &str, now: i64) -> Result<Option<Key>> {
    next_excluding(pool, provider_id, day, now, &[]).await
}

/// Returns the next healthy key while leaving out the identifiers a caller has already tried.
///
/// A failed call quarantines the key it used and asks again; this is the "again" that must not return
/// the same key before its quarantine is visible to the row it just wrote.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows or their usage cannot be read.
pub async fn next_excluding(
    pool: &AnyPool,
    provider_id: &str,
    day: &str,
    now: i64,
    exclude: &[String],
) -> Result<Option<Key>> {
    choose(pool, provider_id, day, now, exclude).await
}

/// Chooses a key and reserves one slot in its rolling-minute window.
///
/// The reservation is the call row itself: it is written before the request leaves, and
/// [`record`] completes it rather than adding a second row. That closes the gap where a burst of
/// calls could all read the same count and each decide it was under the cap.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows or their usage cannot be read or written.
pub async fn reserve(
    pool: &AnyPool,
    provider_id: &str,
    day: &str,
    now: i64,
    exclude: &[String],
) -> Result<Option<Reservation>> {
    let Some(key) = choose(pool, provider_id, day, now, exclude).await? else {
        return Ok(None);
    };
    let call_id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO provider_key_calls (id, key_id, called_at) VALUES ($1, $2, $3)")
        .bind(&call_id)
        .bind(&key.id)
        .bind(now)
        .execute(pool)
        .await?;
    // Two callers can read the same count before either writes. Re-read with this reservation
    // included and give the slot back when it made the key over its rate, so a simultaneous burst
    // resolves to one winner rather than quietly exceeding the cap.
    if key.requests_per_minute > 0 {
        let calls: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM provider_key_calls WHERE key_id = $1 AND called_at > $2",
        )
        .bind(&key.id)
        .bind(now.saturating_sub(60))
        .fetch_one(pool)
        .await?;
        if calls > key.requests_per_minute {
            let _ = sqlx::query("DELETE FROM provider_key_calls WHERE id = $1")
                .bind(&call_id)
                .execute(pool)
                .await;
            return Ok(None);
        }
    }
    Ok(Some(Reservation { key, call_id }))
}

/// True when one key may make a call now: enabled, not quarantined, and not already known bad.
///
/// A long turn asks this before each model call. A key another turn quarantined must not be used
/// again by a turn that was already running when it happened.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read, and [`AerieError::NotFound`] when
/// the key no longer exists.
pub async fn usable(pool: &AnyPool, id: &str, now: i64) -> Result<bool> {
    let key = get(pool, id).await?;
    Ok(key.enabled && !key.quarantined_until.is_some_and(|until| until > now))
}

/// The shared selection rule. [`next`] reads it; [`reserve`] writes a window row for the answer.
async fn choose(
    pool: &AnyPool,
    provider_id: &str,
    day: &str,
    now: i64,
    exclude: &[String],
) -> Result<Option<Key>> {
    let month = day.chars().take(7).collect::<String>();
    let rows = sqlx::query(
        "SELECT * FROM provider_keys WHERE provider_id = $1 AND enabled = 1 \
         ORDER BY (last_used_at IS NOT NULL), last_used_at ASC, label ASC",
    )
    .bind(provider_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let key = row_to_key(&row);
        if exclude.iter().any(|id| id == &key.id) {
            continue;
        }
        if key_available(pool, &key, day, &month, now).await? {
            return Ok(Some(key));
        }
    }
    Ok(None)
}

/// Whether one key is inside its quarantine and its rate, token, and cost limits.
///
/// The selection loop asks this for each key in least-recently-used order. Keeping it separate is
/// what makes the loop's own shape a single skip decision rather than four nested ones.
async fn key_available(
    pool: &AnyPool,
    key: &Key,
    day: &str,
    month: &str,
    now: i64,
) -> Result<bool> {
    if key.quarantined_until.is_some_and(|until| until > now) {
        return Ok(false);
    }
    if key.requests_per_minute > 0 {
        let calls: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM provider_key_calls WHERE key_id = $1 AND called_at > $2",
        )
        .bind(&key.id)
        .bind(now.saturating_sub(60))
        .fetch_one(pool)
        .await?;
        if calls >= key.requests_per_minute {
            return Ok(false);
        }
    }
    if key.tokens_per_day > 0 && used(pool, &key.id, day).await?.tokens() >= key.tokens_per_day {
        return Ok(false);
    }
    if key.micros_per_month > 0 && spent_month(pool, &key.id, month).await? >= key.micros_per_month
    {
        return Ok(false);
    }
    Ok(true)
}

/// Records what one call spent on one key, and marks the key used.
///
/// `call_id` is the reservation [`reserve`] returned for this call. The reserved window row is
/// stamped with the finish time instead of a second row being added; a call recorded without one
/// (a direct caller or a test) still contributes a row of its own.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when any row cannot be written.
pub async fn record(
    pool: &AnyPool,
    key_id: &str,
    call_id: Option<&str>,
    spend: &Spend<'_>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO provider_key_usage (key_id, day, provider_id, model, calls, input_tokens, \
         output_tokens, cost_micros) VALUES ($1, $2, $3, $4, 1, $5, $6, $7) \
         ON CONFLICT (key_id, day, model) DO UPDATE SET calls = calls + 1, \
         input_tokens = input_tokens + $5, output_tokens = output_tokens + $6, \
         cost_micros = cost_micros + $7",
    )
    .bind(key_id)
    .bind(spend.day)
    .bind(spend.provider_id)
    .bind(spend.model)
    .bind(spend.input_tokens)
    .bind(spend.output_tokens)
    .bind(spend.cost_micros)
    .execute(pool)
    .await?;
    let now = now_unix();
    sqlx::query("UPDATE provider_keys SET last_used_at = $2 WHERE id = $1")
        .bind(key_id)
        .bind(now)
        .execute(pool)
        .await?;
    match call_id {
        Some(call_id) => {
            sqlx::query("UPDATE provider_key_calls SET called_at = $2 WHERE id = $1")
                .bind(call_id)
                .bind(now)
                .execute(pool)
                .await?;
        }
        None => {
            sqlx::query(
                "INSERT INTO provider_key_calls (id, key_id, called_at) VALUES ($1, $2, $3)",
            )
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(key_id)
            .bind(now)
            .execute(pool)
            .await?;
        }
    }
    Ok(())
}

/// Returns what one key spent on one day.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn used(pool: &AnyPool, key_id: &str, day: &str) -> Result<Used> {
    let row = sqlx::query(
        "SELECT COALESCE(SUM(calls), 0) AS calls, COALESCE(SUM(input_tokens), 0) AS input_tokens, \
         COALESCE(SUM(output_tokens), 0) AS output_tokens, COALESCE(SUM(cost_micros), 0) AS cost_micros \
         FROM provider_key_usage WHERE key_id = $1 AND day = $2",
    )
    .bind(key_id)
    .bind(day)
    .fetch_one(pool)
    .await?;
    Ok(Used {
        calls: row.get("calls"),
        input_tokens: row.get("input_tokens"),
        output_tokens: row.get("output_tokens"),
        cost_micros: row.get("cost_micros"),
    })
}

/// Returns one key's spend today, grouped by model, largest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn by_model(pool: &AnyPool, key_id: &str, day: &str) -> Result<Vec<ModelUsage>> {
    let rows = sqlx::query(
        "SELECT model, calls, input_tokens, output_tokens, cost_micros          FROM provider_key_usage WHERE key_id = $1 AND day = $2 ORDER BY cost_micros DESC, model ASC",
    )
    .bind(key_id)
    .bind(day)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| ModelUsage {
            model: row.get("model"),
            calls: row.get("calls"),
            input_tokens: row.get("input_tokens"),
            output_tokens: row.get("output_tokens"),
            cost_micros: row.get("cost_micros"),
        })
        .collect())
}

/// Returns what one key spent in a calendar month, in millionths of a dollar.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn spent_month(pool: &AnyPool, key_id: &str, month: &str) -> Result<i64> {
    let row = sqlx::query(
        "SELECT COALESCE(SUM(cost_micros), 0) AS cost_micros FROM provider_key_usage \
         WHERE key_id = $1 AND day LIKE $2",
    )
    .bind(key_id)
    .bind(format!("{month}-%"))
    .fetch_one(pool)
    .await?;
    Ok(row.get("cost_micros"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::Kind;
    use crate::providers::ReasoningDialect;

    async fn store_with_a_provider() -> crate::Store {
        let store = crate::Store::open_memory().await.unwrap();
        crate::providers::add(
            store.pool(),
            None,
            "provider",
            Kind::OpenAICompatible,
            ReasoningDialect::OpenAi,
            "https://example.test/v1",
            "sealed",
            &["model".to_owned()],
        )
        .await
        .unwrap();
        store
    }

    async fn provider_id(store: &crate::Store) -> String {
        crate::providers::resolve(store.pool(), None, "provider")
            .await
            .unwrap()
            .id
    }

    #[tokio::test]
    async fn the_pool_spreads_calls_over_its_keys_least_recently_used_first() {
        let store = store_with_a_provider().await;
        let provider = provider_id(&store).await;
        let first = add(store.pool(), &provider, "one", "sealed-one", 0, 0)
            .await
            .unwrap();
        let second = add(store.pool(), &provider, "two", "sealed-two", 0, 0)
            .await
            .unwrap();
        let a = next(store.pool(), &provider, "2026-11-11", 0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(a.id, first.id);
        record(
            store.pool(),
            &a.id,
            None,
            &Spend {
                provider_id: &provider,
                model: "model",
                day: "2026-11-11",
                input_tokens: 10,
                output_tokens: 5,
                cost_micros: 1,
            },
        )
        .await
        .unwrap();
        let b = next(store.pool(), &provider, "2026-11-11", 0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(b.id, second.id);
        store.close().await;
    }

    #[tokio::test]
    async fn an_excluded_key_is_not_chosen_again() {
        let store = store_with_a_provider().await;
        let provider = provider_id(&store).await;
        let first = add(store.pool(), &provider, "one", "sealed-one", 0, 0)
            .await
            .unwrap();
        let second = add(store.pool(), &provider, "two", "sealed-two", 0, 0)
            .await
            .unwrap();
        let skip = vec![first.id.clone()];
        let chosen = next_excluding(store.pool(), &provider, "2026-11-11", 0, &skip)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(chosen.id, second.id);
        // Excluding both is an exhausted pool, not a fallback to the first.
        let none = next_excluding(
            store.pool(),
            &provider,
            "2026-11-11",
            0,
            &[first.id, second.id],
        )
        .await
        .unwrap();
        assert!(none.is_none());
        store.close().await;
    }

    #[tokio::test]
    async fn a_disabled_quarantined_or_over_budget_key_is_skipped() {
        let store = store_with_a_provider().await;
        let provider = provider_id(&store).await;
        let only = add(store.pool(), &provider, "only", "sealed", 0, 0)
            .await
            .unwrap();
        set_enabled(store.pool(), &only.id, false).await.unwrap();
        assert!(
            next(store.pool(), &provider, "2026-11-11", 0)
                .await
                .unwrap()
                .is_none()
        );
        set_enabled(store.pool(), &only.id, true).await.unwrap();
        quarantine(store.pool(), &only.id, 3_600, "401 from the provider")
            .await
            .unwrap();
        assert!(
            next(store.pool(), &provider, "2026-11-11", 0)
                .await
                .unwrap()
                .is_none()
        );
        clear_quarantine(store.pool(), &only.id).await.unwrap();
        assert!(
            next(store.pool(), &provider, "2026-11-11", 0)
                .await
                .unwrap()
                .is_some()
        );

        // A day cap is read from the usage rows rather than a counter in memory.
        let capped = add(store.pool(), &provider, "capped", "sealed-capped", 10, 0)
            .await
            .unwrap();
        record(
            store.pool(),
            &capped.id,
            None,
            &Spend {
                provider_id: &provider,
                model: "model",
                day: "2026-11-11",
                input_tokens: 6,
                output_tokens: 6,
                cost_micros: 0,
            },
        )
        .await
        .unwrap();
        let chosen = next(store.pool(), &provider, "2026-11-11", 0)
            .await
            .unwrap();
        assert_eq!(chosen.unwrap().id, only.id, "the capped key is skipped");
        store.close().await;
    }

    #[tokio::test]
    async fn usage_is_per_key_and_per_day_and_a_failed_key_is_kept() {
        let store = store_with_a_provider().await;
        let provider = provider_id(&store).await;
        let key = add(store.pool(), &provider, "one", "sealed", 0, 0)
            .await
            .unwrap();
        record(
            store.pool(),
            &key.id,
            None,
            &Spend {
                provider_id: &provider,
                model: "a-model",
                day: "2026-11-11",
                input_tokens: 10,
                output_tokens: 5,
                cost_micros: 7,
            },
        )
        .await
        .unwrap();
        record(
            store.pool(),
            &key.id,
            None,
            &Spend {
                provider_id: &provider,
                model: "b-model",
                day: "2026-11-11",
                input_tokens: 2,
                output_tokens: 3,
                cost_micros: 4,
            },
        )
        .await
        .unwrap();
        let used = used(store.pool(), &key.id, "2026-11-11").await.unwrap();
        assert_eq!(used.calls, 2);
        assert_eq!(used.input_tokens, 12);
        assert_eq!(used.output_tokens, 8);
        assert_eq!(used.cost_micros, 11);
        assert_eq!(
            spent_month(store.pool(), &key.id, "2026-11").await.unwrap(),
            11
        );
        quarantine(store.pool(), &key.id, 60, "429").await.unwrap();
        // A quarantine is a state, not a delete; the usage and the label remain readable.
        assert_eq!(list(store.pool(), &provider).await.unwrap().len(), 1);
        store.close().await;
    }

    #[tokio::test]
    async fn a_label_is_unique_per_provider_and_removal_is_reported() {
        let store = store_with_a_provider().await;
        let provider = provider_id(&store).await;
        let key = add(store.pool(), &provider, "one", "sealed", 0, 0)
            .await
            .unwrap();
        assert!(
            add(store.pool(), &provider, "one", "sealed-two", 0, 0)
                .await
                .is_err()
        );
        assert!(remove(store.pool(), &key.id).await.unwrap());
        assert!(!remove(store.pool(), &key.id).await.unwrap());
        store.close().await;
    }

    #[tokio::test]
    async fn caps_can_change_and_usage_keeps_the_model_split() {
        let store = store_with_a_provider().await;
        let provider = crate::providers::resolve(store.pool(), None, "provider")
            .await
            .unwrap();
        let key = add(store.pool(), &provider.id, "prod-1", "sealed", 10, 20)
            .await
            .unwrap();
        let changed = set_caps(store.pool(), &key.id, 1_000, 2_000).await.unwrap();
        assert_eq!(changed.tokens_per_day, 1_000);
        assert_eq!(changed.micros_per_month, 2_000);
        let day = "2026-11-13";
        record(
            store.pool(),
            &key.id,
            None,
            &Spend {
                provider_id: &provider.id,
                model: "small",
                day,
                input_tokens: 10,
                output_tokens: 2,
                cost_micros: 30,
            },
        )
        .await
        .unwrap();
        record(
            store.pool(),
            &key.id,
            None,
            &Spend {
                provider_id: &provider.id,
                model: "big",
                day,
                input_tokens: 20,
                output_tokens: 4,
                cost_micros: 50,
            },
        )
        .await
        .unwrap();
        let models = by_model(store.pool(), &key.id, day).await.unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].model, "big");
        assert_eq!(models[0].cost_micros, 50);
        let total = used(store.pool(), &key.id, day).await.unwrap();
        assert_eq!(total.calls, 2);
        assert_eq!(total.tokens(), 36);
    }

    #[tokio::test]
    async fn a_rate_limit_skips_a_key_until_its_window_clears() {
        let store = store_with_a_provider().await;
        let provider = crate::providers::resolve(store.pool(), None, "provider")
            .await
            .unwrap();
        let key = add(store.pool(), &provider.id, "fast", "sealed", 0, 0)
            .await
            .unwrap();
        set_rate_limit(store.pool(), &key.id, 2).await.unwrap();
        for _ in 0..2 {
            record(
                store.pool(),
                &key.id,
                None,
                &Spend {
                    provider_id: &provider.id,
                    model: "model",
                    day: "2026-11-13",
                    input_tokens: 1,
                    output_tokens: 1,
                    cost_micros: 1,
                },
            )
            .await
            .unwrap();
        }
        assert!(
            next(store.pool(), &provider.id, "2026-11-13", now_unix())
                .await
                .unwrap()
                .is_none(),
            "a key at its rolling rate is skipped"
        );
        set_rate_limit(store.pool(), &key.id, 0).await.unwrap();
        assert!(
            next(store.pool(), &provider.id, "2026-11-13", now_unix())
                .await
                .unwrap()
                .is_some(),
            "zero removes the rate limit"
        );
    }

    #[tokio::test]
    async fn a_reservation_holds_the_last_slot_until_its_window_clears() {
        let store = store_with_a_provider().await;
        let provider = provider_id(&store).await;
        let key = add(store.pool(), &provider, "fast", "sealed", 0, 0)
            .await
            .unwrap();
        set_rate_limit(store.pool(), &key.id, 1).await.unwrap();
        let reserved = reserve(store.pool(), &provider, "2026-11-13", now_unix(), &[])
            .await
            .unwrap()
            .expect("the first call takes the only slot");
        assert_eq!(reserved.key.id, key.id);
        assert!(
            reserve(store.pool(), &provider, "2026-11-13", now_unix(), &[])
                .await
                .unwrap()
                .is_none(),
            "a slot is held before the call leaves, not after it returns"
        );
        // The reservation row is the call row: completing it must not add a second one.
        record(
            store.pool(),
            &key.id,
            Some(&reserved.call_id),
            &Spend {
                provider_id: &provider,
                model: "model",
                day: "2026-11-13",
                input_tokens: 1,
                output_tokens: 1,
                cost_micros: 1,
            },
        )
        .await
        .unwrap();
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM provider_key_calls WHERE key_id = $1")
                .bind(&key.id)
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(count, 1, "a completed reservation is one call, not two");
    }
}
