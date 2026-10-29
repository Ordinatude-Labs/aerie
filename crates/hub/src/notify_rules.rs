//! The reader that turns audit actions into notifications.
//!
//! A rule is a row; this loop is what applies it. Once a second it reads the audit
//! rows past a stored cursor, matches them against the enabled rules, sends what
//! matches, and moves the cursor. A restart resumes from the cursor, so a rule does
//! not replay the log and a rule added later starts at the present instead of the
//! beginning.
//!
//! Two properties matter more than the loop. A notification never notifies about a
//! notification: actions that start with `notification` are skipped, so a rule that
//! matches too much cannot feed itself. And a summary is built from the action name
//! and the machine, never from the detail, because the detail of a job holds an
//! argument vector and a working directory.

use std::path::Path;

use aerie_core::{AerieError, Result};
use aerie_store::notification_rules::{self, Rule};
use sqlx::Row;

use crate::notify::{Notification, Severity};
use crate::transport::HubContext;

/// How many audit rows one tick reads. A backlog drains over several ticks, which
/// is better than one tick that holds the database while it sends.
const BATCH: i64 = 200;

/// Runs the reader until the process stops.
///
/// A tick that fails is logged and the next one runs: a rule engine that stops on
/// one bad row stops for good, and a notification is not worth a listener going
/// quiet.
pub async fn run(context: std::sync::Arc<HubContext>, data_dir: std::path::PathBuf) {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(1));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        match tick(context.as_ref(), &data_dir).await {
            Ok(0) => {}
            Ok(count) => tracing::info!(count, "notifications sent"),
            Err(error) => tracing::warn!(%error, "the notification reader stopped this tick"),
        }
    }
}

/// Reads the audit log once and sends what the rules match.
///
/// Returns how many notifications were sent.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails, and
/// [`AerieError::Crypto`] when a webhook rule's secret cannot be opened.
pub async fn tick(context: &HubContext, data_dir: &Path) -> Result<usize> {
    let pool = context.store.pool();
    let rules = notification_rules::enabled(pool).await?;
    let from = notification_rules::cursor(pool).await?;
    let rows = sqlx::query(
        "SELECT id, ts, machine_id, action, detail_json FROM audit_events \
         WHERE id > $1 ORDER BY id LIMIT $2",
    )
    .bind(from)
    .bind(BATCH)
    .fetch_all(pool)
    .await?;
    if rows.is_empty() {
        return Ok(0);
    }
    let mut cursor = from;
    let mut sent = 0usize;
    let now = aerie_core::now_unix();
    for row in &rows {
        let id: i64 = row.try_get("id")?;
        cursor = cursor.max(id);
        if rules.is_empty() {
            continue;
        }
        let action: String = row.try_get("action")?;
        if action.starts_with("notification") {
            continue;
        }
        let machine: Option<String> = row.try_get("machine_id")?;
        let detail: String = row.try_get("detail_json")?;
        let detail: serde_json::Value =
            serde_json::from_str(&detail).unwrap_or(serde_json::Value::Null);
        for rule in &rules {
            if !rule.watches(&action) || !cooled(rule, now) {
                continue;
            }
            if let Some(filter) = rule.filter.as_deref()
                && !crate::hooks::matches_filter(Some(&detail), filter)
            {
                continue;
            }
            let severity = Severity::parse(&rule.severity)?;
            let summary = summary_for(&action, machine.as_deref(), &detail);
            // Quiet hours hold a notification instead of dropping it: the owner
            // asked not to be woken, not to be kept ignorant. So does a rule with
            // a daily digest until its hour comes round.
            if quiet_now(rule, now) || !digest_due(rule, now) {
                notification_rules::hold(pool, &rule.id, &action, severity.as_str(), &summary, now)
                    .await?;
                continue;
            }
            // A window that has just closed sends what it held, as one digest.
            if !notification_rules::held(pool, &rule.id).await?.is_empty() {
                if flush(pool, data_dir, rule).await? {
                    sent += 1;
                }
                continue;
            }
            let note = Notification::new(&action, severity, &summary, None)?;
            if send(pool, data_dir, rule, &note).await? {
                notification_rules::mark_delivered(pool, &rule.id, now).await?;
                sent += 1;
            } else {
                // A failed delivery grows the wait, so a receiver that is down is
                // not asked again on every tick.
                let delay = notification_rules::mark_failed(pool, &rule.id, now).await?;
                tracing::warn!(rule = %rule.name, delay, "the notification failed; retrying later");
            }
        }
    }
    notification_rules::advance_cursor(pool, cursor).await?;
    Ok(sent)
}

/// Sends one notification for one rule.
///
/// A failed delivery is logged and the rule is not marked as sent, so the next tick
/// tries again once the cooldown allows it. A webhook rule with no secret is a
/// configuration error and is skipped rather than sent unsigned.
async fn send(
    pool: &sqlx::SqlitePool,
    data_dir: &Path,
    rule: &Rule,
    note: &Notification,
) -> Result<bool> {
    if !rule.is_webhook() {
        tracing::info!(rule = %rule.name, "{}", note.line());
        aerie_store::append_audit(
            pool,
            None,
            None,
            "notification",
            &serde_json::json!({
                "rule": rule.name,
                "event": note.event,
                "severity": note.severity.as_str(),
                "summary": note.summary,
                "transport": "local",
            }),
        )
        .await?;
        return Ok(true);
    }
    let sealed = notification_rules::secret_of(pool, &rule.id).await?;
    let Some(sealed) = sealed else {
        tracing::warn!(
            rule = %rule.name,
            "this rule has no secret, so the notification is not sent"
        );
        return Ok(false);
    };
    let master = load_master(data_dir)?;
    let secret = aerie_store::secret_store::SecretStore::new(&master)?.open(&sealed)?;
    let timestamp = aerie_core::now_unix();
    let body = note.body(timestamp);
    match crate::notify::post(&rule.target, secret.expose(), timestamp, &body).await {
        Ok(status) if status == 200 || status == 204 => {
            aerie_store::append_audit(
                pool,
                None,
                None,
                "notification",
                &serde_json::json!({
                    "rule": rule.name,
                    "event": note.event,
                    "severity": note.severity.as_str(),
                    "summary": note.summary,
                    "transport": "webhook",
                    "status": status,
                }),
            )
            .await?;
            Ok(true)
        }
        Ok(status) => {
            tracing::warn!(
                rule = %rule.name,
                status,
                "the webhook refused the notification; the next tick tries again"
            );
            Ok(false)
        }
        Err(error) => {
            tracing::warn!(rule = %rule.name, %error, "the notification was not delivered");
            Ok(false)
        }
    }
}

/// Returns the line that a notification carries for one audit row.
///
/// The action and the machine, plus a `status` when the detail has one. Nothing
/// else: a job's detail holds its argument vector and its working directory, and a
/// notification leaves the machine.
fn summary_for(action: &str, machine: Option<&str>, detail: &serde_json::Value) -> String {
    let mut line = action.to_owned();
    if let Some(status) = detail.get("status").and_then(serde_json::Value::as_str) {
        line.push_str(&format!(": {status}"));
    }
    if let Some(machine) = machine {
        line.push_str(&format!(" on {}", &machine[..machine.len().min(8)]));
    }
    line
}

/// Returns true when this rule is inside its quiet hours.
///
/// The window is minutes of the day in the rule's own zone, so a rule written in
/// `Europe/London` keeps 22:00 local across a daylight-saving change.
fn quiet_now(rule: &Rule, now: i64) -> bool {
    if rule.quiet_start.is_none() || rule.quiet_end.is_none() {
        return false;
    }
    let Ok(zone) = rule.zone() else {
        return false;
    };
    let Some(local) =
        chrono::DateTime::from_timestamp(now, 0).map(|stamp| stamp.with_timezone(&zone))
    else {
        return false;
    };
    use chrono::Timelike as _;
    let minutes = i64::from(local.hour()) * 60 + i64::from(local.minute());
    rule.quiet_at(minutes)
}

/// Returns true when this rule is waiting for its daily digest hour.
///
/// A rule with no digest time is never waiting. A rule that has one holds
/// everything until the local time reaches it, and after a restart it sends at the
/// first tick past the hour rather than losing the day: the comparison is against
/// today's digest moment, not against the exact second.
fn digest_due(rule: &Rule, now: i64) -> bool {
    let Some(minute) = rule.digest_at else {
        return true;
    };
    let Ok(zone) = rule.zone() else {
        return true;
    };
    let Some(local) =
        chrono::DateTime::from_timestamp(now, 0).map(|stamp| stamp.with_timezone(&zone))
    else {
        return true;
    };
    use chrono::{Datelike as _, TimeZone as _};
    let Some(midnight) = zone
        .with_ymd_and_hms(local.year(), local.month(), local.day(), 0, 0, 0)
        .single()
    else {
        return true;
    };
    let due = midnight.timestamp() + minute * 60;
    let sent_today = rule.last_sent_at.is_some_and(|sent| sent >= due);
    now >= due && !sent_today
}

/// Sends what one rule held during quiet hours and clears it.
///
/// Returns true when the digest left. A digest that cannot be delivered keeps its
/// rows, so the next attempt says the same thing.
pub async fn flush(pool: &sqlx::SqlitePool, data_dir: &Path, rule: &Rule) -> Result<bool> {
    let held = notification_rules::held(pool, &rule.id).await?;
    if held.is_empty() {
        return Ok(false);
    }
    let (severity, summary) = digest_of(&held);
    let note = Notification::new(&rule.action, severity, &summary, None)?;
    if send(pool, data_dir, rule, &note).await? {
        notification_rules::clear_held(pool, &rule.id).await?;
        notification_rules::mark_delivered(pool, &rule.id, aerie_core::now_unix()).await?;
        Ok(true)
    } else {
        let delay = notification_rules::mark_failed(pool, &rule.id, aerie_core::now_unix()).await?;
        tracing::warn!(rule = %rule.name, delay, "the digest failed; retrying later");
        Ok(false)
    }
}

/// Returns the severity and the line of a digest.
///
/// The highest severity seen wins, so a digest of warnings and one critical is
/// critical. The line names the count and the first few events, which is what a
/// reader needs to decide whether to open the log.
#[must_use]
pub fn digest_of(held: &[(String, String, String, i64)]) -> (Severity, String) {
    let mut worst = Severity::Info;
    let mut events: Vec<&str> = Vec::new();
    for (event, severity, _, _) in held {
        let seen = Severity::parse(severity).unwrap_or(Severity::Info);
        worst = match (worst, seen) {
            (Severity::Critical, _) | (_, Severity::Critical) => Severity::Critical,
            (Severity::Warning, _) | (_, Severity::Warning) => Severity::Warning,
            _ => Severity::Info,
        };
        if !events.contains(&event.as_str()) {
            events.push(event);
        }
    }
    let shown: Vec<&str> = events.iter().take(3).copied().collect();
    let more = events.len().saturating_sub(shown.len());
    let mut line = format!(
        "{} held during quiet hours: {}",
        held.len(),
        shown.join(", ")
    );
    if more > 0 {
        line.push_str(&format!(
            " and {more} other event{}",
            if more == 1 { "" } else { "s" }
        ));
    }
    (worst, line)
}

/// Returns true when this rule may send now.
fn cooled(rule: &Rule, now: i64) -> bool {
    rule.cooled_down(now)
}

/// Loads the master key, which opens a sealed webhook secret.
fn load_master(data_dir: &Path) -> Result<aerie_store::secret_store::MasterKey> {
    let path = data_dir.join("master.key");
    if !path.is_file() {
        return Err(AerieError::Config(format!(
            "no master key at {}; this hub cannot open a notification secret",
            path.display()
        )));
    }
    aerie_store::secret_store::MasterKey::load_or_create(&path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_summary_names_the_action_the_status_and_the_machine() {
        let detail = serde_json::json!({"status": "failed", "argv": ["rm", "-rf", "/tmp/x"]});
        let line = summary_for("job.finished", Some("84a26540-8de0"), &detail);
        assert_eq!(line, "job.finished: failed on 84a26540");
        assert!(
            !line.contains("/tmp"),
            "the summary carries no path: {line}"
        );
    }

    #[test]
    fn a_digest_names_the_count_the_events_and_the_worst_severity() {
        let held = vec![
            (
                "job.finished".to_owned(),
                "warning".to_owned(),
                "one".to_owned(),
                1,
            ),
            (
                "job.finished".to_owned(),
                "critical".to_owned(),
                "two".to_owned(),
                2,
            ),
            (
                "schedule.paused".to_owned(),
                "info".to_owned(),
                "three".to_owned(),
                3,
            ),
        ];
        let (severity, line) = digest_of(&held);
        assert_eq!(severity, Severity::Critical);
        assert_eq!(
            line,
            "3 held during quiet hours: job.finished, schedule.paused"
        );
    }

    #[test]
    fn a_long_digest_counts_the_events_it_does_not_name() {
        let held: Vec<(String, String, String, i64)> = ["a", "b", "c", "d", "e"]
            .iter()
            .enumerate()
            .map(|(index, event)| {
                (
                    (*event).to_owned(),
                    "info".to_owned(),
                    "x".to_owned(),
                    i64::try_from(index).unwrap(),
                )
            })
            .collect();
        let (severity, line) = digest_of(&held);
        assert_eq!(severity, Severity::Info);
        assert_eq!(
            line,
            "5 held during quiet hours: a, b, c and 2 other events"
        );
    }

    #[test]
    fn a_digest_waits_for_its_hour_and_then_goes_once() {
        use chrono::{TimeZone as _, Utc};
        let noon = Utc
            .with_ymd_and_hms(2026, 10, 29, 12, 0, 0)
            .single()
            .unwrap()
            .timestamp();
        let mut rule = Rule {
            id: "r".to_owned(),
            name: "daily".to_owned(),
            action: "job.finished".to_owned(),
            filter: None,
            severity: "warning".to_owned(),
            target: "local".to_owned(),
            cooldown_secs: 0,
            last_sent_at: None,
            enabled: true,
            quiet_start: None,
            quiet_end: None,
            timezone: Some("UTC".to_owned()),
            digest_at: Some(9 * 60),
            attempts: 0,
            retry_after: None,
        };
        // 12:00 is past 09:00 and nothing has been sent today, so it is due.
        assert!(digest_due(&rule, noon));
        // Having sent at noon, it is not due again until tomorrow.
        rule.last_sent_at = Some(noon);
        assert!(!digest_due(&rule, noon + 60));
        assert!(!digest_due(&rule, noon + 3600));
        assert!(digest_due(&rule, noon + 86_400));
        // A rule with no digest time is always due, and so is one whose zone is
        // unreadable: a bad zone must not silence a rule for ever.
        rule.digest_at = None;
        assert!(digest_due(&rule, noon));
        rule.digest_at = Some(9 * 60);
        rule.timezone = Some("Mars/Olympus".to_owned());
        assert!(digest_due(&rule, noon));
    }

    #[test]
    fn a_summary_without_a_status_is_the_action_alone() {
        let line = summary_for("machine.revoked", None, &serde_json::json!({}));
        assert_eq!(line, "machine.revoked");
    }
}
