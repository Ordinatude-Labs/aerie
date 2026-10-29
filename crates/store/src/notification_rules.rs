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
use sqlx::{Row, SqlitePool};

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
    #[must_use]
    pub fn cooled_down(&self, now: i64) -> bool {
        match self.last_sent_at {
            Some(sent) => now.saturating_sub(sent) >= self.cooldown_secs,
            None => true,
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
#[allow(clippy::too_many_arguments)]
pub async fn add(
    pool: &SqlitePool,
    name: &str,
    action: &str,
    filter: Option<&str>,
    severity: &str,
    target: &str,
    secret_encrypted: Option<&str>,
    cooldown_secs: i64,
) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_whitespace) {
        return Err(AerieError::Invalid(
            "a rule needs a name with no spaces".to_owned(),
        ));
    }
    if action.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a rule needs an audit action to watch".to_owned(),
        ));
    }
    if target != "local" && !(target.starts_with("https://") || target.starts_with("http://")) {
        return Err(AerieError::Invalid(
            "a target is `local` or an http(s) URL".to_owned(),
        ));
    }
    if cooldown_secs < 0 {
        return Err(AerieError::Invalid(
            "a cooldown cannot be negative".to_owned(),
        ));
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO notification_rules (id, name, action, filter, severity, target, \
         secret_encrypted, cooldown_secs, last_sent_at, enabled, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, 1, ?)",
    )
    .bind(&id)
    .bind(name)
    .bind(action.trim())
    .bind(filter)
    .bind(severity)
    .bind(target)
    .bind(secret_encrypted)
    .bind(cooldown_secs)
    .bind(aerie_core::now_unix())
    .execute(pool)
    .await?;
    Ok(id)
}

/// Lists the rules, newest last.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &SqlitePool) -> Result<Vec<Rule>> {
    let rows = sqlx::query(
        "SELECT id, name, action, filter, severity, target, cooldown_secs, last_sent_at, \
         enabled FROM notification_rules ORDER BY created_at, name",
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
pub async fn enabled(pool: &SqlitePool) -> Result<Vec<Rule>> {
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
pub async fn get(pool: &SqlitePool, name: &str) -> Result<Option<Rule>> {
    let row = sqlx::query(
        "SELECT id, name, action, filter, severity, target, cooldown_secs, last_sent_at, \
         enabled FROM notification_rules WHERE name = ?",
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
pub async fn set_enabled(pool: &SqlitePool, name: &str, enabled: bool) -> Result<()> {
    let result = sqlx::query("UPDATE notification_rules SET enabled = ? WHERE name = ?")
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
pub async fn remove(pool: &SqlitePool, name: &str) -> Result<()> {
    let result = sqlx::query("DELETE FROM notification_rules WHERE name = ?")
        .bind(name)
        .execute(pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AerieError::Invalid(format!("no rule named {name}")));
    }
    Ok(())
}

/// Records that a rule sent now.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn mark_sent(pool: &SqlitePool, id: &str, now: i64) -> Result<()> {
    sqlx::query("UPDATE notification_rules SET last_sent_at = ? WHERE id = ?")
        .bind(now)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Returns the sealed secret of a webhook rule, when it has one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn secret_of(pool: &SqlitePool, id: &str) -> Result<Option<String>> {
    let row = sqlx::query("SELECT secret_encrypted FROM notification_rules WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(row.try_get("secret_encrypted")?)
}

/// Returns the audit identifier the reader has reached.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn cursor(pool: &SqlitePool) -> Result<i64> {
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
pub async fn advance_cursor(pool: &SqlitePool, to: i64) -> Result<()> {
    sqlx::query(
        "INSERT INTO notification_cursor (name, last_id) VALUES ('audit', ?) \
         ON CONFLICT (name) DO UPDATE SET last_id = excluded.last_id \
         WHERE excluded.last_id > notification_cursor.last_id",
    )
    .bind(to)
    .execute(pool)
    .await?;
    Ok(())
}

fn row_from_sql(row: &sqlx::sqlite::SqliteRow) -> Result<Rule> {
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn pool() -> SqlitePool {
        let store = Store::open_memory().await.unwrap();
        store.pool().clone()
    }

    #[tokio::test]
    async fn a_rule_round_trips() {
        let pool = pool().await;
        add(
            &pool,
            "failures",
            "job.finished",
            Some("status=failed"),
            "critical",
            "local",
            None,
            60,
        )
        .await
        .unwrap();
        let rules = list(&pool).await.unwrap();
        assert_eq!(rules.len(), 1);
        let rule = &rules[0];
        assert_eq!(rule.name, "failures");
        assert_eq!(rule.filter.as_deref(), Some("status=failed"));
        assert!(rule.enabled);
        assert!(!rule.is_webhook());
        assert!(rule.cooled_down(aerie_core::now_unix()));
    }

    #[tokio::test]
    async fn a_name_is_unique() {
        let pool = pool().await;
        add(&pool, "one", "job.finished", None, "info", "local", None, 0)
            .await
            .unwrap();
        assert!(
            add(&pool, "one", "job.started", None, "info", "local", None, 0)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_target_is_local_or_a_url() {
        let pool = pool().await;
        assert!(
            add(&pool, "a", "job.finished", None, "info", "ftp://x", None, 0)
                .await
                .is_err()
        );
        assert!(
            add(&pool, "b", "job.finished", None, "info", "local", None, -1)
                .await
                .is_err()
        );
        assert!(
            add(
                &pool,
                "c",
                "job.finished",
                None,
                "info",
                "https://x.test/h",
                None,
                0
            )
            .await
            .is_ok()
        );
    }

    #[tokio::test]
    async fn a_star_matches_a_prefix_and_a_plain_name_matches_one_action() {
        let pool = pool().await;
        add(&pool, "jobs", "job.*", None, "info", "local", None, 0)
            .await
            .unwrap();
        add(
            &pool,
            "one",
            "machine.revoked",
            None,
            "info",
            "local",
            None,
            0,
        )
        .await
        .unwrap();
        let rules = list(&pool).await.unwrap();
        let jobs = rules.iter().find(|rule| rule.name == "jobs").unwrap();
        let one = rules.iter().find(|rule| rule.name == "one").unwrap();
        assert!(jobs.watches("job.finished"));
        assert!(!jobs.watches("jobs.finished"));
        assert!(one.watches("machine.revoked"));
        assert!(!one.watches("machine.revoked.now"));
    }

    #[tokio::test]
    async fn the_cooldown_holds() {
        let pool = pool().await;
        let id = add(
            &pool,
            "one",
            "job.finished",
            None,
            "info",
            "local",
            None,
            60,
        )
        .await
        .unwrap();
        let now = aerie_core::now_unix();
        mark_sent(&pool, &id, now).await.unwrap();
        let rule = get(&pool, "one").await.unwrap().unwrap();
        assert!(!rule.cooled_down(now + 30));
        assert!(rule.cooled_down(now + 60));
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
        add(&pool, "one", "job.finished", None, "info", "local", None, 0)
            .await
            .unwrap();
        set_enabled(&pool, "one", false).await.unwrap();
        assert!(enabled(&pool).await.unwrap().is_empty());
        assert!(set_enabled(&pool, "gone", false).await.is_err());
        remove(&pool, "one").await.unwrap();
        assert!(remove(&pool, "one").await.is_err());
    }
}
