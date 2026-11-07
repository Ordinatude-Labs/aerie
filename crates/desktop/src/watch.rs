//! What the window tells a person who is not looking at it.
//!
//! A window that only reports while it has focus reports nothing: the work this hub does — a machine
//! waiting for a secret, a second hub taking the lease, an operator holding the fleet — happens
//! whether or not anybody is watching. So the window watches two of the hub's own answers on a
//! timer and says something when one changes.
//!
//! This module is the part that decides *what* changed. It is a pure comparison of two snapshots,
//! so the rule is tested without a bus, a clock, or a window. Sending is [`crate::notify`]'s job.

use serde_json::Value;

/// The hub's state as the watcher last saw it.
///
/// Only the fields a person must be told about are here. A count of machines, or an audit length,
/// changes constantly and is a thing to read, not a thing to be interrupted for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// The hub that holds the lease, or `None` when no hub does.
    pub lease_holder: Option<String>,
    /// The reason the fleet is held, or `None` when it is not.
    pub fleet_hold: Option<String>,
    /// True when a provider is stored and the running hub is not using it.
    pub restart_needed: bool,
    /// The secret requests waiting for a person, as `(lease, one line about it)`.
    pub waiting: Vec<(String, String)>,
    /// The command requests waiting for a person, as `(approval, one line about it)`.
    pub approvals: Vec<(String, String)>,
}

/// One thing worth telling somebody about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    /// The title of the notification.
    pub summary: String,
    /// The body.
    pub body: String,
}

/// Reads a snapshot from the answers the watcher asks for.
///
/// `status` is `/window/status`, `secrets` is `/window/secrets`, and `approvals` is
/// `/window/approvals`. A field that is absent is read as unchanged rather than as empty, so a hub
/// that does not answer one of them does not produce a notification about a change that did not
/// happen.
#[must_use]
pub fn snapshot(status: &Value, secrets: &Value, approvals: &Value) -> Snapshot {
    let lease = &status["hub_lease"];
    let lease_holder = lease["holder"].as_str().map(str::to_owned);
    let fleet_hold = status["fleet_hold"]["reason"].as_str().map(str::to_owned);
    let restart_needed = status["provider"]["restart_needed"] == Value::Bool(true);
    let waiting = secrets["requests"]
        .as_array()
        .map(|requests| {
            requests
                .iter()
                .filter_map(|request| {
                    let lease = request["lease"].as_str()?;
                    let purpose = request["purpose"]
                        .as_str()
                        .filter(|text| !text.is_empty())
                        .unwrap_or("a secret is needed");
                    let machine = request["machine"].as_str().unwrap_or("a machine");
                    Some((lease.to_owned(), format!("{machine}: {purpose}")))
                })
                .collect()
        })
        .unwrap_or_default();
    // A command a model proposed is the one thing here a person must answer before work can go on,
    // so it is read the same way: by identifier, so a request already shown is not shown again.
    let approvals = approvals["approvals"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let id = row["id"].as_str()?;
                    let argv: Vec<&str> = row["argv"]
                        .as_array()
                        .map(|words| words.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    let machine = row["machine"].as_str().unwrap_or("a machine");
                    Some((id.to_owned(), format!("{machine}: {}", argv.join(" "))))
                })
                .collect()
        })
        .unwrap_or_default();
    Snapshot {
        lease_holder,
        fleet_hold,
        restart_needed,
        waiting,
        approvals,
    }
}

/// Compares two snapshots and returns what a person has to be told.
///
/// The first snapshot is not news: it is what the window already shows. Every later one is compared
/// against it, so a hub that was already serving does not announce itself when the window opens.
#[must_use]
pub fn notices(previous: &Snapshot, next: &Snapshot) -> Vec<Notice> {
    let mut notices = Vec::new();
    if previous.lease_holder != next.lease_holder
        && let Some(holder) = &next.lease_holder
    {
        notices.push(Notice {
            summary: "Another hub is serving this fleet".to_owned(),
            body: format!("{holder} holds the lease now."),
        });
    }
    if previous.fleet_hold.is_none()
        && let Some(reason) = &next.fleet_hold
    {
        notices.push(Notice {
            summary: "The fleet is on hold".to_owned(),
            body: reason.clone(),
        });
    }
    if !previous.restart_needed && next.restart_needed {
        notices.push(Notice {
            summary: "Restart to use the provider you set up".to_owned(),
            body:
                "A model provider is stored and not in use; the hub reads it once, when it starts."
                    .to_owned(),
        });
    }
    // A request is news once. A person who has been told and has not answered does not want the
    // same sentence every minute, so the lease identifier is what makes it new.
    for (lease, line) in &next.waiting {
        if !previous.waiting.iter().any(|(seen, _)| seen == lease) {
            notices.push(Notice {
                summary: "A machine is waiting for a secret".to_owned(),
                body: line.clone(),
            });
        }
    }
    // The same rule for a command that needs an approval: this is the sentence the Phase 10
    // acceptance asks the window to show.
    for (id, line) in &next.approvals {
        if !previous.approvals.iter().any(|(seen, _)| seen == id) {
            notices.push(Notice {
                summary: "A command is waiting for your approval".to_owned(),
                body: line.clone(),
            });
        }
    }
    notices
}

/// Reads the notifications a `desktop` channel delivered, as `(id, title, body)`.
///
/// These are not a state change: a rule fired once and the row is the record of it (ADR 0034). So
/// they are announced by identifier, once each, and the window does not try to decide whether the
/// situation is still true.
#[must_use]
pub fn delivered(answer: &Value) -> Vec<(String, String, String)> {
    answer["notifications"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let id = row["id"].as_str()?;
                    let event = row["event"].as_str().unwrap_or("Aerie");
                    let summary = row["summary"].as_str().unwrap_or_default();
                    Some((id.to_owned(), format!("Aerie: {event}"), summary.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn status(lease: Option<&str>, hold: Option<&str>, restart: bool) -> Value {
        json!({
            "hub_lease": lease.map(|holder| json!({ "holder": holder, "epoch": 1, "jobs_held": 0 })),
            "fleet_hold": hold.map(|reason| json!({ "reason": reason, "since": 1 })),
            "provider": { "restart_needed": restart },
        })
    }

    fn secrets(requests: &[(&str, &str)]) -> Value {
        json!({
            "requests": requests
                .iter()
                .map(|(lease, purpose)| json!({
                    "lease": lease, "purpose": purpose, "machine": "m-1", "job": "job-1",
                }))
                .collect::<Vec<_>>(),
        })
    }

    #[test]
    fn a_snapshot_reads_the_four_facts_the_watcher_cares_about() {
        let snapshot = snapshot(
            &status(Some("hub-a"), Some("an operator stopped the fleet"), true),
            &secrets(&[("l-1", "the migration needs a password")]),
            &json!({}),
        );
        assert_eq!(snapshot.lease_holder.as_deref(), Some("hub-a"));
        assert_eq!(
            snapshot.fleet_hold.as_deref(),
            Some("an operator stopped the fleet")
        );
        assert!(snapshot.restart_needed);
        assert_eq!(snapshot.waiting.len(), 1);
        assert_eq!(snapshot.waiting[0].1, "m-1: the migration needs a password");
    }

    #[test]
    fn the_first_snapshot_is_not_news() {
        let first = snapshot(
            &status(Some("hub-a"), Some("held"), false),
            &secrets(&[]),
            &json!({}),
        );
        assert!(notices(&first, &first).is_empty());
    }

    #[test]
    fn a_handover_a_hold_and_a_stored_provider_are_each_said_once() {
        let before = snapshot(
            &status(Some("hub-a"), None, false),
            &secrets(&[]),
            &json!({}),
        );
        let after = snapshot(
            &status(Some("hub-b"), Some("an operator stopped the fleet"), true),
            &secrets(&[]),
            &json!({}),
        );
        let told = notices(&before, &after);
        assert_eq!(told.len(), 3, "{told:?}");
        assert!(told[0].body.contains("hub-b"));
        assert!(told[1].body.contains("an operator stopped the fleet"));

        // The same two snapshots a second time say nothing: the change is what is new, not the state.
        assert!(notices(&after, &after).is_empty());
    }

    #[test]
    fn a_lost_lease_is_not_announced_as_a_handover() {
        let before = snapshot(
            &status(Some("hub-a"), None, false),
            &secrets(&[]),
            &json!({}),
        );
        let after = snapshot(&status(None, None, false), &secrets(&[]), &json!({}));
        assert!(notices(&before, &after).is_empty());
    }

    fn approvals(rows: &[(&str, &str)]) -> Value {
        json!({
            "approvals": rows
                .iter()
                .map(|(id, command)| json!({
                    "id": id, "machine": "m-1", "argv": ["sh", "-c", command],
                }))
                .collect::<Vec<_>>(),
        })
    }

    #[test]
    fn a_delivered_notification_is_one_title_and_one_line() {
        let answer = json!({ "notifications": [
            { "id": "n-1", "event": "job.failed", "summary": "job.failed on m-1", "severity": "warning" },
            { "id": "n-2", "event": "schedule.paused", "summary": "the schedule paused" },
        ]});
        let rows = delivered(&answer);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, "n-1");
        assert_eq!(rows[0].1, "Aerie: job.failed");
        assert_eq!(rows[0].2, "job.failed on m-1");
        assert!(delivered(&json!({})).is_empty());
    }

    #[test]
    fn a_command_waiting_for_approval_is_announced_once() {
        let before = snapshot(&status(None, None, false), &secrets(&[]), &json!({}));
        let after = snapshot(
            &status(None, None, false),
            &secrets(&[]),
            &approvals(&[("a-1", "rm -rf build")]),
        );
        let told = notices(&before, &after);
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0].summary, "A command is waiting for your approval");
        assert!(
            told[0].body.contains("sh -c rm -rf build"),
            "{}",
            told[0].body
        );
        // The same request on the next tick is not news again.
        assert!(notices(&after, &after).is_empty());
    }

    #[test]
    fn a_waiting_request_is_news_once_and_not_every_tick() {
        let first = snapshot(
            &status(None, None, false),
            &secrets(&[("l-1", "a password")]),
            &json!({}),
        );
        let second = snapshot(
            &status(None, None, false),
            &secrets(&[("l-1", "a password")]),
            &json!({}),
        );
        assert_eq!(notices(&Snapshot::default(), &first).len(), 1);
        assert!(notices(&first, &second).is_empty());

        // A second request is its own news.
        let third = snapshot(
            &status(None, None, false),
            &secrets(&[("l-1", "a password"), ("l-2", "a token")]),
            &json!({}),
        );
        let told = notices(&second, &third);
        assert_eq!(told.len(), 1);
        assert!(told[0].body.contains("a token"));
    }
}
