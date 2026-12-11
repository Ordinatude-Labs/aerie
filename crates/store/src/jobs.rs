//! Machines, enrolment, jobs, and job output.
//!
//! Output is hybrid. The first [`INLINE_LIMIT`] bytes of a stream stay in the
//! row, because the UI reads the tail often and a small row is cheaper than a
//! file open. The rest goes to a per-job ring buffer file, and the row keeps the
//! location and the chunk hash.
//!
//! The whole-stream value is a hash chain over the chunk hashes, not a hash of
//! the concatenation. A chain can be extended as chunks arrive; a single hash
//! would need every byte in memory at the end.

use std::path::{Path, PathBuf};

use aerie_core::hash::{hex_encode, sha256, sha256_hex};
use aerie_core::{AerieError, Result, now_unix};
use serde::{Deserialize, Serialize};
use sqlx::{AnyPool, Row};

/// The bytes of one stream that stay in the row.
pub const INLINE_LIMIT: usize = 256 * 1024;

/// The default cap for one spilled stream, in bytes.
///
/// When the file passes the cap, the oldest bytes are dropped and the newest are
/// kept. A build log is more useful at its end than at its start.
pub const SPILL_CAP: u64 = 64 * 1024 * 1024;

/// Which stream a chunk came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stream {
    /// Standard output.
    Stdout,
    /// Standard error.
    Stderr,
}

impl Stream {
    /// Returns the stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }
}

/// The state of a job.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JobStatus {
    /// Accepted, not started.
    Queued,
    /// Running on the machine.
    Running,
    /// Ended with an exit code.
    Exited,
    /// Ended with an error.
    Failed,
    /// Cancelled by the user or the hub.
    Cancelled,
    /// Refused by policy.
    Denied,
}

impl JobStatus {
    /// Returns the stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Exited => "exited",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Denied => "denied",
        }
    }
}

/// Why a cancel was asked for.
///
/// The set is closed. The unknown-failure lane stops a job in a different way
/// from an owner cancel, so the reason travels with the request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CancelReason {
    /// The owner asked to stop the job.
    Owner,
    /// A fleet stop asked to stop the job.
    Fleet,
    /// The unknown-failure lane stopped the job.
    Unclassified,
}

impl CancelReason {
    /// Returns the stored code.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Fleet => "fleet",
            Self::Unclassified => "unclassified",
        }
    }

    /// Returns the reason for a stored code.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Integrity`] for a code that the schema does not
    /// allow, which means that the row was edited by hand.
    pub fn from_stored(stored: &str) -> Result<Self> {
        match stored {
            "owner" => Ok(Self::Owner),
            "fleet" => Ok(Self::Fleet),
            "unclassified" => Ok(Self::Unclassified),
            other => Err(AerieError::Integrity(format!(
                "the cancel reason {other} is not one that the schema allows"
            ))),
        }
    }
}

/// A job to record.
#[derive(Clone, Debug)]
pub struct NewJob<'a> {
    /// The machine that runs it.
    pub machine_id: &'a str,
    /// The conversation, when one exists.
    pub conversation_id: Option<&'a str>,
    /// The argument vector. Never a shell string.
    pub argv: &'a [String],
    /// The working directory.
    pub cwd: &'a str,
    /// The environment.
    pub env_json: &'a str,
    /// The risk class name.
    pub risk_class: &'a str,
    /// The network policy name.
    pub network_policy: &'a str,
    /// Who asked.
    pub requested_by: Option<&'a str>,
    /// The container request.
    ///
    /// `None` runs the job as a process. `Some("")` asks for a container in the
    /// image the agent is configured with, and `Some(image)` asks for that image.
    /// The agent decides: an image its allowlist does not name is refused there.
    pub container: Option<&'a str>,
    /// The secrets the job declared it needs, as JSON. A declaration, never a value.
    pub secrets_json: &'a str,
}

/// One enrolled machine, as the fleet view shows it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachineRow {
    /// The machine identifier.
    pub id: String,
    /// The name the machine was enrolled under.
    pub name: String,
    /// The status name.
    pub status: String,
    /// The host name.
    pub hostname: String,
    /// The operating system family.
    pub os: String,
    /// The CPU architecture.
    pub arch: String,
    /// The binary integrity hash recorded on the first heartbeat, or empty
    /// when none is recorded yet.
    pub integrity_hash: String,
    /// When the hub last heard from the machine, in Unix seconds, or `None`
    /// when it has never connected.
    pub last_seen: Option<i64>,
}

/// The subtask a job carries, when it carries one.
///
/// The job is the subtask's process. The identifier is what the agent copies into a secret
/// request, so the lease names the subtask that asked; the depth and budget are the subtask's own
/// caps, sent for the agent's bound and for the audit row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubtaskLink {
    /// The subtask identifier.
    pub id: String,
    /// The subtask's depth, zero for work a person asked for.
    pub depth: i64,
    /// The subtask's model budget in millionths of a dollar, zero for no ceiling.
    pub budget_micros: i64,
}

/// A job that the hub has queued for a machine.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueuedJob {
    /// The job identifier.
    pub id: String,
    /// The subtask this job is the process of, when it is one.
    pub subtask: Option<SubtaskLink>,
    /// The argument vector.
    pub argv: Vec<String>,
    /// The working directory.
    pub cwd: String,
    /// The risk class name.
    pub risk_class: String,
    /// The network policy name.
    pub network_policy: String,
    /// The container request: `None`, `Some("")` for the agent's default image,
    /// or `Some(image)`.
    pub container: Option<String>,
    /// The term that queued the job, when a hub queued it.
    pub epoch: Option<i64>,
    /// The secrets the job declared it needs, as the declaration and never a value.
    pub secrets: Vec<JobSecret>,
}

/// One secret that a job declared it needs.
///
/// The store keeps its own copy of the shape rather than borrowing the protocol's, because the
/// store does not depend on the protocol: the row is older than any one wire format, and a
/// change to a message must not rewrite a database.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobSecret {
    /// The `secret://` reference, or an empty string when the job names only a purpose.
    pub reference: String,
    /// How the value is handed to the child: `stdin` or `file`.
    pub scope: String,
    /// The variable the child reads the file path from, for a `file` scope.
    pub field: String,
    /// Why the job needs it, in one line.
    pub purpose: String,
}

/// Returns the oldest queued job for a machine.
///
/// The order is `created_at` and then the identifier, and `created_at` is whole
/// seconds: two jobs queued in the same second are equally old and the tie is
/// broken by an identifier that is random. That is not first-in-first-out within
/// a second, and nothing in the product needs it to be — but a caller that does
/// need an order has to say so with a sequence column, because this one cannot
/// be read out of the row.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn next_queued(pool: &AnyPool, machine_id: &str) -> Result<Option<QueuedJob>> {
    let row = sqlx::query(
        "SELECT id, argv_json, cwd, risk_class, network_policy, container, container_image, \
         epoch, secrets_json, subtask_id, subtask_depth, subtask_budget_micros FROM jobs \
         WHERE machine_id = $1 AND status = 'queued' ORDER BY created_at, id LIMIT 1",
    )
    .bind(machine_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let argv_json: String = row.try_get("argv_json")?;
    let argv: Vec<String> = serde_json::from_str(&argv_json)
        .map_err(|e| AerieError::Storage(format!("job argv: {e}")))?;
    let container: i64 = row.try_get("container")?;
    let subtask: Option<String> = row.try_get("subtask_id")?;
    let subtask_depth: Option<i64> = row.try_get("subtask_depth")?;
    let subtask_budget: Option<i64> = row.try_get("subtask_budget_micros")?;
    Ok(Some(QueuedJob {
        id: row.try_get("id")?,
        subtask: subtask.map(|id| SubtaskLink {
            id,
            depth: subtask_depth.unwrap_or(0),
            budget_micros: subtask_budget.unwrap_or(0),
        }),
        argv,
        cwd: row.try_get("cwd")?,
        risk_class: row.try_get("risk_class")?,
        network_policy: row.try_get("network_policy")?,
        // A request without an image is the agent's default image, which is the
        // empty string on the wire of this struct.
        container: (container == 1)
            .then(|| row.try_get::<Option<String>, _>("container_image"))
            .transpose()?
            .map(|image| image.unwrap_or_default()),
        epoch: row.try_get("epoch")?,
        secrets: serde_json::from_str::<Vec<JobSecret>>(
            row.try_get::<Option<String>, _>("secrets_json")?
                .as_deref()
                .unwrap_or("[]"),
        )
        .map_err(|e| AerieError::Invalid(format!("the job's secrets: {e}")))?,
    }))
}

/// Returns the approval identifier of one job, when the job has one.
///
/// A job that needed an approval when it was queued keeps the identifier of
/// the row that was spent for it. A job that needed none has no value.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the job does not exist, and
/// [`AerieError::Storage`] when the query fails.
pub async fn approval_id(pool: &AnyPool, job_id: &str) -> Result<Option<String>> {
    let row = sqlx::query("SELECT approval_id FROM jobs WHERE id = $1")
        .bind(job_id)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Err(AerieError::NotFound(format!("job {job_id}")));
    };
    Ok(row.try_get("approval_id")?)
}

/// Asks the listener to cancel a job.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the job does not exist.
pub async fn request_cancel(pool: &AnyPool, job_id: &str) -> Result<()> {
    request_cancel_with_reason(pool, job_id, CancelReason::Owner).await
}

/// Asks the listener to cancel a job, and records why.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the job does not exist, and
/// [`AerieError::Invalid`] when the job is not queued or running.
pub async fn request_cancel_with_reason(
    pool: &AnyPool,
    job_id: &str,
    reason: CancelReason,
) -> Result<()> {
    // A job that has not started ends here. There is no process to stop, and a
    // request flag alone would leave it in the queue for the dispatcher to pick up
    // when the machine came back — so a caller that was told "cancelled" would see
    // the work run later anyway.
    let queued = sqlx::query(
        "UPDATE jobs SET cancel_requested = 1, cancel_reason = $1 \
         WHERE id = $2 AND status = 'queued'",
    )
    .bind(reason.as_str())
    .bind(job_id)
    .execute(pool)
    .await?;
    if queued.rows_affected() == 1 {
        set_failure_reason(pool, job_id, "the job was cancelled before it started").await?;
        finish_job(pool, job_id, JobStatus::Cancelled, None, None).await?;
        return Ok(());
    }

    let result = sqlx::query(
        "UPDATE jobs SET cancel_requested = 1, cancel_reason = $1 \
         WHERE id = $2 AND status = 'running'",
    )
    .bind(reason.as_str())
    .bind(job_id)
    .execute(pool)
    .await?;
    if result.rows_affected() != 1 {
        let (status, _) = job_status(pool, job_id).await?;
        return Err(AerieError::Invalid(format!(
            "the job is {status}, so it cannot be cancelled"
        )));
    }
    Ok(())
}

/// Returns the jobs of a machine that have a pending cancel.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn pending_cancels(pool: &AnyPool, machine_id: &str) -> Result<Vec<String>> {
    let rows = sqlx::query(
        "SELECT id FROM jobs WHERE machine_id = $1 AND cancel_requested = 1 \
         AND status IN ('queued', 'running')",
    )
    .bind(machine_id)
    .fetch_all(pool)
    .await?;
    let mut ids = Vec::with_capacity(rows.len());
    for row in rows {
        ids.push(row.try_get("id")?);
    }
    Ok(ids)
}

/// Returns the jobs of a machine that have a pending cancel, with the reason.
///
/// A pending flag without a stored reason reads as [`CancelReason::Owner`]. An
/// old row predates the column, and an owner cancel only kills, so the default
/// never freezes a machine.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails, and
/// [`AerieError::Integrity`] for a stored reason that the schema does not
/// allow.
pub async fn pending_cancel_reasons(
    pool: &AnyPool,
    machine_id: &str,
) -> Result<Vec<(String, CancelReason)>> {
    let rows = sqlx::query(
        "SELECT id, cancel_reason FROM jobs WHERE machine_id = $1 AND cancel_requested = 1 \
         AND status IN ('queued', 'running')",
    )
    .bind(machine_id)
    .fetch_all(pool)
    .await?;
    let mut cancels = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row.try_get("id")?;
        let stored: Option<String> = row.try_get("cancel_reason")?;
        let reason = match stored {
            Some(stored) => CancelReason::from_stored(&stored)?,
            None => CancelReason::Owner,
        };
        cancels.push((id, reason));
    }
    Ok(cancels)
}

/// Clears the cancel flag and its reason, so one request sends one cancel.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn clear_cancel(pool: &AnyPool, job_id: &str) -> Result<()> {
    sqlx::query("UPDATE jobs SET cancel_requested = 0, cancel_reason = NULL WHERE id = $1")
        .bind(job_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Returns the sequence numbers that are missing from a job's output.
///
/// The check runs at the end of a job, not on arrival: the two streams of a job
/// number their chunks separately and reach the hub in whichever order their
/// reads finish. The set per stream is what matters, not the arrival order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn missing_seqs(pool: &AnyPool, job_id: &str, stream: Stream) -> Result<Vec<i64>> {
    let rows =
        sqlx::query("SELECT seq FROM job_outputs WHERE job_id = $1 AND stream = $2 ORDER BY seq")
            .bind(job_id)
            .bind(stream.as_str())
            .fetch_all(pool)
            .await?;
    let mut seen = Vec::with_capacity(rows.len());
    for row in rows {
        seen.push(row.try_get::<i64, _>("seq")?);
    }
    let Some(highest) = seen.last().copied() else {
        return Ok(Vec::new());
    };
    if highest < 0 {
        return Ok(Vec::new());
    }
    let mut missing = Vec::new();
    let mut expected = 0i64;
    for seq in seen {
        while expected < seq {
            missing.push(expected);
            expected += 1;
        }
        expected = seq + 1;
    }
    Ok(missing)
}

/// Returns true when a job is already marked incomplete.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn output_gap(pool: &AnyPool, job_id: &str) -> Result<bool> {
    let gap: Option<i64> = sqlx::query_scalar("SELECT output_gap FROM jobs WHERE id = $1")
        .bind(job_id)
        .fetch_optional(pool)
        .await?;
    Ok(gap.unwrap_or(0) != 0)
}

/// Records that a job's output is incomplete.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn mark_output_gap(pool: &AnyPool, job_id: &str) -> Result<()> {
    sqlx::query("UPDATE jobs SET output_gap = 1 WHERE id = $1")
        .bind(job_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Returns the status and the exit code of a job.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the job does not exist.
pub async fn job_status(pool: &AnyPool, job_id: &str) -> Result<(String, Option<i32>)> {
    let row = sqlx::query("SELECT status, exit_code FROM jobs WHERE id = $1")
        .bind(job_id)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Err(AerieError::NotFound(format!("job {job_id}")));
    };
    Ok((row.try_get("status")?, row.try_get("exit_code")?))
}

/// Refuses a job that another machine owns.
///
/// The hub dispatches a job to one machine and the agent answers for it. A
/// message that names a job of a different machine must not write output or
/// settle the job, even though both halves are authenticated.
pub async fn require_owner(pool: &AnyPool, job_id: &str, machine_id: &str) -> Result<()> {
    let owner: Option<String> = sqlx::query_scalar("SELECT machine_id FROM jobs WHERE id = $1")
        .bind(job_id)
        .fetch_optional(pool)
        .await?;
    let Some(owner) = owner else {
        return Err(AerieError::NotFound(format!("job {job_id}")));
    };
    if owner != machine_id {
        return Err(AerieError::Invalid(format!(
            "job {job_id} belongs to machine {owner}, not {machine_id}"
        )));
    }
    Ok(())
}

/// Records why a machine ended a job as it did.
///
/// The reason comes from the agent and is one short line. A job that exited on its
/// own has none; a job that the agent refused has one, so a reader can tell a
/// refusal from a failure without opening that machine's log.
///
/// # Errors
///
/// Returns a storage error when the update fails, and [`AerieError::NotFound`] for
/// an unknown job.
pub async fn set_failure_reason(pool: &AnyPool, job_id: &str, reason: &str) -> Result<()> {
    // One line, bounded, because this text reaches an audit row and a terminal.
    let line = reason.lines().next().unwrap_or_default();
    let text: String = line.chars().take(500).collect();
    let changed = sqlx::query("UPDATE jobs SET failure_reason = $1 WHERE id = $2")
        .bind(&text)
        .bind(job_id)
        .execute(pool)
        .await?
        .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(format!("job {job_id}")));
    }
    Ok(())
}

/// Returns the reason that a machine gave for ending a job, when it gave one.
///
/// # Errors
///
/// Returns a storage error when the read fails.
pub async fn failure_reason(pool: &AnyPool, job_id: &str) -> Result<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT failure_reason FROM jobs WHERE id = $1")
            .bind(job_id)
            .fetch_optional(pool)
            .await?
            .flatten(),
    )
}

/// Settles every running job of one machine as cancelled.
///
/// A machine that has been revoked will not report an exit, so a job it was
/// running would stay `running` for ever and a task would wait for it. The hub
/// owns the row, so it settles the row and says why.
///
/// Returns the identifiers that were settled.
///
/// # Errors
///
/// Returns a storage error when the read or a write fails.
pub async fn settle_machine_jobs(
    pool: &AnyPool,
    machine_id: &str,
    reason: &str,
) -> Result<Vec<String>> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM jobs WHERE machine_id = $1 AND status = 'running' ORDER BY created_at",
    )
    .bind(machine_id)
    .fetch_all(pool)
    .await?;
    for id in &ids {
        set_failure_reason(pool, id, reason).await?;
        finish_job(pool, id, JobStatus::Cancelled, None, None).await?;
    }
    Ok(ids)
}

/// Returns true when a job status is final.
#[must_use]
pub fn is_terminal(status: &str) -> bool {
    matches!(status, "exited" | "failed" | "cancelled" | "denied")
}

/// Records that a machine is alive.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn touch_machine(pool: &AnyPool, machine_id: &aerie_core::MachineId) -> Result<()> {
    sqlx::query(
        "UPDATE machines SET last_seen = $1, status = 'active' \
         WHERE id = $2 AND status IN ('pending', 'active')",
    )
    .bind(now_unix())
    .bind(machine_id.to_string())
    .execute(pool)
    .await?;
    Ok(())
}

/// Marks one job as a container that runs with the machine's own network.
///
/// It is a column of its own because `network_policy` is checked against three words that a container
/// cannot use, and SQLite cannot widen a CHECK constraint. The flag and the policy are set together by
/// the route that queues the job, so they cannot disagree.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn set_network_egress(pool: &AnyPool, job_id: &str) -> Result<()> {
    sqlx::query("UPDATE jobs SET network_egress = 1 WHERE id = $1")
        .bind(job_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Says whether one job runs with the machine's own network.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn network_egress(pool: &AnyPool, job_id: &str) -> Result<bool> {
    let flagged: Option<i64> = sqlx::query_scalar("SELECT network_egress FROM jobs WHERE id = $1")
        .bind(job_id)
        .fetch_optional(pool)
        .await?;
    Ok(flagged.unwrap_or(0) != 0)
}

/// Lists the machines, newest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list_machines(pool: &AnyPool) -> Result<Vec<MachineRow>> {
    let rows = sqlx::query(
        "SELECT id, name, status, hostname, os, arch, \
         COALESCE(integrity_hash, '') AS integrity_hash, last_seen \
         FROM machines ORDER BY created_at DESC, id DESC",
    )
    .fetch_all(pool)
    .await?;
    let mut machines = Vec::with_capacity(rows.len());
    for row in rows {
        machines.push(MachineRow {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            status: row.try_get("status")?,
            hostname: row.try_get("hostname")?,
            os: row.try_get("os")?,
            arch: row.try_get("arch")?,
            integrity_hash: row.try_get("integrity_hash")?,
            last_seen: row.try_get("last_seen")?,
        });
    }
    Ok(machines)
}

/// Returns the status of a machine.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the machine is not enrolled.
pub async fn machine_status(pool: &AnyPool, machine_id: &str) -> Result<String> {
    let row = sqlx::query("SELECT status FROM machines WHERE id = $1")
        .bind(machine_id)
        .fetch_optional(pool)
        .await?;
    match row {
        Some(row) => Ok(row.try_get("status")?),
        None => Err(AerieError::NotFound(format!("machine {machine_id}"))),
    }
}

/// Sets the status of a machine, and returns the status it had.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the machine is not enrolled, and
/// [`AerieError::Invalid`] for a status that the schema does not allow.
pub async fn set_machine_status(pool: &AnyPool, machine_id: &str, status: &str) -> Result<String> {
    if !matches!(status, "pending" | "active" | "quarantined" | "revoked") {
        return Err(AerieError::Invalid(format!(
            "`{status}` is not a machine status"
        )));
    }
    let previous = machine_status(pool, machine_id).await?;
    sqlx::query("UPDATE machines SET status = $1 WHERE id = $2")
        .bind(status)
        .bind(machine_id)
        .execute(pool)
        .await?;
    Ok(previous)
}

/// Returns the recorded binary integrity hash of a machine.
///
/// An empty value means that no hash is recorded yet.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the machine is not enrolled.
pub async fn machine_integrity(pool: &AnyPool, machine_id: &str) -> Result<String> {
    let row = sqlx::query(
        "SELECT COALESCE(integrity_hash, '') AS integrity_hash FROM machines WHERE id = $1",
    )
    .bind(machine_id)
    .fetch_optional(pool)
    .await?;
    match row {
        Some(row) => Ok(row.try_get("integrity_hash")?),
        None => Err(AerieError::NotFound(format!("machine {machine_id}"))),
    }
}

/// Records the binary integrity hash of a machine, when none is recorded yet.
///
/// The first hash wins. A later heartbeat cannot replace it, because a changed
/// hash is the signal that the binary changed.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn record_integrity(pool: &AnyPool, machine_id: &str, hash: &str) -> Result<()> {
    sqlx::query(
        "UPDATE machines SET integrity_hash = $1 \
         WHERE id = $2 AND (integrity_hash IS NULL OR integrity_hash = '')",
    )
    .bind(hash)
    .bind(machine_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Records the local machine, when it is not known yet.
///
/// The hub enrols a machine and writes the row. The agent calls this before its
/// first local job, so a manual run works without a hub and the foreign key on
/// `jobs.machine_id` still holds.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the insert fails.
pub async fn ensure_local_machine(pool: &AnyPool, machine_id: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO machines (id, name, hostname, os, arch, agent_version, status, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, 'active', $7) ON CONFLICT (id) DO NOTHING",
    )
    .bind(machine_id)
    .bind(machine_id)
    .bind(local_hostname())
    .bind(std::env::consts::OS)
    .bind(std::env::consts::ARCH)
    .bind(env!("CARGO_PKG_VERSION"))
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

fn local_hostname() -> String {
    aerie_core::host::host_name_or_unknown()
}

/// Records a job and returns its identifier.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the insert fails.
pub async fn create_job(pool: &AnyPool, job: &NewJob<'_>, job_id: &str) -> Result<()> {
    create_job_epoch(
        pool,
        job,
        job_id,
        crate::term::current().map(|term| term.epoch),
    )
    .await
}

/// Records a job under a named term, or under none.
///
/// The term is a parameter so that a test can say which term it means without
/// setting the process slot, which every other test in the binary shares.
async fn create_job_epoch(
    pool: &AnyPool,
    job: &NewJob<'_>,
    job_id: &str,
    epoch: Option<i64>,
) -> Result<()> {
    let argv_json =
        serde_json::to_string(job.argv).map_err(|e| AerieError::Invalid(format!("argv: {e}")))?;
    sqlx::query(
        "INSERT INTO jobs (id, machine_id, conversation_id, kind, argv_json, cwd, env_json, \
         risk_class, network_policy, status, requested_by, created_at, container, \
         container_image, epoch, secrets_json) VALUES ($1, $2, $3, 'exec', $4, $5, $6, $7, $8, \
         'queued', $9, $10, $11, $12, $13, $14) ON CONFLICT (id) DO NOTHING",
    )
    .bind(job_id)
    .bind(job.machine_id)
    .bind(job.conversation_id)
    .bind(argv_json)
    .bind(job.cwd)
    .bind(job.env_json)
    .bind(job.risk_class)
    .bind(job.network_policy)
    .bind(job.requested_by)
    .bind(now_unix())
    .bind(i64::from(job.container.is_some()))
    .bind(job.container.unwrap_or(""))
    .bind(epoch)
    .bind(job.secrets_json)
    .execute(pool)
    .await?;
    Ok(())
}

/// Records a job and its subtask in one row, so the dispatcher cannot see the job first.
///
/// The job is the subtask's process. Writing the link with the job matters: a second write would
/// let a dispatcher tick send `JobStart` before the identifier was there, and the agent would ask
/// for the secret without it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the argv cannot be rendered, and [`AerieError::Storage`]
/// when the insert fails.
pub async fn create_job_with_subtask(
    pool: &AnyPool,
    job: &NewJob<'_>,
    job_id: &str,
    subtask: &SubtaskLink,
) -> Result<()> {
    let argv_json =
        serde_json::to_string(job.argv).map_err(|e| AerieError::Invalid(format!("argv: {e}")))?;
    sqlx::query(
        "INSERT INTO jobs (id, machine_id, conversation_id, kind, argv_json, cwd, env_json, \
         risk_class, network_policy, status, requested_by, created_at, container, \
         container_image, epoch, secrets_json, subtask_id, subtask_depth, subtask_budget_micros) \
         VALUES ($1, $2, $3, 'exec', $4, $5, $6, $7, $8, 'queued', $9, $10, $11, $12, $13, $14, \
         $15, $16, $17) ON CONFLICT (id) DO NOTHING",
    )
    .bind(job_id)
    .bind(job.machine_id)
    .bind(job.conversation_id)
    .bind(argv_json)
    .bind(job.cwd)
    .bind(job.env_json)
    .bind(job.risk_class)
    .bind(job.network_policy)
    .bind(job.requested_by)
    .bind(now_unix())
    .bind(i64::from(job.container.is_some()))
    .bind(job.container.unwrap_or(""))
    .bind(crate::term::current().map(|term| term.epoch))
    .bind(job.secrets_json)
    .bind(&subtask.id)
    .bind(subtask.depth)
    .bind(subtask.budget_micros)
    .execute(pool)
    .await?;
    Ok(())
}

/// Names the subtask a job is the process of.
///
/// The job is created first, because the subtask row must exist before the job can carry its
/// identifier. The depth and budget are the subtask's, and they travel with the job so the agent
/// can refuse an impossible one and the audit can name it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a blank subtask identifier, [`AerieError::NotFound`] when
/// the job is not there, and [`AerieError::Storage`] when the write fails.
pub async fn attach_subtask(
    pool: &AnyPool,
    job_id: &str,
    subtask_id: &str,
    depth: i64,
    budget_micros: i64,
) -> Result<()> {
    if subtask_id.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a job that carries a subtask names it".to_owned(),
        ));
    }
    let changed = sqlx::query(
        "UPDATE jobs SET subtask_id = $2, subtask_depth = $3, subtask_budget_micros = $4 \
         WHERE id = $1",
    )
    .bind(job_id)
    .bind(subtask_id)
    .bind(depth)
    .bind(budget_micros)
    .execute(pool)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(AerieError::NotFound(format!("the job {job_id}")));
    }
    Ok(())
}

/// Returns the subtask that a job carries, or `None` for an ordinary job.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the job does not exist, and
/// [`AerieError::Storage`] when the read fails.
pub async fn subtask_of(pool: &AnyPool, job_id: &str) -> Result<Option<String>> {
    let row = sqlx::query("SELECT subtask_id FROM jobs WHERE id = $1")
        .bind(job_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("the job {job_id}")))?;
    let subtask: Option<String> = row.try_get("subtask_id")?;
    Ok(subtask)
}

/// Sets a job to running.
///
/// The writer names no hub, which is what an agent records for its own local run.
/// A hub that dispatches a job names itself with [`mark_running_by`].
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the job does not exist.
pub async fn mark_running(pool: &AnyPool, job_id: &str) -> Result<()> {
    mark_running_by(pool, job_id, None).await
}

/// Sets a job to running under the hub that dispatched it.
///
/// `served_by` is the lease holder's identifier. A takeover settles the running
/// rows that name another holder, so the column is how a hub knows which work it
/// inherits and which work it must end.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the job does not exist.
pub async fn mark_running_by(pool: &AnyPool, job_id: &str, served_by: Option<&str>) -> Result<()> {
    let result = sqlx::query(
        "UPDATE jobs SET status = 'running', started_at = $1, served_by = $2 \
         WHERE id = $3 AND status = 'queued'",
    )
    .bind(now_unix())
    .bind(served_by)
    .bind(job_id)
    .execute(pool)
    .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("queued job {job_id}")));
    }
    Ok(())
}

/// Counts the jobs one hub is running.
///
/// A drain waits for this number to reach zero before it closes its sessions, and
/// the status page shows it beside the term.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the read fails.
pub async fn held_by(pool: &AnyPool, holder: &str) -> Result<i64> {
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE status = 'running' AND served_by = $1")
            .bind(holder)
            .fetch_one(pool)
            .await?;
    Ok(count)
}

/// Settles every running job that a named hub does not hold.
///
/// A hub that takes the term is the only hub that serves, so a row still marked
/// `running` under another holder is work whose hub is gone. Without this the row
/// stays `running` for ever and a task that waits for it never returns. The rows
/// are cancelled with the reason, and an exit that arrives later is dropped as a
/// second exit for a finished job.
///
/// `holder` is the hub that now serves. A row that names no hub is also settled,
/// because the serving hub is the only writer that can still own it.
///
/// Returns the identifiers that were settled.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the read or a write fails.
pub async fn settle_orphans(pool: &AnyPool, holder: &str, reason: &str) -> Result<Vec<String>> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM jobs WHERE status = 'running' \
         AND (served_by IS NULL OR served_by <> $1) ORDER BY created_at",
    )
    .bind(holder)
    .fetch_all(pool)
    .await?;
    for id in &ids {
        set_failure_reason(pool, id, reason).await?;
        finish_job(pool, id, JobStatus::Cancelled, None, None).await?;
    }
    Ok(ids)
}

/// Appends one output chunk.
///
/// `seq` must be the next value for the stream. A gap is refused, because a gap
/// means a lost chunk and the reader cannot tell where it went.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a bad sequence number and
/// [`AerieError::Storage`] when the write fails.
pub async fn append_output(
    pool: &AnyPool,
    spill_root: &Path,
    job_id: &str,
    seq: i64,
    stream: Stream,
    bytes: &[u8],
) -> Result<()> {
    let previous: Option<i64> =
        sqlx::query_scalar("SELECT MAX(seq) FROM job_outputs WHERE job_id = $1 AND stream = $2")
            .bind(job_id)
            .bind(stream.as_str())
            .fetch_one(pool)
            .await?;
    let expected = previous.map_or(0, |value| value + 1);
    if seq != expected {
        return Err(AerieError::Invalid(format!(
            "sequence {seq} is not the next value {expected} for {}",
            stream.as_str()
        )));
    }

    let inline_total: i64 = sqlx::query_scalar(
        // The cast is not decoration: PostgreSQL's `sum` over a `BIGINT` returns
        // `numeric`, which the shared layer cannot decode, so the total is cast
        // back to the type the reader expects. SQLite accepts the same cast.
        "SELECT CAST(COALESCE(SUM(data_len), 0) AS BIGINT) \
         FROM job_outputs WHERE job_id = $1 AND stream = $2",
    )
    .bind(job_id)
    .bind(stream.as_str())
    .fetch_one(pool)
    .await?;

    let chunk_hash = sha256_hex(bytes);
    let inline_limit = i64::try_from(INLINE_LIMIT).unwrap_or(i64::MAX);

    // A chunk never splits across the boundary. One logical chunk is one row,
    // so a sequence number identifies exactly one chunk. A chunk that would
    // straddle the limit spills whole.
    let room = inline_limit.saturating_sub(inline_total);
    if i64::try_from(bytes.len()).unwrap_or(i64::MAX) <= room {
        insert_row(
            pool,
            ChunkRow {
                job_id,
                seq,
                stream,
                data: bytes,
                spill_path: None,
                spill_offset: None,
                chunk_sha256: &chunk_hash,
            },
        )
        .await?;
        return Ok(());
    }

    let (path, offset) = spill_append(pool, spill_root, job_id, stream, bytes).await?;
    insert_row(
        pool,
        ChunkRow {
            job_id,
            seq,
            stream,
            data: &[],
            spill_path: Some(&path.to_string_lossy()),
            spill_offset: Some(offset),
            chunk_sha256: &chunk_hash,
        },
    )
    .await?;
    Ok(())
}

/// One row of the output table.
struct ChunkRow<'a> {
    job_id: &'a str,
    seq: i64,
    stream: Stream,
    data: &'a [u8],
    spill_path: Option<&'a str>,
    spill_offset: Option<u64>,
    chunk_sha256: &'a str,
}

async fn insert_row(pool: &AnyPool, row: ChunkRow<'_>) -> Result<()> {
    let ChunkRow {
        job_id,
        seq,
        stream,
        data,
        spill_path,
        spill_offset,
        chunk_sha256,
    } = row;
    let text = String::from_utf8_lossy(data).into_owned();
    sqlx::query(
        "INSERT INTO job_outputs (job_id, seq, stream, data, data_len, spill_path, spill_offset, \
         chunk_sha256, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(job_id)
    .bind(seq)
    .bind(stream.as_str())
    .bind(&text)
    .bind(i64::try_from(data.len()).unwrap_or(i64::MAX))
    .bind(spill_path)
    .bind(spill_offset.map(|offset| i64::try_from(offset).unwrap_or(i64::MAX)))
    .bind(chunk_sha256)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Appends bytes to a per-job file and returns the path and the offset.
async fn spill_append(
    pool: &AnyPool,
    spill_root: &Path,
    job_id: &str,
    stream: Stream,
    bytes: &[u8],
) -> Result<(PathBuf, u64)> {
    let dir = spill_root.join(job_id);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| AerieError::Storage(format!("create spill directory: {e}")))?;
    let path = dir.join(format!("{}.log", stream.as_str()));

    let existing = match tokio::fs::metadata(&path).await {
        Ok(meta) => meta.len(),
        Err(_) => 0,
    };
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .await
        .map_err(|e| AerieError::Storage(format!("open spill file: {e}")))?;
    tokio::io::AsyncWriteExt::write_all(&mut file, bytes)
        .await
        .map_err(|e| AerieError::Storage(format!("write spill file: {e}")))?;
    // `write_all` hands the bytes to the file's own buffer, and that buffer is written out when the
    // handle is dropped — which is a race, not a guarantee. Everything after this call reads the
    // file by path: the `offset` below is what the row records, and the next append computes its
    // own offset from the file's length. A chunk that has not landed yet produces a row whose
    // offset points into the middle of another chunk, so the flush is part of the write and not an
    // optimisation. It is a flush and not an `fsync`: this claims the bytes are visible to the next
    // reader, not that they survive a power cut.
    tokio::io::AsyncWriteExt::flush(&mut file)
        .await
        .map_err(|e| AerieError::Storage(format!("flush spill file: {e}")))?;

    let length = u64::try_from(bytes.len()).unwrap_or(0);
    let total = existing + length;
    let mut offset = existing;
    if total > SPILL_CAP {
        // The file is a ring buffer: what is past the cap is trimmed from the front, so every
        // recorded position moves back by the same amount. The offset is asserted against the file
        // it names (`a_spilled_chunk_is_readable_the_moment_the_append_returns`), because a row that
        // points at somebody else's bytes is worse than a row that says it does not know.
        let removed = total - SPILL_CAP;
        trim_to_cap(&path, SPILL_CAP).await?;
        shift_offsets(pool, job_id, stream, removed).await?;
        offset = SPILL_CAP.saturating_sub(length);
    }
    Ok((path, offset))
}

/// Moves the recorded start of every spilled chunk back by the bytes a trim removed.
///
/// A chunk that was entirely inside the removed region loses its offset: its bytes are gone, and the
/// honest answer to "where are they" is nowhere. This runs on the trim path only, which happens at
/// most once per chunk past [`SPILL_CAP`].
async fn shift_offsets(pool: &AnyPool, job_id: &str, stream: Stream, removed: u64) -> Result<()> {
    let removed = i64::try_from(removed).unwrap_or(i64::MAX);
    sqlx::query(
        "UPDATE job_outputs SET spill_offset = \
         CASE WHEN spill_offset - $1 >= 0 THEN spill_offset - $1 ELSE NULL END \
         WHERE job_id = $2 AND stream = $3 AND spill_offset IS NOT NULL",
    )
    .bind(removed)
    .bind(job_id)
    .bind(stream.as_str())
    .execute(pool)
    .await?;
    Ok(())
}

/// Keeps the newest `cap` bytes of a file.
async fn trim_to_cap(path: &Path, cap: u64) -> Result<()> {
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|e| AerieError::Storage(format!("read spill file: {e}")))?;
    let len = bytes.len();
    let cap_usize = usize::try_from(cap).unwrap_or(usize::MAX);
    if len <= cap_usize {
        return Ok(());
    }
    let keep = &bytes[len - cap_usize..];
    let temporary = path.with_extension("trim");
    // Written and flushed before the rename, for the same reason the append is: a rename of a file
    // whose bytes are still in a buffer publishes the name before the content.
    let mut file = tokio::fs::File::create(&temporary)
        .await
        .map_err(|e| AerieError::Storage(format!("create trimmed spill: {e}")))?;
    tokio::io::AsyncWriteExt::write_all(&mut file, keep)
        .await
        .map_err(|e| AerieError::Storage(format!("write trimmed spill: {e}")))?;
    tokio::io::AsyncWriteExt::flush(&mut file)
        .await
        .map_err(|e| AerieError::Storage(format!("flush trimmed spill: {e}")))?;
    drop(file);
    tokio::fs::rename(&temporary, path)
        .await
        .map_err(|e| AerieError::Storage(format!("replace spill file: {e}")))?;
    Ok(())
}

/// Returns the newest bytes of one stream.
///
/// Reads the spilled part first, because it holds the newest bytes, then tops up
/// from the inline rows.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a read fails.
pub async fn read_tail(
    pool: &AnyPool,
    job_id: &str,
    stream: Stream,
    max_bytes: usize,
) -> Result<String> {
    let spill: Option<String> = sqlx::query_scalar(
        "SELECT spill_path FROM job_outputs WHERE job_id = $1 AND stream = $2 \
         AND spill_path IS NOT NULL ORDER BY seq DESC LIMIT 1",
    )
    .bind(job_id)
    .bind(stream.as_str())
    .fetch_optional(pool)
    .await?
    .flatten();

    let mut out: Vec<u8> = Vec::new();
    if let Some(path) = spill
        && let Ok(bytes) = tokio::fs::read(&path).await
    {
        let take = bytes.len().min(max_bytes);
        out.extend_from_slice(&bytes[bytes.len() - take..]);
    }
    if out.len() < max_bytes {
        let rows = sqlx::query(
            "SELECT data FROM job_outputs WHERE job_id = $1 AND stream = $2 AND data_len > 0 \
             ORDER BY seq ASC",
        )
        .bind(job_id)
        .bind(stream.as_str())
        .fetch_all(pool)
        .await?;
        let mut inline: Vec<u8> = Vec::new();
        for row in rows {
            inline.extend_from_slice(row.try_get::<String, _>("data")?.as_bytes());
        }
        // The inline part is older than the spilled part.
        let room = max_bytes.saturating_sub(out.len());
        let take = inline.len().min(room);
        let mut combined = inline[..take].to_vec();
        combined.extend_from_slice(&out);
        out = combined;
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Ends a job and writes the summary.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn finish_job(
    pool: &AnyPool,
    job_id: &str,
    status: JobStatus,
    exit_code: Option<i32>,
    signal: Option<i32>,
) -> Result<()> {
    sqlx::query(
        "UPDATE jobs SET status = $1, exit_code = $2, signal = $3, finished_at = $4 WHERE id = $5",
    )
    .bind(status.as_str())
    .bind(exit_code)
    .bind(signal)
    .bind(now_unix())
    .bind(job_id)
    .execute(pool)
    .await?;

    let rows = sqlx::query(
        "SELECT stream, chunk_sha256 FROM job_outputs WHERE job_id = $1 ORDER BY stream, seq",
    )
    .bind(job_id)
    .fetch_all(pool)
    .await?;

    let mut chain = aerie_core::hash::genesis_hash();
    let mut stdout_bytes = 0i64;
    let mut stderr_bytes = 0i64;
    for row in &rows {
        let stream: String = row.try_get("stream")?;
        let chunk: String = row.try_get("chunk_sha256")?;
        chain = sha256_hex(format!("{chain}{chunk}").as_bytes());
        let len: i64 = sqlx::query_scalar(
            "SELECT data_len FROM job_outputs WHERE job_id = $1 AND stream = $2 AND chunk_sha256 = $3",
        )
        .bind(job_id)
        .bind(&stream)
        .bind(&chunk)
        .fetch_optional(pool)
        .await?
        .unwrap_or(0);
        if stream == Stream::Stdout.as_str() {
            stdout_bytes += len;
        } else {
            stderr_bytes += len;
        }
    }
    let spilled: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_outputs WHERE job_id = $1 AND spill_path IS NOT NULL",
    )
    .bind(job_id)
    .fetch_one(pool)
    .await?;

    sqlx::query(
        "INSERT INTO job_summaries (job_id, output_chain_sha256, stdout_bytes, stderr_bytes, \
         spilled, truncated, created_at) VALUES ($1, $2, $3, $4, $5, 0, $6) \
         ON CONFLICT (job_id) DO UPDATE SET output_chain_sha256 = excluded.output_chain_sha256, \
         stdout_bytes = excluded.stdout_bytes, stderr_bytes = excluded.stderr_bytes, \
         spilled = excluded.spilled",
    )
    .bind(job_id)
    .bind(&chain)
    .bind(stdout_bytes)
    .bind(stderr_bytes)
    .bind(spilled)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Hashes a file with a streaming reader.
///
/// Kept here so the spill path and the file tools use one implementation.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the read fails.
pub async fn file_sha256(path: &Path) -> Result<String> {
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|e| AerieError::Storage(format!("read {}: {e}", path.display())))?;
    Ok(hex_encode(&sha256(&bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn store_with_machine() -> (Store, tempfile::TempDir, String) {
        let store = Store::open_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let machine_id = "machine-1";
        sqlx::query(
            "INSERT INTO machines (id, name, hostname, os, arch, agent_version, status, created_at) \
             VALUES ($1, 'm', 'h', 'linux', 'x86_64', '0', 'active', 0)",
        )
        .bind(machine_id)
        .execute(store.pool())
        .await
        .unwrap();
        (store, dir, machine_id.to_owned())
    }

    fn argv() -> Vec<String> {
        vec!["uname".to_owned(), "-a".to_owned()]
    }

    #[tokio::test]
    async fn a_job_queued_by_a_hub_names_its_term() {
        let (store, _dir, machine) = store_with_machine().await;
        // The term is named here rather than set in the process slot, because the
        // slot is shared with every other test in the binary and one clearing it
        // between the set and the insert is exactly the race that made row 134.
        let stamped = new_job_epoch(store.pool(), &machine, Some(5)).await;
        let plain = new_job_epoch(store.pool(), &machine, None).await;

        // Two jobs queued in the same second are equally old, and `next_queued`
        // breaks that tie by identifier, so the columns are read per job rather
        // than through the queue order.
        for (id, want) in [(&stamped, Some(5_i64)), (&plain, None)] {
            let epoch: Option<i64> = sqlx::query_scalar("SELECT epoch FROM jobs WHERE id = $1")
                .bind(id)
                .fetch_one(store.pool())
                .await
                .unwrap();
            assert_eq!(epoch, want, "job {id} carries the wrong term");
        }

        // And the queue hands the term to the dispatcher, which is what makes a
        // cross-term dispatch visible.
        sqlx::query("UPDATE jobs SET status = 'running' WHERE id = $1")
            .bind(&plain)
            .execute(store.pool())
            .await
            .unwrap();
        let queued = next_queued(store.pool(), &machine).await.unwrap().unwrap();
        assert_eq!(queued.id, stamped);
        assert_eq!(queued.epoch, Some(5));
        store.close().await;
    }

    #[tokio::test]
    async fn a_job_carries_the_subtask_it_is_the_process_of() {
        let store = Store::open_memory().await.unwrap();
        insert_machine(&store, "m-1").await;
        let job = new_job(store.pool(), "m-1").await;
        assert_eq!(subtask_of(store.pool(), &job).await.unwrap(), None);
        attach_subtask(store.pool(), &job, "sub-1", 1, 500)
            .await
            .unwrap();
        assert_eq!(
            subtask_of(store.pool(), &job).await.unwrap().as_deref(),
            Some("sub-1")
        );
        let queued = next_queued(store.pool(), "m-1").await.unwrap().unwrap();
        assert_eq!(
            queued.subtask,
            Some(SubtaskLink {
                id: "sub-1".to_owned(),
                depth: 1,
                budget_micros: 500,
            })
        );
        assert!(attach_subtask(store.pool(), &job, " ", 0, 0).await.is_err());
        assert!(
            attach_subtask(store.pool(), "nobody", "sub-1", 0, 0)
                .await
                .is_err()
        );

        // The one-statement form is what the admin channel uses, so a dispatcher can never see
        // the job before its subtask link exists.
        let atomic = uuid::Uuid::new_v4().to_string();
        create_job_with_subtask(
            store.pool(),
            &NewJob {
                machine_id: "m-1",
                conversation_id: None,
                argv: &argv(),
                cwd: "/tmp",
                env_json: "{}",
                risk_class: "R0",
                network_policy: "none",
                requested_by: Some("builder"),
                container: Some(""),
                secrets_json: "[]",
            },
            &atomic,
            &SubtaskLink {
                id: "sub-2".to_owned(),
                depth: 2,
                budget_micros: 7,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            subtask_of(store.pool(), &atomic).await.unwrap().as_deref(),
            Some("sub-2")
        );
        store.close().await;
    }

    async fn insert_machine(store: &Store, id: &str) {
        sqlx::query(
            "INSERT INTO machines (id, name, hostname, os, arch, agent_version, status, created_at) \
             VALUES ($1, 'm', 'h', 'linux', 'x86_64', '0', 'active', 0)",
        )
        .bind(id)
        .execute(store.pool())
        .await
        .unwrap();
    }

    /// Records one job under a named term.
    async fn new_job_epoch(pool: &AnyPool, machine: &str, epoch: Option<i64>) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        create_job_epoch(
            pool,
            &NewJob {
                machine_id: machine,
                conversation_id: None,
                argv: &argv(),
                cwd: "/tmp",
                env_json: "{}",
                risk_class: "R0",
                network_policy: "none",
                requested_by: None,
                container: None,
                secrets_json: "[]",
            },
            &id,
            epoch,
        )
        .await
        .unwrap();
        id
    }

    async fn new_job(pool: &AnyPool, machine: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        create_job(
            pool,
            &NewJob {
                machine_id: machine,
                conversation_id: None,
                argv: &argv(),
                cwd: "/tmp",
                env_json: "{}",
                risk_class: "R0",
                network_policy: "none",
                requested_by: None,
                container: None,
                secrets_json: "[]",
            },
            &id,
        )
        .await
        .unwrap();
        id
    }

    #[tokio::test]
    async fn a_running_job_names_the_hub_that_dispatched_it() {
        let (store, _dir, machine) = store_with_machine().await;
        let mine = new_job(store.pool(), &machine).await;
        let theirs = new_job(store.pool(), &machine).await;
        mark_running_by(store.pool(), &mine, Some("hub-a"))
            .await
            .unwrap();
        mark_running_by(store.pool(), &theirs, Some("hub-b"))
            .await
            .unwrap();

        assert_eq!(held_by(store.pool(), "hub-a").await.unwrap(), 1);
        assert_eq!(held_by(store.pool(), "hub-b").await.unwrap(), 1);
        assert_eq!(
            held_by(store.pool(), "hub-c").await.unwrap(),
            0,
            "a hub that dispatched nothing holds nothing"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_takeover_settles_the_jobs_another_hub_held() {
        // The row that matters: a hub died with a job running, and the row said
        // `running` for ever because nothing recorded which hub held it. The hub
        // that takes the term settles that row and leaves its own alone.
        let (store, _dir, machine) = store_with_machine().await;
        let mine = new_job(store.pool(), &machine).await;
        let abandoned = new_job(store.pool(), &machine).await;
        let unowned = new_job(store.pool(), &machine).await;
        mark_running_by(store.pool(), &mine, Some("hub-b"))
            .await
            .unwrap();
        mark_running_by(store.pool(), &abandoned, Some("hub-a"))
            .await
            .unwrap();
        // A row from before the column existed, or from a writer with no term.
        mark_running(store.pool(), &unowned).await.unwrap();

        let settled = settle_orphans(store.pool(), "hub-b", "the hub that ran it stopped")
            .await
            .unwrap();
        assert_eq!(settled.len(), 2, "{settled:?}");
        assert!(settled.contains(&abandoned));
        assert!(settled.contains(&unowned));

        assert_eq!(job_status(store.pool(), &mine).await.unwrap().0, "running");
        for id in [&abandoned, &unowned] {
            let (status, _) = job_status(store.pool(), id).await.unwrap();
            assert_eq!(status, "cancelled", "job {id}");
            assert_eq!(
                failure_reason(store.pool(), id).await.unwrap().as_deref(),
                Some("the hub that ran it stopped")
            );
        }
        assert_eq!(held_by(store.pool(), "hub-b").await.unwrap(), 1);
        store.close().await;
    }

    #[tokio::test]
    async fn a_machine_status_can_be_set_and_read() {
        let (store, _dir, machine) = store_with_machine().await;
        assert_eq!(
            machine_status(store.pool(), &machine).await.unwrap(),
            "active"
        );
        let previous = set_machine_status(store.pool(), &machine, "quarantined")
            .await
            .unwrap();
        assert_eq!(previous, "active");
        assert_eq!(
            machine_status(store.pool(), &machine).await.unwrap(),
            "quarantined"
        );
        assert!(
            set_machine_status(store.pool(), &machine, "asleep")
                .await
                .is_err()
        );
        assert!(
            machine_status(store.pool(), "no-such-machine")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn an_integrity_hash_is_recorded_once() {
        let (store, _dir, machine) = store_with_machine().await;
        assert_eq!(machine_integrity(store.pool(), &machine).await.unwrap(), "");
        record_integrity(store.pool(), &machine, "aa")
            .await
            .unwrap();
        assert_eq!(
            machine_integrity(store.pool(), &machine).await.unwrap(),
            "aa"
        );
        record_integrity(store.pool(), &machine, "bb")
            .await
            .unwrap();
        assert_eq!(
            machine_integrity(store.pool(), &machine).await.unwrap(),
            "aa"
        );
        assert!(
            machine_integrity(store.pool(), "no-such-machine")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_small_chunk_stays_in_the_row() {
        let (store, dir, machine) = store_with_machine().await;
        let job = new_job(store.pool(), &machine).await;
        append_output(
            store.pool(),
            dir.path(),
            &job,
            0,
            Stream::Stdout,
            b"hello\n",
        )
        .await
        .unwrap();
        let (data, len, spill): (String, i64, Option<String>) =
            sqlx::query_as("SELECT data, data_len, spill_path FROM job_outputs WHERE job_id = $1")
                .bind(&job)
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(data, "hello\n");
        assert_eq!(len, 6);
        assert!(spill.is_none());
        store.close().await;
    }

    #[tokio::test]
    async fn a_spilled_chunk_is_readable_the_moment_the_append_returns() {
        let (store, dir, machine) = store_with_machine().await;
        let job = new_job(store.pool(), &machine).await;
        // Load on the same runtime and on real threads, because the race this looks for is a
        // file-system write that is still in a buffer when the read arrives.
        let noise = spawn_noise(&dir);
        // The row's offset is where a person reconstructing the file from the rows would look, so it
        // is checked against the file itself and not against a running total: an offset that is one
        // chunk out reads somebody else's bytes.
        let mut short = 0;
        let mut misplaced = 0;
        for attempt in 0..400u64 {
            let (short_here, misplaced_here) =
                check_attempt(&store, dir.path(), &job, attempt).await;
            short += short_here;
            misplaced += misplaced_here;
        }
        for thread in noise {
            thread.join().unwrap();
        }
        assert_eq!(
            short, 0,
            "{short} of 400 spilled chunks were not readable at once"
        );
        assert_eq!(
            misplaced, 0,
            "{misplaced} of 400 offsets pointed past the file"
        );
        store.close().await;
    }

    /// Starts the writers whose load keeps the filesystem busy during the check.
    fn spawn_noise(dir: &tempfile::TempDir) -> Vec<std::thread::JoinHandle<()>> {
        let mut noise = Vec::new();
        for index in 0..4 {
            let path = dir.path().join(format!("noise-{index}"));
            noise.push(std::thread::spawn(move || {
                for _ in 0..60 {
                    let _ = std::fs::write(&path, vec![b'n'; 64 * 1024]);
                    let _ = std::fs::read(&path);
                }
            }));
        }
        noise
    }

    /// Appends one chunk and returns how many length and offset checks it failed.
    async fn check_attempt(
        store: &Store,
        dir: &std::path::Path,
        job: &str,
        attempt: u64,
    ) -> (u64, u64) {
        let mut short = 0;
        let mut misplaced = 0;
        let seq = i64::try_from(attempt).unwrap();
        // A byte per attempt, so a recorded offset can be checked by what it points at.
        let chunk = vec![u8::try_from(attempt % 251).unwrap(); INLINE_LIMIT + 10];
        append_output(store.pool(), dir, job, seq, Stream::Stdout, &chunk)
            .await
            .unwrap();
        let path = dir.join(job).join("stdout.log");
        let length = tokio::fs::metadata(&path).await.unwrap().len();
        let written = u64::try_from(INLINE_LIMIT + 10).unwrap() * (attempt + 1);
        // Past the cap the file keeps its newest bytes, so the length stops growing.
        if length != written.min(SPILL_CAP) {
            short += 1;
            eprintln!("attempt {attempt}: {length} of {written}");
        }
        let (offset, previous, recorded_length): (Option<i64>, Option<i64>, i64) = sqlx::query_as(
            "SELECT \
               (SELECT spill_offset FROM job_outputs WHERE job_id = $1 AND seq = $2), \
               (SELECT spill_offset FROM job_outputs WHERE job_id = $1 AND seq = $3), \
               (SELECT CAST(data_len AS BIGINT) FROM job_outputs \
                 WHERE job_id = $1 AND seq = $2)",
        )
        .bind(job)
        .bind(seq)
        .bind(seq - 1)
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(recorded_length, 0, "a spilled chunk holds no inline bytes");
        // Consecutive chunks are one chunk apart, whether or not a trim fell between them: the
        // trim moves both by the same amount. A row that keeps its old position breaks this the
        // moment the file is first trimmed.
        match (offset, previous) {
            (Some(offset), Some(previous))
                if previous + i64::try_from(chunk.len()).unwrap() == offset => {}
            (Some(offset), Some(previous)) => {
                misplaced += 1;
                eprintln!(
                    "attempt {attempt}: chunk at {offset} follows {previous}, not one chunk apart"
                );
            }
            _ => {}
        }
        // The chunk is a distinct byte per attempt, so the offset can be checked by content: a
        // position that is one chunk out reads another chunk's byte.
        let Some(offset) = offset.and_then(|offset| u64::try_from(offset).ok()) else {
            // Only a chunk whose bytes the trim removed has no offset, and that cannot happen
            // for the chunk just written.
            misplaced += 1;
            eprintln!("attempt {attempt}: the newest chunk has no offset");
            return (short, misplaced);
        };
        let ends = offset + u64::try_from(chunk.len()).unwrap();
        if ends != length {
            misplaced += 1;
            eprintln!("attempt {attempt}: the newest chunk ends at {ends}, not {length}");
        }
        let mut file = tokio::fs::File::open(&path).await.unwrap();
        tokio::io::AsyncSeekExt::seek(&mut file, std::io::SeekFrom::Start(offset))
            .await
            .unwrap();
        let mut found = vec![0u8; chunk.len()];
        match tokio::io::AsyncReadExt::read_exact(&mut file, &mut found).await {
            Ok(read) if read == chunk.len() && found == chunk => {}
            Ok(_) => {
                misplaced += 1;
                eprintln!("attempt {attempt}: offset {offset} holds another chunk");
            }
            Err(error) => {
                misplaced += 1;
                eprintln!("attempt {attempt}: offset {offset} could not be read: {error}");
            }
        }
        // Every row, not only the newest: a trim moves the position of chunks that were
        // written long before it, and a row that keeps its old position points past the end of
        // the file it names.
        if attempt.is_multiple_of(8) {
            let past: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM job_outputs WHERE job_id = $1 AND \
                 spill_offset IS NOT NULL AND spill_offset + $2 > $3",
            )
            .bind(job)
            .bind(i64::try_from(chunk.len()).unwrap())
            .bind(i64::try_from(length).unwrap())
            .fetch_one(store.pool())
            .await
            .unwrap();
            if past > 0 {
                misplaced += 1;
                eprintln!("attempt {attempt}: {past} chunk positions are past the file end");
            }
        }
        (short, misplaced)
    }

    #[tokio::test]
    async fn a_chunk_past_the_limit_spills() {
        let (store, dir, machine) = store_with_machine().await;
        let job = new_job(store.pool(), &machine).await;
        let big = vec![b'x'; INLINE_LIMIT + 10];
        append_output(store.pool(), dir.path(), &job, 0, Stream::Stdout, &big)
            .await
            .unwrap();
        let rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM job_outputs WHERE job_id = $1 AND spill_path IS NOT NULL",
        )
        .bind(&job)
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(rows, 1, "a chunk past the limit must land in a spill file");
        // A chunk never splits, so the whole chunk is in the file and the row
        // holds no inline bytes.
        let path = dir.path().join(&job).join("stdout.log");
        // The length the file system reports is checked before the read. A
        // read that comes back short while the length is right names
        // `tokio::fs::read`; a length of zero names the write. Without this
        // step a short read is one number and no evidence.
        let length = tokio::fs::metadata(&path).await.unwrap().len();
        let spilled: Vec<u8> = tokio::fs::read(&path).await.unwrap();
        assert_eq!(
            (length, spilled.len()),
            (u64::try_from(INLINE_LIMIT + 10).unwrap(), INLINE_LIMIT + 10),
            "a spilled chunk must be complete on disk and readable at once; \
             a zero length with a full chunk means the write did not land"
        );
        let inline: i64 = sqlx::query_scalar(
            "SELECT data_len FROM job_outputs WHERE job_id = $1 AND spill_path IS NOT NULL",
        )
        .bind(&job)
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(inline, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn the_tail_spans_the_inline_and_spilled_parts() {
        let (store, dir, machine) = store_with_machine().await;
        let job = new_job(store.pool(), &machine).await;
        let big = vec![b'a'; INLINE_LIMIT];
        append_output(store.pool(), dir.path(), &job, 0, Stream::Stdout, &big)
            .await
            .unwrap();
        append_output(store.pool(), dir.path(), &job, 1, Stream::Stdout, b"TAIL")
            .await
            .unwrap();
        let tail = read_tail(store.pool(), &job, Stream::Stdout, 16)
            .await
            .unwrap();
        assert!(tail.ends_with("TAIL"), "tail was {tail:?}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_sequence_gap_is_refused() {
        let (store, dir, machine) = store_with_machine().await;
        let job = new_job(store.pool(), &machine).await;
        assert!(
            append_output(store.pool(), dir.path(), &job, 3, Stream::Stdout, b"x")
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_streams_are_separate() {
        let (store, dir, machine) = store_with_machine().await;
        let job = new_job(store.pool(), &machine).await;
        append_output(store.pool(), dir.path(), &job, 0, Stream::Stdout, b"out")
            .await
            .unwrap();
        append_output(store.pool(), dir.path(), &job, 0, Stream::Stderr, b"err")
            .await
            .unwrap();
        assert_eq!(
            read_tail(store.pool(), &job, Stream::Stdout, 8)
                .await
                .unwrap(),
            "out"
        );
        assert_eq!(
            read_tail(store.pool(), &job, Stream::Stderr, 8)
                .await
                .unwrap(),
            "err"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_revoked_machine_leaves_no_job_running() {
        let (store, _, machine) = store_with_machine().await;
        let job = new_job(store.pool(), &machine).await;
        mark_running(store.pool(), &job).await.unwrap();

        let settled = settle_machine_jobs(store.pool(), &machine, "the machine was revoked")
            .await
            .unwrap();

        assert_eq!(settled, vec![job.clone()]);
        let (status, _) = job_status(store.pool(), &job).await.unwrap();
        assert_eq!(status, "cancelled");
        assert_eq!(
            failure_reason(store.pool(), &job).await.unwrap().as_deref(),
            Some("the machine was revoked")
        );
        // A second call settles nothing, so the row is not rewritten.
        assert!(
            settle_machine_jobs(store.pool(), &machine, "again")
                .await
                .unwrap()
                .is_empty()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_job_answers_only_to_the_machine_that_owns_it() {
        let (store, _, machine) = store_with_machine().await;
        insert_machine(&store, "machine-2").await;
        let job = new_job(store.pool(), &machine).await;
        require_owner(store.pool(), &job, &machine).await.unwrap();
        let refused = require_owner(store.pool(), &job, "machine-2").await;
        assert!(
            refused.is_err(),
            "another machine was accepted as the owner of the job"
        );
        let missing = require_owner(store.pool(), "no-such-job", &machine).await;
        assert!(missing.is_err(), "a job that does not exist was accepted");
        store.close().await;
    }

    #[tokio::test]
    async fn finishing_writes_a_summary_and_a_chain() {
        let (store, dir, machine) = store_with_machine().await;
        let job = new_job(store.pool(), &machine).await;
        mark_running(store.pool(), &job).await.unwrap();
        append_output(store.pool(), dir.path(), &job, 0, Stream::Stdout, b"one")
            .await
            .unwrap();
        append_output(store.pool(), dir.path(), &job, 1, Stream::Stdout, b"two")
            .await
            .unwrap();
        finish_job(store.pool(), &job, JobStatus::Exited, Some(0), None)
            .await
            .unwrap();
        let (chain, out_bytes, spilled): (String, i64, i64) = sqlx::query_as(
            "SELECT output_chain_sha256, stdout_bytes, spilled FROM job_summaries WHERE job_id = $1",
        )
        .bind(&job)
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(chain.len(), 64);
        assert_eq!(out_bytes, 6);
        assert_eq!(spilled, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn the_queue_is_oldest_first_and_per_machine() {
        let store = crate::Store::open_memory().await.unwrap();
        insert_machine(&store, "m-1").await;
        insert_machine(&store, "m-2").await;
        let argv = vec!["uname".to_owned()];
        for (id, machine_id) in [("job-1", "m-1"), ("job-2", "m-1"), ("job-3", "m-2")] {
            create_job(
                store.pool(),
                &NewJob {
                    machine_id,
                    conversation_id: None,
                    argv: &argv,
                    cwd: "/tmp",
                    env_json: "{}",
                    risk_class: "R0",
                    network_policy: "none",
                    requested_by: None,
                    container: None,
                    secrets_json: "[]",
                },
                id,
            )
            .await
            .unwrap();
        }
        let first = next_queued(store.pool(), "m-1").await.unwrap().unwrap();
        assert_eq!(first.id, "job-1");
        mark_running(store.pool(), "job-1").await.unwrap();
        let second = next_queued(store.pool(), "m-1").await.unwrap().unwrap();
        assert_eq!(second.id, "job-2");
        let other = next_queued(store.pool(), "m-2").await.unwrap().unwrap();
        assert_eq!(other.id, "job-3");
        assert!(next_queued(store.pool(), "m-3").await.unwrap().is_none());
        store.close().await;
    }

    #[tokio::test]
    async fn a_job_status_reports_the_exit_code() {
        let store = crate::Store::open_memory().await.unwrap();
        insert_machine(&store, "m-1").await;
        let argv = vec!["uname".to_owned()];
        create_job(
            store.pool(),
            &NewJob {
                machine_id: "m-1",
                conversation_id: None,
                argv: &argv,
                cwd: "/tmp",
                env_json: "{}",
                risk_class: "R0",
                network_policy: "none",
                requested_by: None,
                container: None,
                secrets_json: "[]",
            },
            "job-1",
        )
        .await
        .unwrap();
        assert!(!is_terminal("queued"));
        assert!(!is_terminal("running"));
        assert!(is_terminal("exited"));
        assert!(is_terminal("failed"));
        let (status, code) = job_status(store.pool(), "job-1").await.unwrap();
        assert_eq!(status, "queued");
        assert!(code.is_none());
        assert!(job_status(store.pool(), "missing").await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn a_cancel_records_the_reason_and_clears_it() {
        let (store, dir, machine) = store_with_machine().await;
        let job = new_job(store.pool(), &machine).await;
        mark_running(store.pool(), &job).await.unwrap();
        request_cancel_with_reason(store.pool(), &job, CancelReason::Unclassified)
            .await
            .unwrap();
        assert_eq!(
            pending_cancel_reasons(store.pool(), &machine)
                .await
                .unwrap(),
            vec![(job.clone(), CancelReason::Unclassified)]
        );
        assert_eq!(
            pending_cancels(store.pool(), &machine).await.unwrap(),
            vec![job.clone()]
        );
        clear_cancel(store.pool(), &job).await.unwrap();
        assert!(
            pending_cancel_reasons(store.pool(), &machine)
                .await
                .unwrap()
                .is_empty()
        );
        let stored: Option<String> =
            sqlx::query_scalar("SELECT cancel_reason FROM jobs WHERE id = $1")
                .bind(&job)
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert!(stored.is_none(), "the reason was not cleared");

        // The plain request keeps its signature and records an owner cancel.
        request_cancel(store.pool(), &job).await.unwrap();
        assert_eq!(
            pending_cancel_reasons(store.pool(), &machine)
                .await
                .unwrap(),
            vec![(job.clone(), CancelReason::Owner)]
        );
        let _ = dir;
        store.close().await;
    }

    #[tokio::test]
    async fn an_unknown_stored_reason_is_an_integrity_error() {
        let (store, dir, machine) = store_with_machine().await;
        let job = new_job(store.pool(), &machine).await;
        mark_running(store.pool(), &job).await.unwrap();
        request_cancel(store.pool(), &job).await.unwrap();
        // The CHECK refuses an unknown code on the normal path.
        let refused = sqlx::query("UPDATE jobs SET cancel_reason = 'mystery' WHERE id = $1")
            .bind(&job)
            .execute(store.pool())
            .await;
        assert!(refused.is_err(), "the CHECK must refuse an unknown code");

        // A row that bypassed the CHECK is caught on read. One connection is
        // held, because the pragma applies to that connection only.
        let mut conn = store.pool().acquire().await.unwrap();
        sqlx::query("PRAGMA ignore_check_constraints = ON")
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::query("UPDATE jobs SET cancel_reason = 'mystery' WHERE id = $1")
            .bind(&job)
            .execute(&mut *conn)
            .await
            .unwrap();
        drop(conn);
        let error = pending_cancel_reasons(store.pool(), &machine)
            .await
            .unwrap_err();
        assert!(
            matches!(error, AerieError::Integrity(_)),
            "an unknown stored reason must be an integrity error, got {error:?}"
        );
        let _ = dir;
        store.close().await;
    }

    #[tokio::test]
    async fn a_cancel_is_delivered_once_and_only_to_a_live_job() {
        let (store, dir, machine) = store_with_machine().await;
        let job = new_job(store.pool(), &machine).await;
        mark_running(store.pool(), &job).await.unwrap();
        request_cancel(store.pool(), &job).await.unwrap();
        let pending = pending_cancels(store.pool(), &machine).await.unwrap();
        assert_eq!(pending, vec![job.clone()]);
        clear_cancel(store.pool(), &job).await.unwrap();
        assert!(
            pending_cancels(store.pool(), &machine)
                .await
                .unwrap()
                .is_empty()
        );

        finish_job(store.pool(), &job, JobStatus::Exited, Some(0), None)
            .await
            .unwrap();
        let error = request_cancel(store.pool(), &job).await;
        assert!(error.is_err(), "a finished job cannot be cancelled");
        let _ = dir;
        store.close().await;
    }

    #[tokio::test]
    async fn a_queued_job_that_is_cancelled_never_reaches_a_machine() {
        let (store, dir, machine) = store_with_machine().await;
        let job = new_job(store.pool(), &machine).await;
        request_cancel(store.pool(), &job).await.unwrap();

        let (status, _) = job_status(store.pool(), &job).await.unwrap();
        assert_eq!(status, "cancelled");
        assert!(
            next_queued(store.pool(), &machine).await.unwrap().is_none(),
            "a cancelled job must not stay in the queue"
        );
        assert!(
            pending_cancels(store.pool(), &machine)
                .await
                .unwrap()
                .is_empty(),
            "there is no process, so nothing to ask a machine to stop"
        );
        let _ = dir;
        store.close().await;
    }

    #[tokio::test]
    async fn a_gap_is_refused_on_arrival_and_reported() {
        let (store, dir, machine) = store_with_machine().await;
        let job = new_job(store.pool(), &machine).await;
        assert!(
            missing_seqs(store.pool(), &job, Stream::Stdout)
                .await
                .unwrap()
                .is_empty()
        );
        append_output(store.pool(), dir.path(), &job, 0, Stream::Stdout, b"a")
            .await
            .unwrap();
        append_output(store.pool(), dir.path(), &job, 1, Stream::Stdout, b"b")
            .await
            .unwrap();
        // A chunk that skips a number is refused, so the store cannot hold a gap
        // that arrived in order. This is the first line of defence.
        let skipped = append_output(store.pool(), dir.path(), &job, 3, Stream::Stdout, b"d").await;
        assert!(skipped.is_err());

        // The audit query still finds a gap that reached the table another way.
        sqlx::query(
            "INSERT INTO job_outputs (job_id, seq, stream, data, data_len, chunk_sha256, created_at) \
             VALUES ($1, 3, 'stdout', 'd', 1, 'x', 0)",
        )
        .bind(&job)
        .execute(store.pool())
        .await
        .unwrap();
        assert_eq!(
            missing_seqs(store.pool(), &job, Stream::Stdout)
                .await
                .unwrap(),
            vec![2]
        );
        assert!(
            missing_seqs(store.pool(), &job, Stream::Stderr)
                .await
                .unwrap()
                .is_empty()
        );
        mark_output_gap(store.pool(), &job).await.unwrap();
        let gap: i64 = sqlx::query_scalar("SELECT output_gap FROM jobs WHERE id = $1")
            .bind(&job)
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(gap, 1);
        store.close().await;
    }

    #[tokio::test]
    async fn a_running_job_cannot_be_marked_running_twice() {
        let (store, _dir, machine) = store_with_machine().await;
        let job = new_job(store.pool(), &machine).await;
        mark_running(store.pool(), &job).await.unwrap();
        assert!(mark_running(store.pool(), &job).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn a_plaintext_machine_secret_is_refused() {
        let (store, _dir, machine) = store_with_machine().await;
        let result = sqlx::query(
            "INSERT INTO machine_secrets (machine_id, secret_hash, created_at) VALUES ($1, 'short', 0)",
        )
        .bind(&machine)
        .execute(store.pool())
        .await;
        assert!(result.is_err(), "the trigger must refuse a short hash");
        store.close().await;
    }
}
