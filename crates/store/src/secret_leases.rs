//! The secret leases that a job's request becomes.
//!
//! Plan 7.21: an agent asks the owner for a secret, the owner answers in the interface, and the
//! value reaches the child process of one job and nothing else. This module is the row that
//! carries that decision, and the only place a value is stored — sealed with the master key, and
//! never read back by a listing.
//!
//! # Why a lease and not an approval
//!
//! An approval is a grant for an action and it is signed, because the agent must be able to
//! verify it without trusting the hub. A secret is the opposite: the agent cannot verify a value
//! and must not hold a key that could mint one. What the agent can check is that it received the
//! answer on the session it authenticated, for a job it is running, and it can then use it once.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// The longest life a lease may have: one hour.
pub const MAX_TTL_SECS: i64 = 3600;

/// The default life of a lease: five minutes.
pub const DEFAULT_TTL_SECS: i64 = 300;

/// How the value is handed to the child.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    /// On an inherited descriptor, whose number the child reads from a variable.
    ///
    /// This is the scope to reach for: it leaves the child's standard input free, it puts
    /// nothing on disk, and the value is the only thing on the descriptor. Plan 7.21 lists it
    /// first.
    Fd,
    /// Written to the child's standard input, which is a pipe.
    Stdin,
    /// Written to a file that the child is told about, and deleted when the job ends.
    File,
}

impl Scope {
    /// Returns the stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fd => "fd",
            Self::Stdin => "stdin",
            Self::File => "file",
        }
    }

    /// Parses a stored name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for a name that is not a scope.
    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "fd" => Ok(Self::Fd),
            "stdin" => Ok(Self::Stdin),
            "file" => Ok(Self::File),
            other => Err(AerieError::Invalid(format!(
                "{other:?} is not a secret scope; the scopes are fd, stdin, and file"
            ))),
        }
    }
}

/// The state of a lease.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// The agent asked and the owner has not answered.
    Pending,
    /// The owner allowed it, and the value is sealed in this row.
    Granted,
    /// The owner refused.
    Denied,
    /// Nobody answered in time.
    Expired,
    /// The agent injected it.
    Used,
}

impl State {
    /// Returns the stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Granted => "granted",
            Self::Denied => "denied",
            Self::Expired => "expired",
            Self::Used => "used",
        }
    }

    /// Parses a stored name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for a name that is not a state.
    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "pending" => Ok(Self::Pending),
            "granted" => Ok(Self::Granted),
            "denied" => Ok(Self::Denied),
            "expired" => Ok(Self::Expired),
            "used" => Ok(Self::Used),
            other => Err(AerieError::Invalid(format!(
                "{other:?} is not a secret lease state"
            ))),
        }
    }
}

/// One lease.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Lease {
    /// The identifier the agent and the owner both use.
    pub id: String,
    /// The machine that asked.
    pub machine_id: String,
    /// The job that needs the value.
    pub job_id: String,
    /// The subtask whose process needs the value, when the job carries one.
    pub subtask_id: Option<String>,
    /// The reference the agent asked for, or the purpose when the agent named none.
    pub reference: String,
    /// How the value will be handed over.
    pub scope: Scope,
    /// The name the child sees.
    pub field: String,
    /// Why the job needs it, in the requester's words.
    pub purpose: String,
    /// Where it is in its life.
    pub state: State,
    /// When it was requested, in Unix seconds.
    pub requested_at: i64,
    /// Who requested it, when that is known.
    pub requested_by: Option<String>,
    /// When the owner answered, in Unix seconds.
    pub decided_at: Option<i64>,
    /// Who answered.
    pub decided_by: Option<String>,
    /// The owner's reason, for a refusal.
    pub decision: Option<String>,
    /// When the lease stops being usable, in Unix seconds.
    pub expires_at: Option<i64>,
}

/// What a request carries.
#[derive(Clone, Debug)]
pub struct NewLease<'a> {
    /// The machine that asked.
    pub machine_id: &'a str,
    /// The job that needs the value.
    pub job_id: &'a str,
    /// The subtask whose process needs the value, when the job carries one.
    pub subtask_id: Option<&'a str>,
    /// The reference, or an empty string when the agent named none.
    pub reference: &'a str,
    /// How the value will be handed over.
    pub scope: Scope,
    /// The name the child sees.
    pub field: &'a str,
    /// Why the job needs it.
    pub purpose: &'a str,
    /// Who asked, when that is known.
    pub requested_by: Option<&'a str>,
}

/// Records one pending lease and returns it.
///
/// The row is `pending` and holds no value: the agent's request never carries one, and the
/// owner's answer is what fills the row.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty purpose or field, and [`AerieError::Storage`]
/// when the insert fails.
pub async fn request(pool: &AnyPool, new: &NewLease<'_>) -> Result<Lease> {
    if new.purpose.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a secret request needs a purpose; an owner cannot allow what nobody explained"
                .to_owned(),
        ));
    }
    if new.field.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a secret request needs a name for the child to read".to_owned(),
        ));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let requested_at = now_unix();
    sqlx::query(
        "INSERT INTO secret_leases (id, machine_id, job_id, subtask_id, reference, scope, field, \
         purpose, state, requested_at, requested_by) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, \
         'pending', $9, $10)",
    )
    .bind(&id)
    .bind(new.machine_id)
    .bind(new.job_id)
    .bind(new.subtask_id)
    .bind(new.reference)
    .bind(new.scope.as_str())
    .bind(new.field)
    .bind(new.purpose)
    .bind(requested_at)
    .bind(new.requested_by)
    .execute(pool)
    .await?;
    let lease = get(pool, &id)
        .await?
        .ok_or_else(|| AerieError::Storage("the lease vanished after its insert".to_owned()))?;
    crate::append_audit(
        pool,
        new.requested_by,
        Some(new.machine_id),
        "secret.requested",
        &serde_json::json!({
            "lease_id": id,
            "job_id": new.job_id,
            "subtask_id": new.subtask_id,
            "reference": new.reference,
            "scope": new.scope.as_str(),
            "field": new.field,
        }),
    )
    .await?;
    Ok(lease)
}

/// Returns one lease.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the read fails.
pub async fn get(pool: &AnyPool, id: &str) -> Result<Option<Lease>> {
    let row = sqlx::query(
        "SELECT id, machine_id, job_id, subtask_id, reference, scope, field, purpose, state, \
         requested_at, requested_by, decided_at, decided_by, decision, expires_at \
         FROM secret_leases WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok(Lease {
            id: row.get("id"),
            machine_id: row.get("machine_id"),
            job_id: row.get("job_id"),
            subtask_id: row.get("subtask_id"),
            reference: row.get("reference"),
            scope: Scope::parse(row.get::<&str, _>("scope"))?,
            field: row.get("field"),
            purpose: row.get("purpose"),
            state: State::parse(row.get::<&str, _>("state"))?,
            requested_at: row.get("requested_at"),
            requested_by: row.get("requested_by"),
            decided_at: row.get("decided_at"),
            decided_by: row.get("decided_by"),
            decision: row.get("decision"),
            expires_at: row.get("expires_at"),
        })
    })
    .transpose()
}

/// Returns the leases in one state, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the read fails.
pub async fn in_state(pool: &AnyPool, state: State) -> Result<Vec<Lease>> {
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT id FROM secret_leases WHERE state = $1 ORDER BY requested_at")
            .bind(state.as_str())
            .fetch_all(pool)
            .await?;
    let mut leases = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(lease) = get(pool, &id).await? {
            leases.push(lease);
        }
    }
    Ok(leases)
}

/// Returns the lease a job already has for one secret, when it has one that can still be used.
///
/// A request can come from two places: the agent, when a job reaches the machine, and a caller
/// that asked before the job ran — the tool a model uses, for instance. Without this the second
/// one would create a second lease, the owner would be asked twice, and the value delivered for
/// one would never be spent for the other. The newest usable lease wins, and a lease that was
/// denied, expired, or used is not reused: the owner's answer is not overridden by a new request.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the read fails.
pub async fn reusable(
    pool: &AnyPool,
    machine_id: &str,
    job_id: &str,
    reference: &str,
    scope: Scope,
    field: &str,
) -> Result<Option<Lease>> {
    let now = now_unix();
    let id: Option<String> = sqlx::query_scalar(
        "SELECT id FROM secret_leases WHERE machine_id = $1 AND job_id = $2 AND reference = $3 \
         AND scope = $4 AND field = $5 AND state IN ('pending', 'granted') \
         AND (expires_at IS NULL OR expires_at > $6) ORDER BY requested_at DESC LIMIT 1",
    )
    .bind(machine_id)
    .bind(job_id)
    .bind(reference)
    .bind(scope.as_str())
    .bind(field)
    .bind(now)
    .fetch_optional(pool)
    .await?;
    match id {
        Some(id) => get(pool, &id).await,
        None => Ok(None),
    }
}

/// Grants one pending lease, with the value already sealed.
///
/// The state moves from `pending` to `granted` and nowhere else: a lease that the owner already
/// refused cannot be granted afterwards, and a second grant of the same lease changes nothing.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the lease is not pending or the lifetime is out of
/// range, and [`AerieError::Storage`] when the write fails.
pub async fn grant(
    pool: &AnyPool,
    id: &str,
    value_sealed: &str,
    decided_by: &str,
    ttl_secs: i64,
) -> Result<i64> {
    if !(1..=MAX_TTL_SECS).contains(&ttl_secs) {
        return Err(AerieError::Invalid(format!(
            "a secret lease lasts between 1 and {MAX_TTL_SECS} seconds"
        )));
    }
    let now = now_unix();
    let expires_at = now.saturating_add(ttl_secs);
    let changed = sqlx::query(
        "UPDATE secret_leases SET state = 'granted', value_sealed = $2, decided_at = $3, \
         decided_by = $4, expires_at = $5 WHERE id = $1 AND state = 'pending'",
    )
    .bind(id)
    .bind(value_sealed)
    .bind(now)
    .bind(decided_by)
    .bind(expires_at)
    .execute(pool)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(AerieError::Invalid(format!(
            "the lease {id} is not waiting for an answer"
        )));
    }
    Ok(expires_at)
}

/// Refuses one pending lease.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the lease is not pending, and [`AerieError::Storage`]
/// when the write fails.
pub async fn deny(pool: &AnyPool, id: &str, decided_by: &str, reason: &str) -> Result<()> {
    let changed = sqlx::query(
        "UPDATE secret_leases SET state = 'denied', decided_at = $2, decided_by = $3, \
         decision = $4 WHERE id = $1 AND state = 'pending'",
    )
    .bind(id)
    .bind(now_unix())
    .bind(decided_by)
    .bind(reason)
    .execute(pool)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(AerieError::Invalid(format!(
            "the lease {id} is not waiting for an answer"
        )));
    }
    Ok(())
}

/// Marks every lease that ran out of time, and returns how many.
///
/// A pending lease expires like a granted one: an owner who never answered has not allowed the
/// value, and a request that waited an hour is not the request the job is still making.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn expire(pool: &AnyPool) -> Result<u64> {
    let now = now_unix();
    // A pending lease has no expiry of its own — the request that created it did not know when a
    // person would look. It expires on the request timeout instead, which the caller applies by
    // asking for the age.
    let changed = sqlx::query(
        "UPDATE secret_leases SET state = 'expired' WHERE state = 'granted' \
         AND expires_at IS NOT NULL AND expires_at <= $1",
    )
    .bind(now)
    .execute(pool)
    .await?;
    Ok(changed.rows_affected())
}

/// Returns the leases that a machine may be given now, and marks them delivered.
///
/// Delivery is a fact the hub records, so a reconnect does not deliver the same value twice. A
/// session that dies between the write and the agent's use leaves a lease that is marked
/// delivered and never used, which is the safe direction: the owner sees a lease that was
/// granted and not used, and grants another.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the read or the write fails.
pub async fn deliver(pool: &AnyPool, machine_id: &str) -> Result<Vec<(Lease, String)>> {
    let now = now_unix();
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM secret_leases WHERE machine_id = $1 AND state = 'granted' \
         AND delivered_at IS NULL AND expires_at > $2 ORDER BY decided_at",
    )
    .bind(machine_id)
    .bind(now)
    .fetch_all(pool)
    .await?;
    let mut ready = Vec::with_capacity(ids.len());
    for id in ids {
        let row = sqlx::query("SELECT value_sealed FROM secret_leases WHERE id = $1")
            .bind(&id)
            .fetch_one(pool)
            .await?;
        let sealed: Option<String> = row.get("value_sealed");
        let Some(sealed) = sealed else {
            continue;
        };
        let updated = sqlx::query(
            "UPDATE secret_leases SET delivered_at = $2 WHERE id = $1 AND delivered_at IS NULL",
        )
        .bind(&id)
        .bind(now)
        .execute(pool)
        .await?;
        if updated.rows_affected() == 0 {
            continue;
        }
        if let Some(lease) = get(pool, &id).await? {
            ready.push((lease, sealed));
        }
    }
    Ok(ready)
}

/// Records that the agent injected one lease, and returns the lease it named.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the lease was never delivered, and
/// [`AerieError::Storage`] when the write fails.
pub async fn mark_used(pool: &AnyPool, id: &str, machine_id: &str) -> Result<Lease> {
    let now = now_unix();
    let changed = sqlx::query(
        "UPDATE secret_leases SET state = 'used', used_at = $2 WHERE id = $1 AND machine_id = $3 \
         AND state = 'granted' AND delivered_at IS NOT NULL",
    )
    .bind(id)
    .bind(now)
    .bind(machine_id)
    .execute(pool)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(AerieError::Invalid(format!(
            "the lease {id} was not delivered to this machine, so it cannot be spent"
        )));
    }
    // The value has been used, and holding it would be a copy nobody needs. A lease row that
    // outlives its use with the sealed value is a second place the value can leak from.
    sqlx::query("UPDATE secret_leases SET value_sealed = NULL WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    get(pool, id)
        .await?
        .ok_or_else(|| AerieError::Storage("the lease vanished after it was spent".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    async fn store() -> Store {
        let store = Store::open_memory().await.unwrap();
        crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        crate::test_support::insert_machine(store.pool(), "m-1").await;
        store
    }

    fn new_lease() -> NewLease<'static> {
        NewLease {
            machine_id: "m-1",
            job_id: "job-1",
            subtask_id: None,
            reference: "secret://vault/db#password",
            scope: Scope::Stdin,
            field: "DB_PASSWORD",
            purpose: "the migration needs the database password",
            requested_by: None,
        }
    }

    #[tokio::test]
    async fn a_request_is_pending_and_holds_no_value() {
        let store = store().await;
        let lease = request(store.pool(), &new_lease()).await.unwrap();
        assert_eq!(lease.state, State::Pending);
        assert_eq!(lease.scope, Scope::Stdin);
        assert!(lease.expires_at.is_none());
        assert_eq!(
            in_state(store.pool(), State::Pending).await.unwrap().len(),
            1
        );
        // The row cannot carry a value before the owner answers.
        let sealed: Option<String> =
            sqlx::query_scalar("SELECT value_sealed FROM secret_leases WHERE id = $1")
                .bind(&lease.id)
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert!(sealed.is_none());
    }

    #[tokio::test]
    async fn the_descriptor_scope_is_a_scope_the_table_accepts() {
        // The table used to allow only `stdin` and `file`, so a `fd` declaration became a
        // lease the store refused and a job that failed on the machine. The constraint and the
        // enum have to agree, and this is the test that says so.
        let store = store().await;
        let mut lease = new_lease();
        lease.scope = Scope::Fd;
        let held = request(store.pool(), &lease).await.unwrap();
        assert_eq!(held.scope, Scope::Fd);
        assert_eq!(Scope::parse("fd").unwrap(), Scope::Fd);
        assert_eq!(Scope::Fd.as_str(), "fd");
    }

    #[tokio::test]
    async fn a_job_that_already_has_a_lease_reuses_it() {
        // Two callers ask for the same secret of the same job: the agent when the job arrives,
        // and the tool a model used before it ran. One lease, one prompt.
        let store = store().await;
        let first = request(store.pool(), &new_lease()).await.unwrap();
        let again = reusable(
            store.pool(),
            "m-1",
            "job-1",
            "secret://vault/db#password",
            Scope::Stdin,
            "DB_PASSWORD",
        )
        .await
        .unwrap();
        assert_eq!(again.map(|lease| lease.id), Some(first.id.clone()));

        // A different variable is a different secret, and a used lease is not reused.
        assert!(
            reusable(
                store.pool(),
                "m-1",
                "job-1",
                "secret://vault/db#password",
                Scope::Stdin,
                "OTHER",
            )
            .await
            .unwrap()
            .is_none()
        );
        grant(store.pool(), &first.id, "sealed", "owner", 300)
            .await
            .unwrap();
        deliver(store.pool(), "m-1").await.unwrap();
        mark_used(store.pool(), &first.id, "m-1").await.unwrap();
        assert!(
            reusable(
                store.pool(),
                "m-1",
                "job-1",
                "secret://vault/db#password",
                Scope::Stdin,
                "DB_PASSWORD",
            )
            .await
            .unwrap()
            .is_none(),
            "a spent lease is not reused"
        );
    }

    #[tokio::test]
    async fn a_subtask_lease_names_its_subtask_and_is_not_the_parent_jobs_lease() {
        // The parent turn and the subtask have different jobs on one machine. The same reference,
        // field, and scope must still be two leases, because a value allowed for one process is
        // not a value allowed for the other.
        let store = store().await;
        let mut parent = new_lease();
        parent.job_id = "job-parent";
        let parent = request(store.pool(), &parent).await.unwrap();
        let mut child = new_lease();
        child.job_id = "job-subtask";
        child.subtask_id = Some("sub-1");
        let child = request(store.pool(), &child).await.unwrap();

        assert_eq!(child.subtask_id.as_deref(), Some("sub-1"));
        assert_ne!(parent.id, child.id);
        let found = reusable(
            store.pool(),
            "m-1",
            "job-parent",
            "secret://vault/db#password",
            Scope::Stdin,
            "DB_PASSWORD",
        )
        .await
        .unwrap()
        .expect("the parent has its own lease");
        assert_eq!(found.id, parent.id);
        assert_eq!(found.subtask_id, None);
        let found = reusable(
            store.pool(),
            "m-1",
            "job-subtask",
            "secret://vault/db#password",
            Scope::Stdin,
            "DB_PASSWORD",
        )
        .await
        .unwrap()
        .expect("the subtask has its own lease");
        assert_eq!(found.id, child.id);
        assert_eq!(found.subtask_id.as_deref(), Some("sub-1"));
        store.close().await;
    }

    #[tokio::test]
    async fn a_request_without_a_purpose_is_refused() {
        let store = store().await;
        let mut invalid = new_lease();
        invalid.purpose = "  ";
        assert!(matches!(
            request(store.pool(), &invalid).await,
            Err(AerieError::Invalid(_))
        ));
    }

    #[tokio::test]
    async fn a_granted_lease_is_delivered_once_and_then_spent() {
        let store = store().await;
        let lease = request(store.pool(), &new_lease()).await.unwrap();
        let expires_at = grant(store.pool(), &lease.id, "sealed-value", "owner", 300)
            .await
            .unwrap();
        assert!(expires_at > now_unix());

        let delivered = deliver(store.pool(), "m-1").await.unwrap();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].1, "sealed-value");
        assert_eq!(delivered[0].0.id, lease.id);
        // A second delivery in the same session, or after a reconnect, sends nothing.
        assert!(deliver(store.pool(), "m-1").await.unwrap().is_empty());

        let used = mark_used(store.pool(), &lease.id, "m-1").await.unwrap();
        assert_eq!(used.state, State::Used);
        // The sealed value is gone once it was used.
        let sealed: Option<String> =
            sqlx::query_scalar("SELECT value_sealed FROM secret_leases WHERE id = $1")
                .bind(&lease.id)
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert!(sealed.is_none());
        assert!(deliver(store.pool(), "m-1").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_denied_lease_is_never_delivered_and_cannot_be_granted() {
        let store = store().await;
        let lease = request(store.pool(), &new_lease()).await.unwrap();
        deny(store.pool(), &lease.id, "owner", "not needed")
            .await
            .unwrap();
        let held = get(store.pool(), &lease.id).await.unwrap().unwrap();
        assert_eq!(held.state, State::Denied);
        assert_eq!(held.decision.as_deref(), Some("not needed"));
        assert!(deliver(store.pool(), "m-1").await.unwrap().is_empty());
        assert!(
            grant(store.pool(), &lease.id, "sealed", "owner", 300)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_lease_that_is_not_delivered_cannot_be_spent() {
        // A machine that never received the value must not be able to claim it used one, and a
        // lease granted for another machine must not be spendable here.
        let store = store().await;
        crate::test_support::insert_machine(store.pool(), "m-2").await;
        let lease = request(store.pool(), &new_lease()).await.unwrap();
        grant(store.pool(), &lease.id, "sealed", "owner", 300)
            .await
            .unwrap();
        assert!(mark_used(store.pool(), &lease.id, "m-1").await.is_err());
        assert!(mark_used(store.pool(), &lease.id, "m-2").await.is_err());
    }

    #[tokio::test]
    async fn an_expired_grant_is_not_delivered() {
        let store = store().await;
        let lease = request(store.pool(), &new_lease()).await.unwrap();
        grant(store.pool(), &lease.id, "sealed", "owner", 300)
            .await
            .unwrap();
        // Move the expiry into the past, which is what a clock does.
        sqlx::query("UPDATE secret_leases SET expires_at = $2 WHERE id = $1")
            .bind(&lease.id)
            .bind(now_unix() - 1)
            .execute(store.pool())
            .await
            .unwrap();
        assert!(deliver(store.pool(), "m-1").await.unwrap().is_empty());
        assert_eq!(expire(store.pool()).await.unwrap(), 1);
        assert_eq!(
            get(store.pool(), &lease.id).await.unwrap().unwrap().state,
            State::Expired
        );
    }

    #[tokio::test]
    async fn a_lifetime_outside_the_range_is_refused() {
        let store = store().await;
        let lease = request(store.pool(), &new_lease()).await.unwrap();
        assert!(
            grant(store.pool(), &lease.id, "sealed", "owner", 0)
                .await
                .is_err()
        );
        assert!(
            grant(store.pool(), &lease.id, "sealed", "owner", MAX_TTL_SECS + 1)
                .await
                .is_err()
        );
        assert!(
            grant(store.pool(), &lease.id, "sealed", "owner", MAX_TTL_SECS)
                .await
                .is_ok()
        );
    }
}
