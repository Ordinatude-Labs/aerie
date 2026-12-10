//! The hub's half of a secret request: create the lease, answer, deliver, and audit.
//!
//! The value never appears in an audit row, a log line, or an error. What is recorded is the
//! reference, the scope, the size, and who allowed it — which is what an auditor can act on and
//! what a reader of the chain cannot steal.

use std::path::Path;

use aerie_core::{AerieError, Result};
use aerie_store::secret_leases::{self, Lease, NewLease, Scope, State};
use aerie_store::{MasterKey, SecretStore};
use sqlx::AnyPool;

/// Creates a pending lease from one request, refusing a reference this hub cannot serve.
///
/// The reference is checked against the provider allowlist and the enabled flag without
/// resolving it: an owner should not be asked about a secret that this hub would refuse anyway,
/// and a reference that names no provider is a mistake worth reporting before a person is
/// interrupted. A subtask identifier is checked against the job that carries it, so a lease can
/// name the subtask only when the job does.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when no provider may serve the reference or the job does
/// not carry the named subtask, [`AerieError::Invalid`] when the scope is not one this build has,
/// and [`AerieError::Storage`] when the request cannot be recorded.
#[allow(clippy::too_many_arguments)]
pub async fn accept(
    pool: &AnyPool,
    machine_id: &str,
    job_id: &str,
    reference: &str,
    scope: &str,
    field: &str,
    purpose: &str,
    subtask_id: Option<&str>,
) -> Result<Lease> {
    let scope = Scope::parse(scope)?;
    let reference = reference.trim();
    // The job is the authority on which subtask it carries. An agent that names a different
    // subtask, or omits the one its job carries, is refused before a person is asked. A job that
    // does not exist is allowed only when the request names no subtask: the model-facing route
    // creates a lease for a job identifier before the agent has seen it.
    match aerie_store::jobs::subtask_of(pool, job_id).await {
        Ok(carried) if carried.as_deref() == subtask_id => {}
        Ok(_) => {
            return Err(AerieError::PolicyDenied(format!(
                "the job {job_id} does not carry the subtask the request names"
            )));
        }
        Err(aerie_core::AerieError::NotFound(_)) if subtask_id.is_none() => {}
        Err(error) => {
            return Err(AerieError::PolicyDenied(format!(
                "the secret request names a job this hub cannot link to a subtask: {}",
                error.message()
            )));
        }
    }
    // A job may already have a lease for this secret: a caller asked before the job reached
    // the machine, or a reconnect asked again. Reusing it keeps one prompt and one value.
    if let Some(held) =
        secret_leases::reusable(pool, machine_id, job_id, reference, scope, field).await?
    {
        return Ok(held);
    }
    if reference.is_empty() {
        // A job may ask for "a database password" without naming a provider, and the owner
        // then types the value. The lease records the purpose as its subject.
        return secret_leases::request(
            pool,
            &NewLease {
                machine_id,
                job_id,
                subtask_id,
                reference: "",
                scope,
                field,
                purpose,
                requested_by: None,
            },
        )
        .await;
    }
    let parsed = aerie_store::secrets::parse_reference(reference)?;
    let provider = aerie_store::secrets::get(pool, &parsed.provider).await?;
    if !provider.enabled {
        return Err(AerieError::PolicyDenied(format!(
            "the provider {} is disabled, so the request is refused before anybody is asked",
            parsed.provider
        )));
    }
    if !aerie_store::secrets::allowed(&provider, &parsed.path) {
        return Err(AerieError::PolicyDenied(format!(
            "the path {} is outside the allowlist of the provider {}",
            parsed.path, parsed.provider
        )));
    }
    secret_leases::request(
        pool,
        &NewLease {
            machine_id,
            job_id,
            subtask_id,
            reference,
            scope,
            field,
            purpose,
            requested_by: None,
        },
    )
    .await
}

/// Allows one pending lease, sealing the value with the master key.
///
/// The owner either types a value or picks a reference; a typed value is sealed here and a
/// reference is resolved through the one resolver, which enforces the allowlist and the budget
/// and audits `secret.resolved` without the value.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the lease is not pending or the lifetime is out of
/// range, [`AerieError::PolicyDenied`] when a reference may not be resolved, and
/// [`AerieError::Storage`] when the write fails.
pub async fn allow(
    pool: &AnyPool,
    data_dir: &Path,
    id: &str,
    value: Option<&str>,
    reference: Option<&str>,
    decided_by: &str,
    ttl_secs: i64,
) -> Result<i64> {
    let lease = secret_leases::get(pool, id)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("the lease {id}")))?;
    if lease.state != State::Pending {
        return Err(AerieError::Invalid(format!(
            "the lease {id} is {} and not waiting for an answer",
            lease.state.as_str()
        )));
    }
    let sealer = SecretStore::new(&open_master_key(data_dir)?)?;
    let plaintext = match (value, reference) {
        (Some(value), None) => value.to_owned(),
        (None, Some(reference)) => {
            let resolved = crate::secrets::resolve(pool, &sealer, reference, None, None).await?;
            resolved.value.expose().to_owned()
        }
        (Some(_), Some(_)) => {
            return Err(AerieError::Invalid(
                "an answer is a value or a reference, not both".to_owned(),
            ));
        }
        (None, None) => {
            return Err(AerieError::Invalid(
                "an answer needs a value or a reference to resolve".to_owned(),
            ));
        }
    };
    let size = plaintext.len();
    let sealed = sealer.seal(&plaintext)?;
    let expires_at = secret_leases::grant(pool, id, &sealed, decided_by, ttl_secs).await?;
    aerie_store::append_audit(
        pool,
        Some(decided_by),
        Some(&lease.machine_id),
        "secret.granted",
        &serde_json::json!({
            "lease_id": id,
            "job_id": lease.job_id,
            "subtask_id": lease.subtask_id,
            "reference": lease.reference,
            "scope": lease.scope.as_str(),
            "field": lease.field,
            "bytes": size,
            "expires_at": expires_at,
        }),
    )
    .await?;
    Ok(expires_at)
}

/// Refuses one pending lease and records why.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the lease is not pending, and
/// [`AerieError::Storage`] when the write fails.
pub async fn refuse(pool: &AnyPool, id: &str, reason: &str, decided_by: &str) -> Result<()> {
    let lease = secret_leases::get(pool, id)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("the lease {id}")))?;
    secret_leases::deny(pool, id, decided_by, reason).await?;
    aerie_store::append_audit(
        pool,
        Some(decided_by),
        Some(&lease.machine_id),
        "secret.denied",
        &serde_json::json!({
            "lease_id": id,
            "job_id": lease.job_id,
            "subtask_id": lease.subtask_id,
            "reference": lease.reference,
            "reason": reason,
        }),
    )
    .await?;
    Ok(())
}

/// Returns the answers a machine must be sent now, with the value opened for the session.
///
/// The delivery is recorded before this returns, so a session that dies after the send does not
/// deliver the same value again. The value is opened here and not stored anywhere: it lives in
/// the frame that carries it.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be marked delivered, and
/// [`AerieError::Crypto`] when a sealed value cannot be opened.
pub async fn answers(
    pool: &AnyPool,
    data_dir: &Path,
    machine_id: &str,
) -> Result<Vec<aerie_protocol::messages::SecretAnswer>> {
    secret_leases::expire(pool).await?;
    let ready = secret_leases::deliver(pool, machine_id).await?;
    if ready.is_empty() {
        return Ok(Vec::new());
    }
    let sealer = SecretStore::new(&open_master_key(data_dir)?)?;
    let mut answers = Vec::with_capacity(ready.len());
    for (lease, sealed) in ready {
        let value = sealer.open(&sealed)?;
        answers.push(aerie_protocol::messages::SecretAnswer {
            reply_to: aerie_core::RequestId::new(),
            lease_id: lease.id,
            state: "granted".to_owned(),
            value: Some(value.expose().to_owned()),
            expires_at: lease.expires_at,
            reason: None,
        });
    }
    Ok(answers)
}

/// Records that one machine used a lease, and audits it without the value.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the lease was not delivered to that machine, and
/// [`AerieError::Storage`] when the write fails.
pub async fn used(pool: &AnyPool, machine_id: &str, lease_id: &str) -> Result<()> {
    let lease = secret_leases::mark_used(pool, lease_id, machine_id).await?;
    aerie_store::append_audit(
        pool,
        None,
        Some(machine_id),
        "secret.used",
        &serde_json::json!({
            "lease_id": lease.id,
            "job_id": lease.job_id,
            "subtask_id": lease.subtask_id,
            "reference": lease.reference,
            "scope": lease.scope.as_str(),
        }),
    )
    .await?;
    Ok(())
}

/// Opens the master key for the data directory.
fn open_master_key(data_dir: &Path) -> Result<MasterKey> {
    crate::cli::open_master_key(data_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    async fn store() -> (tempfile::TempDir, Store, String) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        aerie_store::test_support::insert_machine(store.pool(), "m-1").await;
        (dir, store, owner.user_id.to_string())
    }

    /// Writes the master key where the CLI reads it, so a decision can seal a value.
    fn key_file(dir: &Path) -> MasterKey {
        let key = MasterKey::from_bytes([5u8; 32]);
        key.write_new(&dir.join("master.key")).unwrap();
        key
    }

    #[tokio::test]
    async fn a_request_without_a_reference_becomes_a_pending_lease() {
        let (dir, store, _owner) = store().await;
        key_file(dir.path());
        let lease = accept(
            store.pool(),
            "m-1",
            "job-1",
            "",
            "stdin",
            "DB_PASSWORD",
            "the migration needs the database password",
            None,
        )
        .await
        .unwrap();
        assert_eq!(lease.state, State::Pending);
        assert_eq!(lease.reference, "");
    }

    #[tokio::test]
    async fn the_descriptor_scope_reaches_a_pending_lease() {
        // The whole chain from a declaration to a lease: `fd` must survive the parse, because a
        // scope the store does not know is a request the hub answers with `denied`.
        let (dir, store, _owner) = store().await;
        key_file(dir.path());
        let lease = accept(
            store.pool(),
            "m-1",
            "job-1",
            "",
            "fd",
            "AERIE_SECRET_FD",
            "the job needs a token",
            None,
        )
        .await
        .unwrap();
        assert_eq!(lease.scope, Scope::Fd);
        assert_eq!(lease.field, "AERIE_SECRET_FD");
    }

    #[tokio::test]
    async fn a_reference_no_provider_serves_is_refused_before_anybody_is_asked() {
        let (dir, store, _owner) = store().await;
        key_file(dir.path());
        let error = accept(
            store.pool(),
            "m-1",
            "job-1",
            "secret://absent/db#password",
            "stdin",
            "DB_PASSWORD",
            "the migration needs it",
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)), "{error}");
        assert!(
            secret_leases::in_state(store.pool(), State::Pending)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_typed_value_is_sealed_and_delivered_once_then_spent() {
        let (dir, store, owner) = store().await;
        let key = key_file(dir.path());
        let lease = accept(
            store.pool(),
            "m-1",
            "job-1",
            "",
            "file",
            "DB_PASSWORD_FILE",
            "the migration needs the database password",
            None,
        )
        .await
        .unwrap();
        allow(
            store.pool(),
            dir.path(),
            &lease.id,
            Some("hunter2"),
            None,
            &owner,
            300,
        )
        .await
        .unwrap();

        let ready = answers(store.pool(), dir.path(), "m-1").await.unwrap();
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].value.as_deref(), Some("hunter2"));
        assert_eq!(ready[0].state, "granted");
        // A second pass has nothing: the delivery was recorded.
        assert!(
            answers(store.pool(), dir.path(), "m-1")
                .await
                .unwrap()
                .is_empty()
        );

        used(store.pool(), "m-1", &lease.id).await.unwrap();
        let row = secret_leases::get(store.pool(), &lease.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.state, State::Used);

        // The audit names the lease, the reference, and the size, and never the value.
        let actions: Vec<String> = sqlx::query_scalar("SELECT action FROM audit_events")
            .fetch_all(store.pool())
            .await
            .unwrap();
        assert!(
            actions.iter().any(|action| action == "secret.granted"),
            "{actions:?}"
        );
        assert!(
            actions.iter().any(|action| action == "secret.used"),
            "{actions:?}"
        );
        let details: Vec<String> = sqlx::query_scalar("SELECT detail_json FROM audit_events")
            .fetch_all(store.pool())
            .await
            .unwrap();
        assert!(
            !details.iter().any(|row| row.contains("hunter2")),
            "the audit chain must never hold the value"
        );
        assert!(
            details.iter().any(|row| row.contains("\"bytes\":7")),
            "the row records the size, which is what a reader can act on: {details:?}"
        );
        drop(key);
    }

    /// Records one job and, when `subtask` is named, the subtask it carries.
    async fn job(pool: &AnyPool, machine: &str, id: &str, subtask: Option<&str>) {
        aerie_store::jobs::create_job(
            pool,
            &aerie_store::jobs::NewJob {
                machine_id: machine,
                conversation_id: None,
                argv: &["true".to_owned()],
                cwd: "/tmp",
                env_json: "{}",
                risk_class: "R0",
                network_policy: "none",
                requested_by: Some("builder"),
                container: Some(""),
                secrets_json: "[]",
            },
            id,
        )
        .await
        .unwrap();
        if let Some(subtask) = subtask {
            aerie_store::jobs::attach_subtask(pool, id, subtask, 1, 0)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn a_subtask_job_lease_names_the_subtask_and_delivers_only_its_value() {
        let (dir, store, owner) = store().await;
        key_file(dir.path());
        let sub = aerie_store::subtasks::start(
            store.pool(),
            &aerie_store::subtasks::New {
                kind: "summarize",
                input: "summarise the build",
                output_schema: None,
                parent_conversation: Some("conv-1"),
                parent_subtask: None,
                parent_model: None,
                budget_micros: 0,
            },
        )
        .await
        .unwrap();
        job(store.pool(), "m-1", "job-sub", Some(&sub.id)).await;
        job(store.pool(), "m-1", "job-parent", None).await;

        let lease = accept(
            store.pool(),
            "m-1",
            "job-sub",
            "",
            "stdin",
            "BUILD_TOKEN",
            "the subtask reads the build",
            Some(&sub.id),
        )
        .await
        .unwrap();
        assert_eq!(lease.subtask_id.as_deref(), Some(sub.id.as_str()));
        assert_eq!(lease.job_id, "job-sub");

        // The parent job cannot claim the subtask's lease, and the subtask cannot name another.
        let error = accept(
            store.pool(),
            "m-1",
            "job-parent",
            "",
            "stdin",
            "BUILD_TOKEN",
            "the parent reads the build",
            Some(&sub.id),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, AerieError::PolicyDenied(_)), "{error}");
        // A subtask job's request that omits the subtask is refused too: the card must name it.
        let error = accept(
            store.pool(),
            "m-1",
            "job-sub",
            "",
            "stdin",
            "BUILD_TOKEN",
            "the subtask reads the build",
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(error, AerieError::PolicyDenied(_)), "{error}");

        allow(
            store.pool(),
            dir.path(),
            &lease.id,
            Some("token-value"),
            None,
            &owner,
            300,
        )
        .await
        .unwrap();
        let answers = answers(store.pool(), dir.path(), "m-1").await.unwrap();
        assert_eq!(answers.len(), 1, "one lease was granted");
        assert_eq!(answers[0].lease_id, lease.id);
        assert_eq!(
            aerie_store::secret_leases::get(store.pool(), &lease.id)
                .await
                .unwrap()
                .unwrap()
                .job_id,
            "job-sub"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_subtask_lease_reports_a_refusal_and_an_expiry() {
        let (dir, store, owner) = store().await;
        key_file(dir.path());
        let refused = accept(
            store.pool(),
            "m-1",
            "job-1",
            "",
            "stdin",
            "BUILD_TOKEN",
            "the subtask reads the build",
            None,
        )
        .await
        .unwrap();
        refuse(store.pool(), &refused.id, "not this build", &owner)
            .await
            .unwrap();
        assert_eq!(
            secret_leases::get(store.pool(), &refused.id)
                .await
                .unwrap()
                .unwrap()
                .state,
            State::Denied
        );
        assert!(
            answers(store.pool(), dir.path(), "m-1")
                .await
                .unwrap()
                .is_empty()
        );

        let expired = accept(
            store.pool(),
            "m-1",
            "job-2",
            "",
            "stdin",
            "BUILD_TOKEN",
            "the subtask reads the build",
            None,
        )
        .await
        .unwrap();
        allow(
            store.pool(),
            dir.path(),
            &expired.id,
            Some("token-value"),
            None,
            &owner,
            300,
        )
        .await
        .unwrap();
        sqlx::query("UPDATE secret_leases SET expires_at = $2 WHERE id = $1")
            .bind(&expired.id)
            .bind(aerie_core::now_unix() - 1)
            .execute(store.pool())
            .await
            .unwrap();
        assert!(
            answers(store.pool(), dir.path(), "m-1")
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            secret_leases::get(store.pool(), &expired.id)
                .await
                .unwrap()
                .unwrap()
                .state,
            State::Expired
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_refusal_is_recorded_and_never_delivered() {
        let (dir, store, owner) = store().await;
        key_file(dir.path());
        let lease = accept(
            store.pool(),
            "m-1",
            "job-1",
            "",
            "stdin",
            "DB_PASSWORD",
            "the migration needs it",
            None,
        )
        .await
        .unwrap();
        refuse(store.pool(), &lease.id, "not this job", &owner)
            .await
            .unwrap();
        assert!(
            answers(store.pool(), dir.path(), "m-1")
                .await
                .unwrap()
                .is_empty()
        );
        let row = secret_leases::get(store.pool(), &lease.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.state, State::Denied);
        assert_eq!(row.decision.as_deref(), Some("not this job"));
    }
}
