//! The lab inventory, as the window reads it and a person changes it.
//!
//! One loopback route, for the reason `/board` and `/profile` are loopback (ADR 0037): the lab
//! belongs to the installation, and the person at the machine the hub runs on owns it.
//!
//! - `GET /lab` answers every resource with the six things §7.15 names, the state of its lock,
//!   whether the dispatcher can refuse work for it, and its gateway status.
//! - `POST /lab` adds a resource, takes or releases a lock, records test evidence, records a
//!   snapshot value, marks a recorded snapshot as the baseline, or refuses a gateway operation.
//!   Every rule is in [`aerie_store::lab`] and a refusal is returned in the store's own sentence.
//!
//! **A snapshot is a record, and a restore is a pointer.** `snapshot` writes a label, a hash, an
//! operator, and a time; it takes no snapshot. `restore` with a `label` marks that record as the
//! current baseline and restores nothing on the machine. With no label it keeps its older meaning:
//! a status change back to `ready`.
//!
//! **The gateway is a status, not an adapter.** Every resource answers `gateway.configured: false`
//! and `gateway.detail: "no gateway adapter configured"`, because this build has no hypervisor and
//! no declared adapter protocol. A `snapshot` or `restore` with `execute: true`, and a `delete`,
//! are refused with that sentence; nothing on the machine changes and no command is run. The
//! recording actions stay available and keep their meaning.
//!
//! **The profile's `lab` toggle bounds the surface.** With it off a read answers no resources and a
//! sentence saying the profile hides the lab, and a write is refused in the same words. The toggle
//! hides and deletes nothing.
//!
//! **What this route does not do.** It does not snapshot, restore, or delete a VM, a snapshot, or a
//! file. There is no hypervisor here: the snapshot baseline is a value a person typed, and the guide
//! (`docs/operations/lab.md`) says so. The `snapshot` and `restore` actions write records and a
//! baseline pointer only; a route that claimed to restore a machine and failed would be worse than
//! one that never offers it.

use aerie_core::{AerieError, Result};
use sqlx::AnyPool;

use crate::admin_api::Answer;

/// The path that reads and changes the lab.
pub const PATH: &str = "/lab";

/// The sentence a hidden lab answers with, so a read and a write say the same thing.
pub const HIDDEN: &str = "The usage profile hides the lab; Settings → How you work turns it back on. \
                          Nothing was deleted.";

/// Answers the lab route: a read, or one write.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body is not an action the lab has, when a write names no
/// resource, or when the profile hides the lab; and [`AerieError::Storage`] when a row cannot be read
/// or written. A refusal from the lab's own rules is returned in the sentence the store wrote.
pub async fn answer(pool: &AnyPool, target: &str, body: Option<&[u8]>) -> Result<Answer> {
    let on = aerie_store::profiles::current(pool).await?.lab;
    let query = target.split_once('?').map_or("", |(_, query)| query);
    let selected = selected(query);
    let Some(body) = body else {
        return read(pool, on, &selected).await;
    };
    if !on {
        return Err(AerieError::PolicyDenied(HIDDEN.to_owned()));
    }
    let Ok(request) = serde_json::from_slice::<Request>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a lab action: it needs an `action`".to_owned(),
        ));
    };
    write(pool, &request).await?;
    // The answer is the lab after the write, so the window redraws from one shape.
    read(pool, true, &selected).await
}

/// The `?resource=` a read may name, decoded.
fn selected(query: &str) -> String {
    query
        .split('&')
        .find_map(|pair| pair.strip_prefix("resource="))
        .map(|value| {
            value
                .replace("%2F", "/")
                .replace("%20", " ")
                .replace("%3A", ":")
        })
        .unwrap_or_default()
}

/// Answers the read: the resources, their locks, and the evidence of the selected one.
async fn read(pool: &AnyPool, on: bool, selected: &str) -> Result<Answer> {
    let now = aerie_core::now_unix();
    let resources = aerie_store::lab::list(pool).await?;
    let mut rows = Vec::with_capacity(resources.len());
    let mut evidence = Vec::new();
    let mut snapshots = Vec::new();
    let mut message = String::new();
    if on {
        for resource in &resources {
            let state = aerie_store::lab::lock_state(pool, &resource.id, now).await?;
            rows.push(view(resource, &state));
            if !selected.is_empty() && resource.name == selected {
                evidence = aerie_store::lab::evidence(pool, &resource.id)
                    .await?
                    .iter()
                    .map(evidence_view)
                    .collect();
                snapshots = aerie_store::lab::snapshots(pool, &resource.id)
                    .await?
                    .iter()
                    .map(snapshot_view)
                    .collect();
            }
        }
        if resources.is_empty() {
            message = "The lab is empty; add a resource with `aerie-hub lab add`.".to_owned();
        }
    }
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "on": on,
            "hidden": !on,
            "kinds": aerie_store::lab::KINDS,
            "statuses": aerie_store::lab::STATUSES,
            "resources": rows,
            "evidence": evidence,
            "snapshots": snapshots,
            "message": if on { message } else { HIDDEN.to_owned() },
        }),
    })
}

/// One resource as the window reads it.
fn view(
    resource: &aerie_store::lab::Resource,
    lock: &aerie_store::lab::LockState,
) -> serde_json::Value {
    let gateway = resource.gateway();
    serde_json::json!({
        "id": resource.id,
        "kind": resource.kind,
        "name": resource.name,
        "labels": resource.labels,
        "owner": resource.owner,
        "access_path": resource.access_path,
        "snapshot_baseline": resource.snapshot_baseline,
        "config_hash": resource.config_hash,
        "status": resource.status,
        "machine": resource.machine_id,
        // The name of a vault entry, never a value: the store refuses anything else.
        "secret": resource.secret_ref,
        "enforced": resource.enforceable(),
        // A status, not an implementation: this build has no adapter to call.
        "gateway": {
            "configured": gateway.configured,
            "adapter": gateway.adapter,
            "detail": gateway.detail,
        },
        "lock": {
            "state": lock.as_str(),
            "owner": lock.owner(),
            "until": match lock {
                aerie_store::lab::LockState::Held { until, .. }
                | aerie_store::lab::LockState::Stale { ended: until, .. } => *until,
                aerie_store::lab::LockState::Unlocked => 0,
            },
        },
    })
}

/// One evidence row as the window reads it.
fn evidence_view(evidence: &aerie_store::lab::Evidence) -> serde_json::Value {
    serde_json::json!({
        "id": evidence.id,
        "machine": evidence.machine,
        "command": evidence.command,
        "operator": evidence.operator,
        "artefact": evidence.artefact_path,
        "at": evidence.recorded_at,
    })
}

/// One snapshot record as the window reads it.
fn snapshot_view(snapshot: &aerie_store::lab::Snapshot) -> serde_json::Value {
    serde_json::json!({
        "id": snapshot.id,
        "label": snapshot.label,
        "hash": snapshot.hash,
        "operator": snapshot.operator,
        "recorded_at": snapshot.recorded_at,
        "baseline": snapshot.is_baseline(),
        "baseline_at": snapshot.baseline_at,
    })
}

/// One write, as the window sends it.
#[derive(Debug, Default, serde::Deserialize)]
struct Request {
    /// `add`, `lock`, `unlock`, `retire`, `restore`, `snapshot`, `delete`, or `evidence`.
    #[serde(default)]
    action: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    labels: String,
    #[serde(default)]
    owner: String,
    #[serde(default)]
    access_path: String,
    #[serde(default)]
    snapshot_baseline: String,
    #[serde(default)]
    config_hash: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    machine: String,
    #[serde(default)]
    secret: String,
    /// The lock's lifetime in seconds, when it is not the store's default.
    #[serde(default)]
    ttl_secs: i64,
    #[serde(default)]
    command: String,
    #[serde(default)]
    operator: String,
    #[serde(default)]
    artefact: String,
    /// The label of a snapshot record, for `snapshot` and for `restore`.
    #[serde(default)]
    label: String,
    /// The hash a snapshot records.
    #[serde(default)]
    hash: String,
    /// Ask a gateway adapter to take or restore a machine, instead of recording a value.
    ///
    /// No adapter exists in this build, so the answer is a refusal; the field exists so a caller
    /// that means the machine operation cannot be mistaken for one that means the record.
    #[serde(default)]
    execute: bool,
}

/// Runs one write.
async fn write(pool: &AnyPool, request: &Request) -> Result<()> {
    match request.action.trim() {
        "add" => {
            aerie_store::lab::add(
                pool,
                &aerie_store::lab::NewResource {
                    kind: &request.kind,
                    name: &request.name,
                    labels: &request.labels,
                    owner: &request.owner,
                    access_path: &request.access_path,
                    snapshot_baseline: &request.snapshot_baseline,
                    config_hash: &request.config_hash,
                    status: &request.status,
                    machine_id: &request.machine,
                    secret_ref: &request.secret,
                },
            )
            .await?;
        }
        "lock" => {
            let ttl = if request.ttl_secs > 0 {
                request.ttl_secs
            } else {
                aerie_store::lab::DEFAULT_TTL_SECS
            };
            aerie_store::lab::lock(pool, &request.name, &request.owner, ttl).await?;
        }
        "unlock" => {
            aerie_store::lab::unlock(pool, &request.name, &request.owner).await?;
        }
        "retire" => {
            aerie_store::lab::set_status(pool, &request.name, "retired").await?;
        }
        "restore" => {
            if request.execute {
                aerie_store::lab::refuse_gateway_operation(pool, &request.name, "restore").await?;
            } else if request.label.trim().is_empty() {
                aerie_store::lab::set_status(pool, &request.name, "ready").await?;
            } else {
                aerie_store::lab::restore_snapshot(
                    pool,
                    &request.name,
                    &request.label,
                    &request.operator,
                )
                .await?;
            }
        }
        "snapshot" => {
            if request.execute {
                aerie_store::lab::refuse_gateway_operation(pool, &request.name, "snapshot").await?;
            } else {
                aerie_store::lab::record_snapshot(
                    pool,
                    &aerie_store::lab::NewSnapshot {
                        resource: &request.name,
                        label: &request.label,
                        hash: &request.hash,
                        operator: &request.operator,
                    },
                )
                .await?;
            }
        }
        "delete" => {
            aerie_store::lab::refuse_gateway_operation(pool, &request.name, "delete").await?;
        }
        "evidence" => {
            aerie_store::lab::record_evidence(
                pool,
                &aerie_store::lab::NewEvidence {
                    resource: &request.name,
                    machine: &request.machine,
                    command: &request.command,
                    operator: &request.operator,
                    artefact_path: &request.artefact,
                },
            )
            .await?;
        }
        other => {
            return Err(AerieError::Invalid(format!(
                "{other:?} is not a lab action; use add, lock, unlock, retire, restore, snapshot, \
                 delete, or evidence"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn setup() -> aerie_store::Store {
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::profiles::set(store.pool(), aerie_store::profiles::RELEASE_SQUAD)
            .await
            .unwrap();
        aerie_store::test_support::insert_machine(
            store.pool(),
            "00000000-0000-0000-0000-000000000001",
        )
        .await;
        aerie_store::lab::add(
            store.pool(),
            &aerie_store::lab::NewResource {
                kind: "build_server",
                name: "build-01",
                owner: "alice",
                access_path: "ssh build01.lab",
                machine_id: "00000000-0000-0000-0000-000000000001",
                ..aerie_store::lab::NewResource::default()
            },
        )
        .await
        .unwrap();
        store
    }

    async fn post(pool: &AnyPool, body: serde_json::Value) -> Result<Answer> {
        let bytes = serde_json::to_vec(&body).unwrap();
        answer(pool, PATH, Some(&bytes)).await
    }

    #[tokio::test]
    async fn the_read_names_the_gateway_and_gateway_actions_are_refused() {
        let store = setup().await;
        let pool = store.pool();

        let read = answer(pool, PATH, None).await.unwrap();
        let gateway = &read.body["resources"][0]["gateway"];
        assert_eq!(gateway["configured"], false);
        assert_eq!(gateway["adapter"], aerie_store::lab::GATEWAY_NONE);
        assert_eq!(gateway["detail"], aerie_store::lab::NO_GATEWAY_ADAPTER);

        let requests = [
            serde_json::json!({
                "action": "snapshot",
                "name": "build-01",
                "label": "before",
                "hash": "git:4f4e4f6",
                "operator": "alice",
                "execute": true,
            }),
            serde_json::json!({
                "action": "restore",
                "name": "build-01",
                "label": "before",
                "operator": "alice",
                "execute": true,
            }),
            serde_json::json!({ "action": "delete", "name": "build-01" }),
        ];
        for body in requests {
            let operation = body["action"].as_str().unwrap().to_owned();
            let error = post(pool, body).await.unwrap_err();
            assert!(matches!(error, AerieError::PolicyDenied(_)));
            assert!(
                error.message().contains("no gateway adapter configured"),
                "{}",
                error.message()
            );
            assert!(
                error.message().contains(&operation),
                "the refusal names {operation}: {}",
                error.message()
            );
        }

        // The recording action is not the gateway action: without `execute` it still writes a row.
        let recorded = post(
            pool,
            serde_json::json!({
                "action": "snapshot",
                "name": "build-01",
                "label": "before",
                "hash": "git:4f4e4f6",
                "operator": "alice",
            }),
        )
        .await
        .expect("a snapshot record is written");
        assert_eq!(recorded.status, 200);
        assert_eq!(
            aerie_store::lab::snapshots(pool, "build-01")
                .await
                .unwrap()
                .len(),
            1
        );
    }
}
