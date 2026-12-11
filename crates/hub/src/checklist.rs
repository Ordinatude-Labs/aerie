//! The security checklist: what this installation has, and what it should have before it carries
//! work.
//!
//! Every line is read from the store or from the data directory where the key lives. Nothing here
//! probes the network, runs the doctor, or changes anything: the checklist is a read of facts the
//! hub already owns, so it can be drawn while a person is looking at Settings and cannot fail for a
//! reason that has nothing to do with the posture it describes. The two checks a person may want to
//! run themselves are named as links — `aerie-hub doctor` and the Tailscale console.
//!
//! A check is `pass`, `warn`, or `fail`:
//!
//! - **pass** is a fact that is in place.
//! - **warn** is a real deployment with a narrower guarantee: the master key in a `0600` file rather
//!   than the platform store, no restore drill recorded, no machine enrolled yet.
//! - **fail** is the one thing that stops the installation being safe: no owner, an audit chain that
//!   does not verify, a quarantined machine.

use std::path::Path;

use aerie_core::Result;
use sqlx::AnyPool;

/// One check, in the order the surface draws it.
struct Check {
    id: &'static str,
    state: &'static str,
    title: &'static str,
    detail: String,
}

impl Check {
    fn new(id: &'static str, state: &'static str, title: &'static str, detail: String) -> Self {
        Self {
            id,
            state,
            title,
            detail,
        }
    }
}

/// Reads the checklist.
///
/// `data_dir` is where the master key may be; `None` means this hub was started without one and its
/// key method cannot be claimed.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a check cannot be read. A missing owner is a **fail row**,
/// not an error: a hub before its first run is a state the checklist has a sentence for.
pub async fn snapshot(pool: &AnyPool, data_dir: Option<&Path>) -> Result<serde_json::Value> {
    let checks = vec![
        owner_check(pool).await?,
        provider_check(pool).await?,
        master_key_check(pool, data_dir).await?,
        fleet_hold_check(pool).await?,
        machines_check(pool).await?,
        audit_check(pool).await?,
        restore_drill_check(pool).await?,
    ];

    let pass = checks.iter().filter(|check| check.state == "pass").count();
    let warn = checks.iter().filter(|check| check.state == "warn").count();
    let fail = checks.iter().filter(|check| check.state == "fail").count();
    let rows: Vec<serde_json::Value> = checks
        .into_iter()
        .map(|check| {
            serde_json::json!({
                "id": check.id,
                "state": check.state,
                "title": check.title,
                "detail": check.detail,
            })
        })
        .collect();
    Ok(serde_json::json!({
        "checks": rows,
        "summary": { "pass": pass, "warn": warn, "fail": fail },
        "links": {
            "doctor": "aerie-hub doctor",
            "tailscale": "https://login.tailscale.com/admin/machines",
        },
    }))
}

/// The owner. Everything below is about an installation that has somebody to own it.
async fn owner_check(pool: &AnyPool) -> Result<Check> {
    let owner = aerie_store::bootstrap::current_owner(pool).await;
    let (state, detail) = match &owner {
        Ok(owner) => {
            let username: Option<String> =
                sqlx::query_scalar("SELECT username FROM users WHERE id = $1")
                    .bind(owner.user_id.to_string())
                    .fetch_optional(pool)
                    .await?;
            (
                "pass",
                format!(
                    "{} owns this installation",
                    username.unwrap_or_else(|| "an account".to_owned())
                ),
            )
        }
        Err(_) => (
            "fail",
            "no owner account: the first run has not finished".to_owned(),
        ),
    };
    Ok(Check::new("owner", state, "Owner account", detail))
}

/// A model provider. Without one the installation talks and cannot act; with one disabled it
/// has a row and no route.
async fn provider_check(pool: &AnyPool) -> Result<Check> {
    let providers = aerie_store::providers::list(pool, None).await?;
    let enabled = providers.iter().filter(|provider| provider.enabled).count();
    let (state, detail) = if enabled > 0 {
        ("pass", format!("{enabled} enabled, so a model can answer"))
    } else if providers.is_empty() {
        (
            "warn",
            "no model provider: this hub answers no model request".to_owned(),
        )
    } else {
        (
            "warn",
            "every stored provider is disabled, so no model can answer".to_owned(),
        )
    };
    Ok(Check::new("provider", state, "Model provider", detail))
}

/// The master key. The platform store is the method ADR 0033 prefers; a 0600 file is a real
/// deployment with a narrower guarantee, and the checklist says which rather than hiding it.
async fn master_key_check(pool: &AnyPool, data_dir: Option<&Path>) -> Result<Check> {
    let envelope = aerie_store::master_key::has_keystore_envelope(pool)
        .await
        .unwrap_or(false);
    let method = match data_dir {
        Some(dir) if dir.join("master.key").is_file() => "file",
        Some(_) if envelope => "platform store",
        Some(_) => "none",
        None => "unknown",
    };
    let (state, detail) = match method {
        "platform store" => ("pass", "the master key is in the platform credential store".to_owned()),
        "file" => (
            "warn",
            "the master key is a 0600 file; the platform store is the stronger method when the session has one"
                .to_owned(),
        ),
        "none" => ("fail", "no master key is readable, so sealed credentials cannot be opened".to_owned()),
        _ => ("warn", "the key method is not known to this hub".to_owned()),
    };
    Ok(Check::new("master-key", state, "Master key", detail))
}

/// The fleet hold. A hold is a deliberate stop and not a defect, so it is a warning with its
/// reason; a person reading the checklist needs to know why nothing runs.
async fn fleet_hold_check(pool: &AnyPool) -> Result<Check> {
    let (state, detail) = match aerie_store::fleet::hold(pool).await? {
        Some(hold) => (
            "warn",
            format!("the fleet is held since {}: {}", hold.since, hold.reason),
        ),
        None => ("pass", "the fleet is not held".to_owned()),
    };
    Ok(Check::new("fleet-hold", state, "Fleet hold", detail))
}

/// Machines: a quarantine is a failure, an active machine with no baseline is a warning, and
/// no machine at all is a warning rather than a pass — there is nothing yet to run on.
async fn machines_check(pool: &AnyPool) -> Result<Check> {
    let machines = aerie_store::jobs::list_machines(pool).await?;
    let quarantined = machines
        .iter()
        .filter(|machine| machine.status == "quarantined")
        .count();
    let active = machines
        .iter()
        .filter(|machine| machine.status == "active")
        .count();
    let without_baseline = machines
        .iter()
        .filter(|machine| machine.status == "active" && machine.integrity_hash.is_empty())
        .count();
    let (state, detail) = if quarantined > 0 {
        (
            "fail",
            format!("{quarantined} quarantined: work is refused until a person releases it"),
        )
    } else if machines.is_empty() {
        (
            "warn",
            "no machine is enrolled, so no job can run".to_owned(),
        )
    } else if without_baseline > 0 {
        (
            "warn",
            format!(
                "{active} active, {without_baseline} with no integrity baseline yet: the next heartbeat records one"
            ),
        )
    } else {
        (
            "pass",
            format!("{active} active with an integrity baseline"),
        )
    };
    Ok(Check::new("machines", state, "Machines", detail))
}

/// The audit chain. An edited row means the record of what happened is no longer the record.
async fn audit_check(pool: &AnyPool) -> Result<Check> {
    let chain = aerie_store::audit::verify_chain(pool).await?;
    let (state, detail) = if chain.ok {
        ("pass", format!("{} rows, the chain verifies", chain.count))
    } else {
        (
            "fail",
            format!(
                "the chain does not verify at row {}",
                chain
                    .first_bad_id
                    .map_or_else(|| "unknown".to_owned(), |id| id.to_string())
            ),
        )
    };
    Ok(Check::new("audit", state, "Audit chain", detail))
}

/// A restore drill is the only evidence that a backup can be used. Recording it is a decision
/// an operator makes; the checklist names it rather than assuming it.
async fn restore_drill_check(pool: &AnyPool) -> Result<Check> {
    let drills: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events WHERE action = 'backup.restore_drill'",
    )
    .fetch_one(pool)
    .await?;
    let (state, detail) = if drills > 0 {
        ("pass", format!("{drills} restore drill(s) recorded"))
    } else {
        (
            "warn",
            "no restore drill is recorded: a backup nobody has restored is a hope".to_owned(),
        )
    };
    Ok(Check::new("restore-drill", state, "Restore drill", detail))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_fresh_installation_fails_the_owner_check_and_warns_about_what_it_has_not_got() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let answer = snapshot(store.pool(), None).await.unwrap();
        let checks = answer["checks"].as_array().unwrap();
        assert_eq!(checks.len(), 7, "{answer}");
        let owner = checks.iter().find(|check| check["id"] == "owner").unwrap();
        assert_eq!(owner["state"], "fail");
        let key = checks
            .iter()
            .find(|check| check["id"] == "master-key")
            .unwrap();
        assert_eq!(key["state"], "warn", "{key}");
        assert_eq!(answer["summary"]["fail"], 1, "{answer}");
        assert!(
            answer["links"]["doctor"]
                .as_str()
                .unwrap()
                .contains("doctor")
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_owner_and_a_provider_pass_their_checks_and_the_rest_says_what_is_missing() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        aerie_store::providers::add(
            store.pool(),
            None,
            "local",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            "http://127.0.0.1:11434/v1",
            "",
            &["small".to_owned()],
        )
        .await
        .unwrap();
        let answer = snapshot(store.pool(), None).await.unwrap();
        let checks = answer["checks"].as_array().unwrap();
        for id in ["owner", "provider", "audit"] {
            let check = checks.iter().find(|check| check["id"] == id).unwrap();
            assert_eq!(check["state"], "pass", "{id}: {check}");
        }
        // No machine and no drill are warnings, not failures: a new installation has neither yet.
        let machine = checks
            .iter()
            .find(|check| check["id"] == "machines")
            .unwrap();
        assert_eq!(machine["state"], "warn");
        let drill = checks
            .iter()
            .find(|check| check["id"] == "restore-drill")
            .unwrap();
        assert_eq!(drill["state"], "warn");
        assert_eq!(answer["summary"]["fail"], 0, "{answer}");
        store.close().await;
    }
}
