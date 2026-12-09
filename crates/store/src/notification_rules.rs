//! Rules that turn an audit action into a notification.
//!
//! A rule names one audit action, or a prefix with a trailing `.*`, an optional
//! `path=value` filter over the audit row's detail, a severity, and where the
//! notification goes. The reader that applies them lives in the hub, and this
//! module only stores and reads.
//!
//! The cooldown is per rule: a rule that fires on every failed job would otherwise
//! send one notification per failure, and a hundred failures is one incident.

use aerie_core::{AerieError, Result};
use sqlx::{AnyPool, Row};

/// The most notifications one rule keeps while quiet hours or a digest hold them.
///
/// A held notification is one row, and an audit storm inside a quiet window would
/// otherwise add one row per event until the window closes. The newest rows are
/// kept, because a digest that names a few events should name the recent ones; the
/// digest says when the cap was reached so a reader knows the count is a floor.
pub const HELD_CAP: usize = 500;

/// One stored rule.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Rule {
    /// The identifier.
    pub id: String,
    /// The name an operator types.
    pub name: String,
    /// The audit action, exactly, or a prefix that ends with `.*`.
    pub action: String,
    /// A `path=value` filter over the detail, when the rule has one.
    pub filter: Option<String>,
    /// The severity that the notification carries.
    pub severity: String,
    /// `local`, or the URL to post to.
    pub target: String,
    /// Seconds between two sends of this rule.
    pub cooldown_secs: i64,
    /// When the rule last sent, in Unix seconds.
    pub last_sent_at: Option<i64>,
    /// Whether the reader applies the rule.
    pub enabled: bool,
    /// The minute of the day that quiet hours start, when the rule has them.
    pub quiet_start: Option<i64>,
    /// The minute of the day that quiet hours end.
    pub quiet_end: Option<i64>,
    /// The zone those minutes are in, for example `Europe/London`.
    pub timezone: Option<String>,
    /// The minute of the day a digest is sent, when the rule sends one.
    pub digest_at: Option<i64>,
    /// How many deliveries have failed in a row.
    pub attempts: i64,
    /// The earliest time a retry may run, in Unix seconds.
    pub retry_after: Option<i64>,
    /// The channel this rule sends through, when it names one.
    pub channel_id: Option<String>,
}

impl Rule {
    /// Returns true when `action` is what this rule watches.
    ///
    /// A rule whose action ends with `.*` matches every action that starts with
    /// the part before the star. A rule with no star matches one action, so a
    /// typo watches nothing instead of watching everything.
    #[must_use]
    pub fn watches(&self, action: &str) -> bool {
        // The dot before the star is part of the prefix, so `job.*` matches
        // `job.finished` and not `jobs.finished`.
        match self.action.strip_suffix('*') {
            Some(prefix) => action.starts_with(prefix),
            None => action == self.action,
        }
    }

    /// Returns true when this rule may send now.
    ///
    /// Both brakes apply: the cooldown between two sends, and the backoff after a
    /// delivery that failed. A receiver that is down is not asked again until its
    /// delay has passed.
    #[must_use]
    pub fn cooled_down(&self, now: i64) -> bool {
        if let Some(retry) = self.retry_after
            && now < retry
        {
            return false;
        }
        match self.last_sent_at {
            Some(sent) => now.saturating_sub(sent) >= self.cooldown_secs,
            None => true,
        }
    }

    /// Returns the delay before the next attempt after `attempts` failures.
    ///
    /// 30 seconds, then 2 minutes, then 10, then 30, then an hour, and the hour is
    /// the floor for everything after. The numbers are the wait between attempts,
    /// not a schedule, so a receiver that comes back is reached within the hour.
    #[must_use]
    pub fn backoff_secs(attempts: i64) -> i64 {
        match attempts {
            0 | 1 => 30,
            2 => 120,
            3 => 600,
            4 => 1_800,
            _ => 3_600,
        }
    }

    /// Returns true when this rule holds its notifications right now.
    ///
    /// A window that starts after it ends wraps midnight, so `22:00-07:00` is
    /// quiet at 23:00 and at 06:00 and not at noon. A rule with no window is
    /// never quiet.
    #[must_use]
    pub fn quiet_at(&self, minutes: i64) -> bool {
        match (self.quiet_start, self.quiet_end) {
            (Some(start), Some(end)) if start < end => minutes >= start && minutes < end,
            (Some(start), Some(end)) => minutes >= start || minutes < end,
            _ => false,
        }
    }

    /// Returns the zone the window is in, or UTC when the rule has none.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the stored name is not a zone. A
    /// stored name was checked when the rule was added, so this is a guard.
    pub fn zone(&self) -> Result<chrono_tz::Tz> {
        match self.timezone.as_deref() {
            Some(name) => name
                .parse::<chrono_tz::Tz>()
                .map_err(|_| AerieError::Invalid(format!("{name:?} is not a time zone"))),
            None => Ok(chrono_tz::UTC),
        }
    }

    /// Returns true when the target is a URL.
    #[must_use]
    pub fn is_webhook(&self) -> bool {
        self.target != "local"
    }
}

/// Adds one rule and returns its identifier.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the name or the action is empty or the
/// target is neither `local` nor an `http(s)` URL, and
/// [`AerieError::Storage`] when the insert fails, including a duplicate name.
/// A rule to add.
///
/// The fields are named because a rule is nine values that a reader has to keep
/// straight, and the third positional argument of a function is not a place to keep
/// anything straight.
#[derive(Clone, Debug)]
pub struct NewRule<'a> {
    /// The name an operator types.
    pub name: &'a str,
    /// The audit action, exactly, or a prefix that ends with `*`.
    pub action: &'a str,
    /// A `path=value` filter over the detail.
    pub filter: Option<&'a str>,
    /// The severity the notification carries.
    pub severity: &'a str,
    /// `local`, or the URL to post to.
    pub target: &'a str,
    /// The sealed secret, for a webhook target.
    pub secret_encrypted: Option<&'a str>,
    /// Seconds between two sends.
    pub cooldown_secs: i64,
    /// Quiet hours as two minutes of the day and an IANA zone.
    pub quiet: Option<(i64, i64, &'a str)>,
    /// The minute of the day a digest is sent, when the rule sends one.
    pub digest_at: Option<i64>,
    /// The channel this rule sends through. A rule with a channel uses the channel's kind
    /// and target instead of its own.
    pub channel_id: Option<&'a str>,
}

impl Default for NewRule<'_> {
    fn default() -> Self {
        Self {
            name: "",
            action: "",
            filter: None,
            severity: "warning",
            target: "local",
            secret_encrypted: None,
            cooldown_secs: 60,
            quiet: None,
            digest_at: None,
            channel_id: None,
        }
    }
}

/// Adds one rule and returns its identifier.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a field fails its check, and
/// [`AerieError::Storage`] when the insert fails, including a duplicate name.
pub async fn add(pool: &AnyPool, rule: &NewRule<'_>) -> Result<String> {
    let name = rule.name.trim();
    if name.is_empty() || name.chars().any(char::is_whitespace) {
        return Err(AerieError::Invalid(
            "a rule needs a name with no spaces".to_owned(),
        ));
    }
    if rule.action.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a rule needs an audit action to watch".to_owned(),
        ));
    }
    // A rule that names a channel takes its address from that row, so its own target is
    // the word `channel` and there is nothing to validate here.
    if rule.channel_id.is_none()
        && rule.target != "local"
        && !(rule.target.starts_with("https://") || rule.target.starts_with("http://"))
    {
        return Err(AerieError::Invalid(
            "a target is `local` or an http(s) URL".to_owned(),
        ));
    }
    if rule.cooldown_secs < 0 {
        return Err(AerieError::Invalid(
            "a cooldown cannot be negative".to_owned(),
        ));
    }
    // A window is two minutes of the day and a zone, so the same rule keeps its
    // hours across a daylight-saving change.
    if let Some((start, end, zone)) = rule.quiet {
        if !(0..1440).contains(&start) || !(0..1440).contains(&end) {
            return Err(AerieError::Invalid(
                "quiet hours are minutes of the day, from 0 to 1439".to_owned(),
            ));
        }
        if start == end {
            return Err(AerieError::Invalid(
                "quiet hours that start and end together cover nothing".to_owned(),
            ));
        }
        zone.parse::<chrono_tz::Tz>()
            .map_err(|_| AerieError::Invalid(format!("{zone:?} is not an IANA time zone name")))?;
    }
    if let Some(minute) = rule.digest_at
        && !(0..1440).contains(&minute)
    {
        return Err(AerieError::Invalid(
            "a digest time is a minute of the day, from 0 to 1439".to_owned(),
        ));
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO notification_rules (id, name, action, filter, severity, target, \
         secret_encrypted, cooldown_secs, last_sent_at, enabled, created_at, quiet_start, \
         quiet_end, timezone, digest_at, channel_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, NULL, 1, $9, $10, $11, $12, $13, $14)",
    )
    .bind(&id)
    .bind(name)
    .bind(rule.action.trim())
    .bind(rule.filter)
    .bind(rule.severity)
    .bind(rule.target)
    .bind(rule.secret_encrypted)
    .bind(rule.cooldown_secs)
    .bind(aerie_core::now_unix())
    .bind(rule.quiet.map(|(start, _, _)| start))
    .bind(rule.quiet.map(|(_, end, _)| end))
    .bind(rule.quiet.map(|(_, _, zone)| zone))
    .bind(rule.digest_at)
    .bind(rule.channel_id)
    .execute(pool)
    .await?;
    // An audit row names the rule and the pattern; it never holds the secret, and
    // the sealed value is not the secret.
    crate::append_audit(
        pool,
        None,
        None,
        "notification_rule.added",
        &serde_json::json!({
            "rule_id": id,
            "name": name,
            "action": rule.action,
            "severity": rule.severity,
            "target": rule.target,
            "cooldown_secs": rule.cooldown_secs,
            "quiet": rule.quiet.map(|(start, end, _)| format!("{start}-{end}")),
            "digest_at": rule.digest_at,
        }),
    )
    .await?;
    Ok(id)
}

/// Lists the rules, newest last.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &AnyPool) -> Result<Vec<Rule>> {
    let rows = sqlx::query(
        "SELECT id, name, action, filter, severity, target, cooldown_secs, last_sent_at, \
         enabled, quiet_start, quiet_end, timezone, attempts, retry_after, digest_at, \
         channel_id FROM notification_rules ORDER BY created_at, name",
    )
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_from_sql).collect()
}

/// Returns the rules that the reader applies.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn enabled(pool: &AnyPool) -> Result<Vec<Rule>> {
    Ok(list(pool)
        .await?
        .into_iter()
        .filter(|rule| rule.enabled)
        .collect())
}

/// Returns one rule by name.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn get(pool: &AnyPool, name: &str) -> Result<Option<Rule>> {
    let row = sqlx::query(
        "SELECT id, name, action, filter, severity, target, cooldown_secs, last_sent_at, \
         enabled, quiet_start, quiet_end, timezone, attempts, retry_after, digest_at, \
         channel_id FROM notification_rules WHERE name = $1",
    )
    .bind(name)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(row_from_sql).transpose()
}

/// Puts a rule in `enabled` state and returns it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when no rule has that name, and
/// [`AerieError::Storage`] when the update fails.
pub async fn set_enabled(pool: &AnyPool, name: &str, enabled: bool) -> Result<()> {
    let result = sqlx::query("UPDATE notification_rules SET enabled = $1 WHERE name = $2")
        .bind(i64::from(enabled))
        .bind(name)
        .execute(pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AerieError::Invalid(format!("no rule named {name}")));
    }
    Ok(())
}

/// Removes one rule.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when no rule has that name, and
/// [`AerieError::Storage`] when the delete fails.
pub async fn remove(pool: &AnyPool, name: &str) -> Result<()> {
    let result = sqlx::query("DELETE FROM notification_rules WHERE name = $1")
        .bind(name)
        .execute(pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AerieError::Invalid(format!("no rule named {name}")));
    }
    Ok(())
}

/// Records one successful delivery: the cooldown starts and the backoff clears.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn mark_delivered(pool: &AnyPool, id: &str, now: i64) -> Result<()> {
    sqlx::query(
        "UPDATE notification_rules SET last_sent_at = $1, attempts = 0, retry_after = NULL \
         WHERE id = $2",
    )
    .bind(now)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Records one failed delivery and returns the delay before the next attempt.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn mark_failed(pool: &AnyPool, id: &str, now: i64) -> Result<i64> {
    let attempts: i64 = sqlx::query_scalar("SELECT attempts FROM notification_rules WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .unwrap_or(0);
    let attempts = attempts.saturating_add(1);
    let delay = Rule::backoff_secs(attempts);
    sqlx::query("UPDATE notification_rules SET attempts = $1, retry_after = $2 WHERE id = $3")
        .bind(attempts)
        .bind(now.saturating_add(delay))
        .bind(id)
        .execute(pool)
        .await?;
    Ok(delay)
}

/// Returns the sealed secret of a webhook rule, when it has one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn secret_of(pool: &AnyPool, id: &str) -> Result<Option<String>> {
    let row = sqlx::query("SELECT secret_encrypted FROM notification_rules WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(row.try_get("secret_encrypted")?)
}

/// Records one notification that was held by quiet hours.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the insert fails.
pub async fn hold(
    pool: &AnyPool,
    rule_id: &str,
    event: &str,
    severity: &str,
    summary: &str,
    ts: i64,
) -> Result<()> {
    let mut transaction = pool.begin().await?;
    // Make room before inserting: at the cap, the oldest held row goes and the
    // newest stays. The subquery keeps the newest HELD_CAP - 1 rows, so the insert
    // below cannot take the table over the cap, and a rule under the cap deletes
    // nothing.
    sqlx::query(
        "DELETE FROM notification_pending WHERE rule_id = $1 AND id NOT IN (\
         SELECT id FROM notification_pending WHERE rule_id = $1 ORDER BY id DESC LIMIT $2)",
    )
    .bind(rule_id)
    .bind(i64::try_from(HELD_CAP - 1).unwrap_or(i64::MAX))
    .execute(&mut *transaction)
    .await?;
    sqlx::query(
        "INSERT INTO notification_pending (rule_id, event, severity, summary, ts) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(rule_id)
    .bind(event)
    .bind(severity)
    .bind(summary)
    .bind(ts)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

/// Returns the held notifications of one rule, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn held(pool: &AnyPool, rule_id: &str) -> Result<Vec<(String, String, String, i64)>> {
    let rows = sqlx::query(
        "SELECT event, severity, summary, ts FROM notification_pending WHERE rule_id = $1 \
         ORDER BY id",
    )
    .bind(rule_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get("event")?,
                row.try_get("severity")?,
                row.try_get("summary")?,
                row.try_get("ts")?,
            ))
        })
        .collect()
}

/// Deletes the held notifications of one rule.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the delete fails.
pub async fn clear_held(pool: &AnyPool, rule_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM notification_pending WHERE rule_id = $1")
        .bind(rule_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Returns every rule that holds at least one notification, with the count.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn rules_with_held(pool: &AnyPool) -> Result<Vec<(String, i64)>> {
    let rows =
        sqlx::query("SELECT rule_id, COUNT(*) AS held FROM notification_pending GROUP BY rule_id")
            .fetch_all(pool)
            .await?;
    rows.iter()
        .map(|row| Ok((row.try_get("rule_id")?, row.try_get::<i64, _>("held")?)))
        .collect()
}

/// Returns the audit identifier the reader has reached.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn cursor(pool: &AnyPool) -> Result<i64> {
    let row: Option<i64> =
        sqlx::query_scalar("SELECT last_id FROM notification_cursor WHERE name = 'audit'")
            .fetch_optional(pool)
            .await?;
    Ok(row.unwrap_or(0))
}

/// Moves the cursor forward. It never moves back, so two readers cannot rewind it.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn advance_cursor(pool: &AnyPool, to: i64) -> Result<()> {
    sqlx::query(
        "INSERT INTO notification_cursor (name, last_id) VALUES ('audit', $1) \
         ON CONFLICT (name) DO UPDATE SET last_id = excluded.last_id \
         WHERE excluded.last_id > notification_cursor.last_id",
    )
    .bind(to)
    .execute(pool)
    .await?;
    Ok(())
}

fn row_from_sql(row: &sqlx::any::AnyRow) -> Result<Rule> {
    Ok(Rule {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        action: row.try_get("action")?,
        filter: row.try_get("filter")?,
        severity: row.try_get("severity")?,
        target: row.try_get("target")?,
        cooldown_secs: row.try_get("cooldown_secs")?,
        last_sent_at: row.try_get("last_sent_at")?,
        enabled: row.try_get::<i64, _>("enabled")? != 0,
        quiet_start: row.try_get("quiet_start")?,
        quiet_end: row.try_get("quiet_end")?,
        timezone: row.try_get("timezone")?,
        digest_at: row.try_get("digest_at")?,
        channel_id: row.try_get("channel_id")?,
        attempts: row.try_get("attempts")?,
        retry_after: row.try_get("retry_after")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn pool() -> AnyPool {
        let store = Store::open_memory().await.unwrap();
        store.pool().clone()
    }

    /// One rule with the fields a test cares about and the rest at their defaults.
    fn rule<'a>(name: &'a str, action: &'a str) -> NewRule<'a> {
        NewRule {
            name,
            action,
            ..NewRule::default()
        }
    }

    #[tokio::test]
    async fn a_rule_round_trips() {
        let pool = pool().await;
        add(
            &pool,
            &NewRule {
                name: "failures",
                action: "job.finished",
                filter: Some("status=failed"),
                severity: "critical",
                ..NewRule::default()
            },
        )
        .await
        .unwrap();
        let rules = list(&pool).await.unwrap();
        assert_eq!(rules.len(), 1);
        let found = &rules[0];
        assert_eq!(found.name, "failures");
        assert_eq!(found.filter.as_deref(), Some("status=failed"));
        assert!(found.enabled);
        assert!(!found.is_webhook());
        assert!(found.cooled_down(aerie_core::now_unix()));
        assert!(found.quiet_start.is_none());
        assert!(found.digest_at.is_none());
    }

    #[tokio::test]
    async fn a_name_is_unique() {
        let pool = pool().await;
        add(&pool, &rule("one", "job.finished")).await.unwrap();
        assert!(
            add(&pool, &rule("one", "job.started")).await.is_err(),
            "two rules with one name would make `enable` ambiguous"
        );
    }

    #[tokio::test]
    async fn a_target_is_local_or_a_url() {
        let pool = pool().await;
        let bad = NewRule {
            target: "ftp://x",
            ..NewRule {
                name: "a",
                action: "job.finished",
                ..NewRule::default()
            }
        };
        assert!(add(&pool, &bad).await.is_err());
        let negative = NewRule {
            cooldown_secs: -1,
            ..NewRule {
                name: "b",
                action: "job.finished",
                ..NewRule::default()
            }
        };
        assert!(add(&pool, &negative).await.is_err());
        let good = NewRule {
            target: "https://x.test/h",
            ..NewRule {
                name: "c",
                action: "job.finished",
                ..NewRule::default()
            }
        };
        assert!(add(&pool, &good).await.is_ok());
    }

    #[tokio::test]
    async fn a_star_matches_a_prefix_and_a_plain_name_matches_one_action() {
        let pool = pool().await;
        add(&pool, &rule("jobs", "job.*")).await.unwrap();
        add(&pool, &rule("one", "machine.revoked")).await.unwrap();
        let rules = list(&pool).await.unwrap();
        let jobs = rules.iter().find(|found| found.name == "jobs").unwrap();
        let one = rules.iter().find(|found| found.name == "one").unwrap();
        assert!(jobs.watches("job.finished"));
        assert!(!jobs.watches("jobs.finished"));
        assert!(one.watches("machine.revoked"));
        assert!(!one.watches("machine.revoked.now"));
    }

    #[tokio::test]
    async fn the_cooldown_holds() {
        let pool = pool().await;
        let id = add(&pool, &rule("one", "job.finished")).await.unwrap();
        let now = aerie_core::now_unix();
        mark_delivered(&pool, &id, now).await.unwrap();
        let found = get(&pool, "one").await.unwrap().unwrap();
        assert!(!found.cooled_down(now + 30));
        assert!(found.cooled_down(now + found.cooldown_secs));
    }

    #[tokio::test]
    async fn a_failed_delivery_backs_off_and_a_success_clears_it() {
        let pool = pool().await;
        let id = add(&pool, &rule("one", "job.finished")).await.unwrap();
        let now = aerie_core::now_unix();
        assert_eq!(mark_failed(&pool, &id, now).await.unwrap(), 30);
        let found = get(&pool, "one").await.unwrap().unwrap();
        assert_eq!(found.attempts, 1);
        assert!(!found.cooled_down(now + 29));
        assert!(found.cooled_down(now + 30));
        assert_eq!(mark_failed(&pool, &id, now).await.unwrap(), 120);
        assert_eq!(mark_failed(&pool, &id, now).await.unwrap(), 600);
        assert_eq!(mark_failed(&pool, &id, now).await.unwrap(), 1_800);
        assert_eq!(mark_failed(&pool, &id, now).await.unwrap(), 3_600);
        assert_eq!(mark_failed(&pool, &id, now).await.unwrap(), 3_600);
        mark_delivered(&pool, &id, now + 4_000).await.unwrap();
        let found = get(&pool, "one").await.unwrap().unwrap();
        assert_eq!(found.attempts, 0);
        assert!(found.retry_after.is_none());
        assert!(!found.cooled_down(now + 4_000), "the cooldown starts again");
        assert!(found.cooled_down(now + 4_000 + found.cooldown_secs));
    }

    #[tokio::test]
    async fn quiet_hours_wrap_midnight_and_are_checked() {
        let pool = pool().await;
        add(
            &pool,
            &NewRule {
                name: "night",
                action: "job.finished",
                quiet: Some((22 * 60, 7 * 60, "Europe/London")),
                ..NewRule::default()
            },
        )
        .await
        .unwrap();
        let found = get(&pool, "night").await.unwrap().unwrap();
        assert!(found.quiet_at(23 * 60));
        assert!(found.quiet_at(6 * 60 + 59));
        assert!(!found.quiet_at(7 * 60));
        assert!(!found.quiet_at(12 * 60));
        assert_eq!(found.zone().unwrap().to_string(), "Europe/London");
        let empty = NewRule {
            name: "bad",
            action: "job.finished",
            quiet: Some((60, 60, "UTC")),
            ..NewRule::default()
        };
        assert!(add(&pool, &empty).await.is_err());
        let unknown = NewRule {
            name: "worse",
            action: "job.finished",
            quiet: Some((60, 120, "Mars/Olympus")),
            ..NewRule::default()
        };
        assert!(add(&pool, &unknown).await.is_err());
    }

    #[tokio::test]
    async fn a_digest_time_is_a_minute_of_the_day() {
        let pool = pool().await;
        let good = NewRule {
            name: "daily",
            action: "job.finished",
            digest_at: Some(9 * 60),
            ..NewRule::default()
        };
        add(&pool, &good).await.unwrap();
        assert_eq!(
            get(&pool, "daily").await.unwrap().unwrap().digest_at,
            Some(540)
        );
        let bad = NewRule {
            name: "nope",
            action: "job.finished",
            digest_at: Some(1_440),
            ..NewRule::default()
        };
        assert!(add(&pool, &bad).await.is_err());
    }

    #[tokio::test]
    async fn a_held_notification_round_trips() {
        let pool = pool().await;
        let id = add(&pool, &rule("night", "job.finished")).await.unwrap();
        hold(&pool, &id, "job.finished", "warning", "one", 10)
            .await
            .unwrap();
        hold(&pool, &id, "job.finished", "critical", "two", 11)
            .await
            .unwrap();
        let waiting = held(&pool, &id).await.unwrap();
        assert_eq!(waiting.len(), 2);
        assert_eq!(waiting[1].1, "critical");
        assert_eq!(rules_with_held(&pool).await.unwrap(), vec![(id.clone(), 2)]);
        clear_held(&pool, &id).await.unwrap();
        assert!(held(&pool, &id).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_rule_holds_at_most_the_cap_and_drops_the_oldest() {
        let pool = pool().await;
        let id = add(&pool, &rule("storm", "job.finished")).await.unwrap();
        for n in 0..=HELD_CAP {
            hold(
                &pool,
                &id,
                &format!("event.{n}"),
                "info",
                "summary",
                i64::try_from(n).unwrap(),
            )
            .await
            .unwrap();
        }
        let waiting = held(&pool, &id).await.unwrap();
        assert_eq!(waiting.len(), HELD_CAP);
        assert_eq!(waiting.first().unwrap().0, "event.1");
        assert_eq!(
            waiting.last().unwrap().0,
            format!("event.{HELD_CAP}"),
            "the newest event is kept"
        );
    }

    #[tokio::test]
    async fn the_cursor_never_moves_back() {
        let pool = pool().await;
        assert_eq!(cursor(&pool).await.unwrap(), 0);
        advance_cursor(&pool, 10).await.unwrap();
        advance_cursor(&pool, 4).await.unwrap();
        assert_eq!(cursor(&pool).await.unwrap(), 10);
    }

    #[tokio::test]
    async fn remove_and_enable_name_the_rule() {
        let pool = pool().await;
        add(&pool, &rule("one", "job.finished")).await.unwrap();
        set_enabled(&pool, "one", false).await.unwrap();
        assert!(enabled(&pool).await.unwrap().is_empty());
        assert!(set_enabled(&pool, "gone", false).await.is_err());
        remove(&pool, "one").await.unwrap();
        assert!(remove(&pool, "one").await.is_err());
    }
}
