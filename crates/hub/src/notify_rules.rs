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
         WHERE id > ? ORDER BY id LIMIT ?",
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
            let note = Notification::new(&action, severity, &summary, None)?;
            if send(context, data_dir, rule, &note).await? {
                notification_rules::mark_sent(pool, &rule.id, now).await?;
                sent += 1;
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
    context: &HubContext,
    data_dir: &Path,
    rule: &Rule,
    note: &Notification,
) -> Result<bool> {
    let pool = context.store.pool();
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
    fn a_summary_without_a_status_is_the_action_alone() {
        let line = summary_for("machine.revoked", None, &serde_json::json!({}));
        assert_eq!(line, "machine.revoked");
    }
}
