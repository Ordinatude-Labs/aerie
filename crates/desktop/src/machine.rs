//! What the hub knows about the machine this window runs on.
//!
//! The footer used to report the **supervisor's** sentence — the child process this window started is
//! running, or it is restarting — and that is a claim about a process, not about a machine. A tool
//! call runs because the hub has a machine row it can reach, so the footer reads the hub's answer:
//! the row's name, its state, and when it was last heard from. The supervisor is shown only as the
//! **reason** beside a machine the hub says is absent or pending, never as the state itself.
//!
//! The read is `/window/machine` (§7.49.277). It is a read on the window's prefix, so it is available
//! only to a loopback peer and changes nothing. The states are the hub's:
//!
//!   * `active` — the machine is enrolled and a live agent session holds its slot.
//!   * `pending` — it is enrolled and has never connected.
//!   * `absent` — it is enrolled, and nothing answers on it now.
//!
//! A quarantined or revoked machine is reported as itself: those are decisions, not absences.

use aerie_core::Result;

/// The machine row the hub answered for this computer.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LocalMachine {
    /// The machine identifier.
    pub id: String,
    /// The name it was enrolled under.
    pub name: String,
    /// The host name on the row.
    pub hostname: String,
    /// The status the row records, such as `active` or `pending`.
    pub status: String,
    /// What a tool call would find: `active`, `pending`, `absent`, `quarantined`, or `revoked`.
    pub state: String,
    /// When the hub last heard from it, in Unix seconds, or `None` when it never has.
    pub last_seen: Option<i64>,
    /// True when the hub says the row is this window's machine.
    pub local: bool,
}

impl LocalMachine {
    /// The name to show, which falls back to the host name when the row has none.
    #[must_use]
    pub fn label(&self) -> &str {
        if self.name.is_empty() {
            &self.hostname
        } else {
            &self.name
        }
    }
}

/// Reads the machine on this computer from the hub.
///
/// `Ok(None)` is a hub with no machine: a real answer, and a different one from an error. The window
/// shows "no machine" for it and keeps the last line when the hub cannot be asked at all.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn read(address: &str) -> Result<Option<LocalMachine>> {
    let answer = crate::hub::window_view(address, "machine").await?;
    Ok(from_answer(&answer))
}

/// Reads the machine out of the route's answer.
///
/// A missing `machine` key means the hub has none for this computer; a malformed one is read as an
/// empty machine rather than inventing fields, because the footer must not print a name it did not
/// receive.
#[must_use]
pub fn from_answer(answer: &serde_json::Value) -> Option<LocalMachine> {
    let machine = answer.get("machine")?;
    if machine.is_null() {
        return None;
    }
    Some(LocalMachine {
        id: text(&machine["id"]),
        name: text(&machine["name"]),
        hostname: text(&machine["hostname"]),
        status: text(&machine["status"]),
        state: text(&machine["state"]),
        last_seen: machine["last_seen"].as_i64(),
        local: machine["local"].as_bool().unwrap_or(false),
    })
}

fn text(value: &serde_json::Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// The footer's machine line.
///
/// `reason` is the supervisor's sentence, passed only when the hub's state is not `active`: beside an
/// absent or pending machine it is the reason, and beside an active one it would be a second opinion
/// nobody asked for. `now` is taken as an argument so the ages are testable without a clock.
#[must_use]
pub fn line(machine: Option<&LocalMachine>, reason: Option<&str>, now: i64) -> String {
    let Some(machine) = machine else {
        return "no machine · this hub has none for this computer, so a tool call cannot run"
            .to_owned();
    };
    let seen = match machine.last_seen {
        Some(at) => format!(" · last seen {}", age(now, at)),
        None => " · never seen".to_owned(),
    };
    let reason = if machine.state == "active" {
        String::new()
    } else {
        reason
            .filter(|reason| !reason.is_empty())
            .map(|reason| format!(" · {reason}"))
            .unwrap_or_default()
    };
    format!(
        "machine: {} · {}{reason}{seen}",
        machine.label(),
        machine.state
    )
}

/// How long ago something happened, in the words a person reads.
///
/// Seconds under a minute is the resolution the hub's heartbeat has, so the line moves while a person
/// watches it; above that the unit is the minute, hour, or day, because a machine that has been gone
/// for a day does not need its seconds.
fn age(now: i64, at: i64) -> String {
    let seconds = (now - at).max(0);
    match seconds {
        0..=4 => "just now".to_owned(),
        5..=59 => format!("{seconds} seconds ago"),
        60..=3599 => unit(seconds / 60, "minute"),
        3600..=86399 => unit(seconds / 3600, "hour"),
        _ => unit(seconds / 86400, "day"),
    }
}

fn unit(count: i64, name: &str) -> String {
    if count == 1 {
        format!("1 {name} ago")
    } else {
        format!("{count} {name}s ago")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn machine(state: &str, last_seen: Option<i64>) -> LocalMachine {
        LocalMachine {
            id: "m-1".to_owned(),
            name: "this-host".to_owned(),
            hostname: "this-host".to_owned(),
            status: state.to_owned(),
            state: state.to_owned(),
            last_seen,
            local: true,
        }
    }

    #[test]
    fn an_active_machine_says_active_and_when_it_was_last_seen() {
        let line = line(Some(&machine("active", Some(100))), None, 112);
        assert_eq!(
            line,
            "machine: this-host · active · last seen 12 seconds ago"
        );
    }

    #[test]
    fn an_absent_machine_says_absent_and_the_supervisor_is_its_reason() {
        // The old footer said "running" here, because the agent process was still up while the hub
        // had no session. The hub's answer is the one a tool call follows, and the supervisor is
        // only the reason.
        let line = line(
            Some(&machine("absent", Some(40))),
            Some("the agent is restarting"),
            100,
        );
        assert_eq!(
            line,
            "machine: this-host · absent · the agent is restarting · last seen 1 minute ago"
        );
        assert!(!line.contains("running"));
    }

    #[test]
    fn a_pending_machine_has_never_been_seen() {
        let line = line(
            Some(&machine("pending", None)),
            Some("the agent is enrolling"),
            100,
        );
        assert_eq!(
            line,
            "machine: this-host · pending · the agent is enrolling · never seen"
        );
    }

    #[test]
    fn a_hub_with_no_machine_says_so_and_not_a_blank() {
        let line = line(None, Some("the agent is connected"), 100);
        assert!(line.starts_with("no machine"), "{line}");
        assert!(line.contains("a tool call cannot run"), "{line}");
        // The supervisor's claim is not repeated: there is no machine row for it to be a reason for.
        assert!(!line.contains("the agent is connected"), "{line}");
    }

    #[test]
    fn an_active_machine_ignores_the_supervisors_second_opinion() {
        let line = line(
            Some(&machine("active", Some(100))),
            Some("the agent says it is connected"),
            100,
        );
        assert_eq!(line, "machine: this-host · active · last seen just now");
    }

    #[test]
    fn the_route_answer_is_read_field_by_field() {
        let answer = json!({"machine": {
            "id": "m-1", "name": "desk", "hostname": "desk", "status": "active",
            "state": "absent", "last_seen": 42, "local": true,
        }});
        let read = from_answer(&answer).expect("a machine");
        assert_eq!(read.name, "desk");
        assert_eq!(read.state, "absent");
        assert_eq!(read.last_seen, Some(42));
        assert!(read.local);
        assert_eq!(from_answer(&json!({"machine": null})), None);
    }
}
