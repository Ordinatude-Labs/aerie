//! Turns the hub's read-only answers into the lines a surface draws.
//!
//! The hub owns every fact here; this module only chooses what is worth a line and how to say it.
//! Nothing is computed that the hub did not answer, so a surface cannot disagree with the admin
//! page about the same installation.

use serde_json::Value;

use crate::PanelRow;

/// A JSON number, or zero when the field is absent.
fn count(value: &Value) -> u64 {
    value.as_u64().unwrap_or(0)
}

/// A JSON string, or a dash when the field is absent or empty.
fn text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .unwrap_or("—")
        .to_owned()
}

/// The shape of a size and what it counts: `3 machines`, `1 machine`.
fn plural(value: u64, one: &str, many: &str) -> String {
    if value == 1 {
        format!("1 {one}")
    } else {
        format!("{value} {many}")
    }
}

/// The security checklist: one line per check, the count, and where to run the full doctor.
///
/// A state is a marker rather than a colour alone, because a surface that says "warn" only in colour
/// says nothing to a person who cannot tell the colours apart. `✓` passed, `!` is a real deployment
/// with a narrower guarantee, and `×` is the one thing that stops the installation being safe.
#[must_use]
pub fn checklist(value: &Value) -> Vec<PanelRow> {
    let Some(checks) = value["checks"].as_array() else {
        return Vec::new();
    };
    let mut rows: Vec<PanelRow> = checks
        .iter()
        .map(|check| {
            let marker = match check["state"].as_str() {
                Some("pass") => "✓",
                Some("warn") => "!",
                Some("fail") => "×",
                _ => "·",
            };
            PanelRow {
                title: format!("{marker} {}", text(check.get("title"))).into(),
                detail: text(check.get("detail")).into(),
            }
        })
        .collect();
    let summary = &value["summary"];
    rows.push(PanelRow {
        title: "Checklist".into(),
        detail: format!(
            "{} passed, {} warnings, {} failures",
            count(&summary["pass"]),
            count(&summary["warn"]),
            count(&summary["fail"])
        )
        .into(),
    });
    let links = &value["links"];
    rows.push(PanelRow {
        title: "Run it yourself".into(),
        detail: format!(
            "{} for the full report; the network console is {}",
            text(links.get("doctor")),
            text(links.get("tailscale"))
        )
        .into(),
    });
    rows
}

/// The security surface: what the fleet is, whether the hub is serving what it was set up with, and
/// what is waiting for a person.
///
/// Every line is a count or a name the hub answered. A count of zero is a line too: a fleet with no
/// machines is a fact the owner needs, and an empty surface would look like a failure to load.
#[must_use]
pub fn security(status: &Value, approvals: &Value, persist: &Value) -> Vec<PanelRow> {
    let mut rows = Vec::new();
    if !status.is_object() {
        return rows;
    }
    let machines = &status["machines"];
    rows.push(PanelRow {
        title: "Machines".into(),
        detail: format!(
            "{} enrolled, {} active",
            count(&machines["total"]),
            count(&machines["active"])
        )
        .into(),
    });
    rows.push(PanelRow {
        title: "Open jobs".into(),
        detail: plural(
            count(&status["jobs"]["open"]),
            "queued or running",
            "queued or running",
        )
        .into(),
    });
    let audit = &status["audit"];
    rows.push(PanelRow {
        title: "Audit chain".into(),
        detail: format!(
            "{} rows, head {}",
            count(&audit["rows"]),
            text(audit.get("head_hash"))
                .chars()
                .take(12)
                .collect::<String>()
        )
        .into(),
    });

    // A hold is the one line that stops work, so it is said in the sentence that carries the reason.
    let hold = &status["fleet_hold"];
    rows.push(PanelRow {
        title: "Fleet hold".into(),
        detail: if hold.is_null() {
            "not held".to_owned()
        } else {
            format!(
                "held since {}: {}",
                count(&hold["since"]),
                text(hold.get("reason"))
            )
        }
        .into(),
    });

    let provider = &status["provider"];
    let running = &provider["running"];
    rows.push(PanelRow {
        title: "Model provider".into(),
        detail: if running.is_null() {
            "none in use: this hub answers no model request".to_owned()
        } else {
            format!(
                "{} asking {}",
                text(running.get("base_url")),
                text(running.get("model"))
            )
        }
        .into(),
    });
    // The stored provider is the one that would be used after a restart. When it differs, the
    // surfaces say so, because otherwise the window and the store disagree in silence (ADR 0022).
    if provider["restart_needed"] == Value::Bool(true) {
        rows.push(PanelRow {
            title: "Restart to use the stored provider".into(),
            detail: format!(
                "{} is stored and not in use; the hub reads its provider once, when it starts",
                text(provider["stored"].get("name"))
            )
            .into(),
        });
    }

    let lease = &status["hub_lease"];
    if !lease.is_null() {
        rows.push(PanelRow {
            title: "Hub lease".into(),
            detail: format!(
                "{} holds epoch {}, {} held",
                text(lease.get("holder")),
                count(&lease["epoch"]),
                plural(count(&lease["jobs_held"]), "job", "jobs")
            )
            .into(),
        });
    }

    // A change to a protected file waiting for a decision. The summary is what the agent reported
    // and the content stays on the machine, so this says how much changed and never what
    // (ADR 0035).
    let changes = persist["changes"].as_array().cloned().unwrap_or_default();
    if changes.is_empty() {
        rows.push(PanelRow {
            title: "No protected file has changed".into(),
            detail: "Every file on the guard's list matches the copy this hub approved.".into(),
        });
    }
    for change in &changes {
        let summary = change["summary"]["added_lines"]
            .as_u64()
            .map(|_| {
                format!(
                    "+{} -{} lines, {} -> {} bytes",
                    count(&change["summary"]["added_lines"]),
                    count(&change["summary"]["removed_lines"]),
                    count(&change["summary"]["baseline_bytes"]),
                    count(&change["summary"]["live_bytes"])
                )
            })
            .unwrap_or_else(|| "no summary".to_owned());
        rows.push(PanelRow {
            title: format!("Changed: {}", text(change.get("path"))).into(),
            detail: format!(
                "on {}, {} · reported {} ago",
                text(change.get("machine")),
                summary,
                plural(count(&change["reported_age_secs"]), "second", "seconds")
            )
            .into(),
        });
    }

    // A baseline the machine kept when it replaced one. This is what a rollback would restore, and
    // the line names the command because this window cannot issue the grant: a rollback is a
    // change to a live file and takes the same signed single-use grant an approval does
    // (plan §7.49.293). The hash is the whole of what the window knows; the copy stays on the
    // machine (ADR 0035).
    for version in persist["versions"].as_array().cloned().unwrap_or_default() {
        rows.push(PanelRow {
            title: format!("Rollback available: {}", text(version.get("path"))).into(),
            detail: format!(
                "on {}, version {} · replaced {} ago by {} · {}",
                text(version.get("machine")),
                text(version.get("version_hash"))
                    .chars()
                    .take(12)
                    .collect::<String>(),
                plural(count(&version["replaced_age_secs"]), "second", "seconds"),
                text(version.get("replaced_by")),
                text(version.get("rollback"))
            )
            .into(),
        });
    }

    // A command a model proposed and a person has to answer. It is first on the list of things to
    // do and last on the list of facts, so it reads as an item and not as a statistic.
    let waiting = approvals["approvals"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if waiting.is_empty() {
        rows.push(PanelRow {
            title: "Nothing waiting for approval".into(),
            detail: "No model has asked to run a command on a machine.".into(),
        });
    }
    for approval in &waiting {
        let argv: Vec<String> = approval["argv"]
            .as_array()
            .map(|words| {
                words
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        rows.push(PanelRow {
            title: format!("Approve? {}", argv.join(" ")).into(),
            detail: format!(
                "on {}, waiting {} · hash {}",
                text(approval.get("machine")),
                plural(count(&approval["waiting_secs"]), "second", "seconds"),
                text(approval.get("action_hash"))
                    .chars()
                    .take(12)
                    .collect::<String>()
            )
            .into(),
        });
    }
    rows
}

/// The teams surface: one line per team, with what the hub says it holds.
#[must_use]
pub fn teams(answer: &Value) -> Vec<PanelRow> {
    let Some(teams) = answer["teams"].as_array() else {
        return Vec::new();
    };
    if teams.is_empty() {
        // The window creates teams now; this list is kept for the summary a caller may still want,
        // and its empty sentence must not send a person to a terminal for something the program does.
        return vec![PanelRow {
            title: "No teams yet".into(),
            detail: "Name one in Settings; the account you are signed in as becomes its owner."
                .into(),
        }];
    }
    teams
        .iter()
        .map(|team| {
            let members = team["members"].as_array().map_or(0, Vec::len);
            let invitations = team["invitations"].as_array().map_or(0, Vec::len);
            let roles = team["roles"].as_array().map_or(0, Vec::len);
            PanelRow {
                title: text(team.get("name")).into(),
                detail: format!(
                    "{}, {}, {}",
                    plural(members as u64, "member", "members"),
                    plural(invitations as u64, "invitation", "invitations"),
                    plural(roles as u64, "role", "roles")
                )
                .into(),
            }
        })
        .collect()
}

/// The secrets surface: the providers a machine may ask, and the requests waiting for a person.
///
/// A pending request is the one thing on this surface somebody has to act on, so it is a line of
/// its own with what was asked and where. The answer never carries a value, and this does not
/// pretend to: the command that answers the request is on the hub's terminal.
#[must_use]
pub fn secrets(answer: &Value) -> Vec<PanelRow> {
    let mut rows = Vec::new();
    if let Some(providers) = answer["providers"].as_array() {
        if providers.is_empty() {
            rows.push(PanelRow {
                title: "No secret providers".into(),
                detail: "A machine can ask nothing until one is added with `aerie-hub secret \
                         add --kind <kind> <name>`."
                    .into(),
            });
        }
        for provider in providers {
            let health = &provider["health"];
            let health_text = if health.is_null() {
                "never checked".to_owned()
            } else {
                format!(
                    "last check {}",
                    text(health.get("status")).replace('_', " ")
                )
            };
            rows.push(PanelRow {
                title: format!(
                    "{} ({}{})",
                    text(provider.get("name")),
                    text(provider.get("kind")),
                    if provider["enabled"] == Value::Bool(true) {
                        ""
                    } else {
                        ", disabled"
                    }
                )
                .into(),
                detail: format!(
                    "{} · {} · {}",
                    text(provider.get("host")),
                    plural(
                        count(&provider["rate_limit_per_min"]),
                        "request a minute",
                        "requests a minute"
                    ),
                    health_text
                )
                .into(),
            });
        }
    }
    let requests = answer["requests"].as_array().cloned().unwrap_or_default();
    if requests.is_empty() && !rows.is_empty() {
        rows.push(PanelRow {
            title: "Nothing waiting".into(),
            detail: "No machine is waiting for a secret.".into(),
        });
    }
    for request in &requests {
        let subtask = match (request.get("subtask"), request.get("subtask_kind")) {
            (Some(subtask), Some(kind)) if !subtask.is_null() => {
                format!(" · subtask {} ({})", text(Some(subtask)), text(Some(kind)))
            }
            (Some(subtask), _) if !subtask.is_null() => {
                format!(" · subtask {}", text(Some(subtask)))
            }
            _ => String::new(),
        };
        rows.push(PanelRow {
            title: format!("Waiting: {}", text(request.get("purpose"))).into(),
            detail: format!(
                "{} on {} for job {} · {}, {}{subtask}",
                text(request.get("field")),
                text(request.get("machine")),
                text(request.get("job")),
                text(request.get("scope")),
                plural(count(&request["waiting_secs"]), "second", "seconds")
            )
            .into(),
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn details(rows: &[PanelRow]) -> String {
        rows.iter()
            .map(|row| format!("{}: {}", row.title, row.detail))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_checklist_draws_a_marker_for_every_state_and_the_place_to_run_the_doctor() {
        let answer = json!({
            "checks": [
                { "id": "owner", "state": "pass", "title": "Owner account", "detail": "owner owns this" },
                { "id": "master-key", "state": "warn", "title": "Master key", "detail": "a 0600 file" },
                { "id": "audit", "state": "fail", "title": "Audit chain", "detail": "does not verify" }
            ],
            "summary": { "pass": 1, "warn": 1, "fail": 1 },
            "links": {
                "doctor": "aerie-hub doctor",
                "tailscale": "https://login.tailscale.com/admin/machines"
            }
        });
        let text = details(&checklist(&answer));
        assert!(text.contains("✓ Owner account"), "{text}");
        assert!(text.contains("! Master key"), "{text}");
        assert!(text.contains("× Audit chain"), "{text}");
        assert!(text.contains("1 passed, 1 warnings, 1 failures"), "{text}");
        assert!(
            text.contains("aerie-hub doctor for the full report"),
            "{text}"
        );
    }

    #[test]
    fn a_checklist_that_did_not_load_draws_nothing_rather_than_a_pass() {
        assert!(checklist(&json!({})).is_empty());
    }

    #[test]
    fn the_security_surface_says_what_the_fleet_is() {
        let status = json!({
            "machines": { "total": 2, "active": 1 },
            "jobs": { "open": 1 },
            "audit": { "rows": 42, "head_hash": "abcdef0123456789" },
            "fleet_hold": null,
            "hub_lease": { "holder": "hub-a", "epoch": 3, "jobs_held": 1 },
            "provider": { "running": null, "stored": null, "restart_needed": false },
        });
        let rows = security(&status, &json!({}), &json!({}));
        let text = details(&rows);
        assert!(text.contains("2 enrolled, 1 active"), "{text}");
        assert!(text.contains("1 queued or running"), "{text}");
        assert!(text.contains("42 rows, head abcdef012345"), "{text}");
        assert!(text.contains("Fleet hold: not held"), "{text}");
        assert!(text.contains("hub-a holds epoch 3, 1 job held"), "{text}");
        assert!(
            text.contains("none in use"),
            "a hub with no provider says so: {text}"
        );
    }

    #[test]
    fn a_stored_provider_that_is_not_in_use_is_named() {
        let status = json!({
            "machines": { "total": 0, "active": 0 },
            "jobs": { "open": 0 },
            "audit": { "rows": 0, "head_hash": null },
            "fleet_hold": { "reason": "an operator stopped the fleet", "since": 1700000000 },
            "hub_lease": null,
            "provider": {
                "running": { "base_url": "http://old/v1", "model": "a" },
                "stored": { "name": "default", "base_url": "http://new/v1", "model": "b" },
                "restart_needed": true,
            },
        });
        let text = details(&security(&status, &json!({}), &json!({})));
        assert!(
            text.contains("Nothing waiting for approval"),
            "an empty approval queue says so: {text}"
        );
        assert!(
            text.contains("held since 1700000000: an operator stopped the fleet"),
            "{text}"
        );
        assert!(
            text.contains("Restart to use the stored provider"),
            "{text}"
        );
        assert!(text.contains("default is stored and not in use"), "{text}");
    }

    #[test]
    fn a_command_waiting_for_approval_is_a_line_with_what_it_would_run() {
        let approvals = json!({ "approvals": [{
            "id": "a-1", "machine": "m-1", "argv": ["sh", "-c", "rm -rf build"],
            "action_hash": "abcdef0123456789", "waiting_secs": 30,
        }]});
        let text = details(&security(&json!({}), &approvals, &json!({})));
        assert!(text.contains("Approve? sh -c rm -rf build"), "{text}");
        assert!(text.contains("on m-1, waiting 30 seconds"), "{text}");
        assert!(text.contains("abcdef012345"), "{text}");
        assert!(!text.contains("Nothing waiting"), "{text}");
    }

    #[test]
    fn a_changed_protected_file_is_a_line_with_a_summary_and_no_content() {
        let persist = json!({ "changes": [{
            "machine": "m-1",
            "path": "/home/owner/.ssh/authorized_keys",
            "live_hash": "aa",
            "baseline_hash": "bb",
            "summary": {
                "added_lines": 1, "removed_lines": 0,
                "baseline_bytes": 21, "live_bytes": 47,
            },
            "reported_age_secs": 12,
        }]});
        let text = details(&security(&json!({}), &json!({}), &persist));
        assert!(
            text.contains("Changed: /home/owner/.ssh/authorized_keys"),
            "{text}"
        );
        assert!(
            text.contains("on m-1, +1 -0 lines, 21 -> 47 bytes"),
            "{text}"
        );
        assert!(text.contains("reported 12 seconds ago"), "{text}");

        // A guard list with nothing changed says so rather than showing a blank panel.
        let empty = details(&security(&json!({}), &json!({}), &json!({})));
        assert!(empty.contains("No protected file has changed"), "{empty}");
    }

    #[test]
    fn a_kept_version_is_a_line_that_names_the_rollback_command() {
        let persist = json!({ "versions": [{
            "machine": "m-1",
            "path": "/home/owner/.ssh/authorized_keys",
            "version_hash": "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
            "replaced_at": 0,
            "replaced_age_secs": 90,
            "replaced_by": "approval-1",
            "rollback": "aerie-hub persist rollback --machine m-1 --path /home/owner/.ssh/authorized_keys --version abc --reason '<why>'",
        }]});
        let text = details(&security(&json!({}), &json!({}), &persist));
        assert!(
            text.contains("Rollback available: /home/owner/.ssh/authorized_keys"),
            "{text}"
        );
        assert!(text.contains("version abcdef012345"), "{text}");
        assert!(
            text.contains("replaced 90 seconds ago by approval-1"),
            "{text}"
        );
        assert!(text.contains("aerie-hub persist rollback"), "{text}");
    }

    #[test]
    fn the_team_surface_counts_members_invitations_and_roles() {
        let answer = json!({ "teams": [
            { "name": "Lab", "members": [{}, {}], "invitations": [{}], "roles": [{}, {}, {}] },
        ]});
        let text = details(&teams(&answer));
        assert!(
            text.contains("Lab: 2 members, 1 invitation, 3 roles"),
            "{text}"
        );

        let empty = teams(&json!({ "teams": [] }));
        assert_eq!(empty.len(), 1);
        assert!(empty[0].title.as_str().contains("No teams yet"));
    }

    #[test]
    fn the_secret_surface_names_a_waiting_request_and_no_value() {
        let answer = json!({
            "providers": [{
                "name": "vault", "kind": "vault", "enabled": true, "host": "127.0.0.1:8200",
                "rate_limit_per_min": 30, "health": { "status": "ok" },
            }],
            "requests": [{
                "lease": "l-1", "machine": "m-1", "job": "job-1", "reference": "secret://vault/db",
                "scope": "fd", "field": "AERIE_SECRET_FD",
                "purpose": "the migration needs the database password", "waiting_secs": 90,
            }],
        });
        let text = details(&secrets(&answer));
        assert!(text.contains("vault (vault)"), "{text}");
        assert!(text.contains("127.0.0.1:8200"), "{text}");
        assert!(
            text.contains("Waiting: the migration needs the database password"),
            "{text}"
        );
        assert!(
            text.contains("AERIE_SECRET_FD on m-1 for job job-1 · fd, 90 seconds"),
            "{text}"
        );
    }
}

/// The files surface: what this installation keeps, and where.
///
/// The hub says nothing about its own directory, and it does not have to: the window started it and
/// knows the path. A person who has to find the store, the key, or a write-ahead log is looking for
/// a file, so the names and sizes are read here rather than asked for over the API.
///
/// A directory that cannot be read is a line, not an empty surface: "the data directory is gone" is
/// the one fact a person needs, and it is the reason every other surface is about to fail.
#[must_use]
pub fn files(data_dir: &std::path::Path) -> Vec<PanelRow> {
    let mut rows = vec![PanelRow {
        title: "Data directory".into(),
        detail: data_dir.display().to_string().into(),
    }];
    let entries = match std::fs::read_dir(data_dir) {
        Ok(entries) => entries,
        Err(error) => {
            rows.push(PanelRow {
                title: "Unreadable".into(),
                detail: format!("{error}").into(),
            });
            return rows;
        }
    };
    let mut found: Vec<(String, u64)> = entries
        .flatten()
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
            (name, size)
        })
        .collect();
    found.sort_by(|left, right| left.0.cmp(&right.0));
    for (name, size) in found {
        rows.push(PanelRow {
            title: name.into(),
            detail: bytes(size).into(),
        });
    }
    rows
}

/// A size as a person reads it: bytes below a kilobyte, then one decimal place.
fn bytes(size: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let size = size as f64;
    if size < 1024.0 {
        format!("{size:.0} bytes")
    } else if size < 1024.0 * 1024.0 {
        format!("{:.1} KB", size / 1024.0)
    } else if size < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", size / (1024.0 * 1024.0))
    } else {
        format!("{:.1} GB", size / (1024.0 * 1024.0 * 1024.0))
    }
}

/// What this module computes itself rather than reading from the hub: the size of a file, and the
/// list of files a data directory holds.
#[cfg(test)]
mod file_tests {
    use super::*;

    #[test]
    fn a_size_is_written_the_way_a_person_reads_it() {
        assert_eq!(bytes(0), "0 bytes");
        assert_eq!(bytes(1023), "1023 bytes");
        assert_eq!(bytes(2048), "2.0 KB");
        assert_eq!(bytes(5 * 1024 * 1024), "5.0 MB");
    }

    /// A directory that is removed when the test ends.
    struct Scratch(std::path::PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_files_surface_names_the_directory_and_what_is_in_it() {
        let dir = std::env::temp_dir().join(format!("aerie-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = Scratch(dir);
        std::fs::write(dir.0.join("hub.db"), b"x").unwrap();
        std::fs::write(dir.0.join("master.key"), b"yy").unwrap();
        let rows = files(&dir.0);
        assert_eq!(rows[0].title.to_string(), "Data directory");
        let names: Vec<String> = rows[1..].iter().map(|row| row.title.to_string()).collect();
        assert_eq!(names, vec!["hub.db".to_owned(), "master.key".to_owned()]);
        assert_eq!(rows[1].detail.to_string(), "1 bytes");
    }

    #[test]
    fn a_missing_directory_is_a_line_and_not_an_empty_surface() {
        let rows = files(std::path::Path::new("/nonexistent/aerie/data"));
        assert_eq!(rows[0].title.to_string(), "Data directory");
        assert_eq!(rows[1].title.to_string(), "Unreadable");
    }
}
