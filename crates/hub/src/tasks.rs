//! Hand one task to one machine, and collect the answer.
//!
//! A task carries no capability. It names an argument vector, and the job that
//! carries that vector passes the same gate as a job from the admin channel:
//! the fleet hold, the machine status, the policy engine, the approval record,
//! and the artefact check all apply.
//!
//! The task is claimed before the job is queued. A claim is one statement, so
//! two machines cannot run the same task. The job identifier goes into the task
//! result, so [`collect`] can follow the job to its end.

use std::sync::Arc;

use aerie_core::{AerieError, JobId, MachineId, Result, now_unix};
use aerie_policy::{CapabilitySet, Classified, PolicyBundle, PolicyEngine, RiskClass};
use aerie_store::jobs::{self, NewJob, Stream};
use serde::Deserialize;
use sqlx::AnyPool;

use crate::transport::HubContext;

/// The number of bytes of standard output that a task result keeps.
pub const RESULT_TAIL: usize = 4 * 1024;

/// The fields of a task payload that the dispatch needs.
#[derive(Debug, Deserialize)]
struct Payload {
    /// The machine that must run the task. Absent means any active machine.
    #[serde(default)]
    machine: Option<String>,
    /// The argument vector of the job.
    #[serde(default)]
    argv: Vec<String>,
    /// The working directory on the machine.
    ///
    /// An absent value sends `.`, and the agent refuses a relative directory
    /// because it would resolve against the daemon's own working directory and
    /// mean a different place on every machine. Name an absolute path.
    #[serde(default)]
    cwd: Option<String>,
    /// Run the job in a container. An empty value asks for the machine's
    /// default image; the agent decides whether it may.
    #[serde(default)]
    container: Option<String>,
}

/// Hands one pending task to one machine, and returns the job identifier.
///
/// The machine comes from the payload, or is the first active machine when the
/// payload names none. The job goes through the same gate as a job from the
/// command line, so a task cannot reach a machine that the operator has
/// quarantined or held.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the task is not pending or the
/// machine may not take work, [`AerieError::Busy`] when there is no active
/// machine or the fleet is on hold, and [`AerieError::Invalid`] when the
/// payload is not usable. Every refusal names the task and the reason.
pub async fn dispatch(context: &Arc<HubContext>, task_id: &str) -> Result<String> {
    let pool = context.store.pool();
    let task = aerie_store::tasks::get(pool, task_id).await?;
    if task.state != "pending" {
        return Err(AerieError::PolicyDenied(format!(
            "task {task_id} is {}; only a pending task can be dispatched",
            task.state
        )));
    }
    let payload: Payload = serde_json::from_str(&payload_text(pool, task_id).await?)
        .map_err(|e| AerieError::Invalid(format!("task {task_id} payload: {e}")))?;
    if payload.argv.is_empty() {
        return Err(AerieError::Invalid(format!("task {task_id} names no argv")));
    }
    let machine = match payload.machine {
        Some(machine) => MachineId::parse(&machine)
            .map_err(|error| {
                AerieError::Invalid(format!(
                    "task {task_id} payload: {}: {}",
                    machine,
                    error.message()
                ))
            })?
            .to_string(),
        None => first_active(pool).await?.ok_or_else(|| {
            AerieError::Busy(format!("task {task_id} has no active machine to run on"))
        })?,
    };
    // Check before the claim, so a refusal leaves the task pending.
    if let Some(error) = unavailable(pool, task_id, &machine).await? {
        return Err(error);
    }
    aerie_store::tasks::claim(pool, task_id, &machine).await?;
    let cwd = payload.cwd.as_deref().unwrap_or(".");
    let job_id = match queue_job(
        pool,
        task_id,
        &machine,
        &payload.argv,
        cwd,
        payload.container.as_deref(),
    )
    .await
    {
        Ok(job_id) => job_id,
        Err(error) => {
            // The claim came before the gate. A refusal that left the task
            // claimed would strand it, and a schedule that retries would strand
            // one task per window.
            if let Err(released) = aerie_store::tasks::release(pool, task_id).await {
                tracing::warn!(
                    task_id,
                    error = %released,
                    "the refused task could not be released"
                );
            }
            return Err(error);
        }
    };
    aerie_store::tasks::start(pool, task_id).await?;
    set_result(
        pool,
        task_id,
        &serde_json::json!({ "job_id": job_id }).to_string(),
    )
    .await?;
    tracing::info!(
        task_id,
        machine_id = %machine,
        job_id = %job_id,
        "task dispatched to a machine"
    );
    Ok(job_id)
}

/// Collects the result of one dispatched task.
///
/// Returns `None` while the job is not terminal. When the job ends, the task
/// ends as `done` for an exit code of zero and as `failed` otherwise, and the
/// result holds the exit code and the last [`RESULT_TAIL`] bytes of standard
/// output.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the task holds no job, and the store
/// error when the read or the write fails.
pub async fn collect(context: &Arc<HubContext>, task_id: &str) -> Result<Option<String>> {
    let pool = context.store.pool();
    let task = aerie_store::tasks::get(pool, task_id).await?;
    if matches!(task.state.as_str(), "done" | "failed" | "cancelled") {
        return Ok(task.result);
    }
    let job_id = job_id_of(task_id, task.result.as_deref())?;
    let (status, exit_code) = jobs::job_status(pool, &job_id).await?;
    if !jobs::is_terminal(&status) {
        return Ok(None);
    }
    let stdout = jobs::read_tail(pool, &job_id, Stream::Stdout, RESULT_TAIL).await?;
    let stderr = jobs::read_tail(pool, &job_id, Stream::Stderr, RESULT_TAIL).await?;
    // Both streams, because the message that explains a failure is usually on
    // the second one: a missing program, a refused library, or a tool that
    // printed one line to standard error and exited.
    let result = serde_json::json!({
        "status": status,
        "exit_code": exit_code,
        "stdout_tail": tail(&stdout, RESULT_TAIL),
        "stderr_tail": tail(&stderr, RESULT_TAIL),
    })
    .to_string();
    // The exit code alone cannot tell a failure from a cancel: a cancelled job
    // has no exit code at all, and calling that a failure loses the difference
    // that the task state machine exists to keep.
    let state = match status.as_str() {
        "exited" if exit_code == Some(0) => "done",
        "cancelled" => "cancelled",
        _ => "failed",
    };
    aerie_store::tasks::finish(pool, task_id, state, Some(&result)).await?;
    Ok(Some(result))
}

/// Reads the job identifier a dispatched task records in its result.
fn job_id_of(task_id: &str, result: Option<&str>) -> Result<String> {
    result
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .and_then(|value| {
            value
                .get("job_id")
                .and_then(|id| id.as_str())
                .map(str::to_owned)
        })
        .ok_or_else(|| AerieError::Invalid(format!("task {task_id} has no job to collect")))
}

/// Returns the status of the job a task is waiting on.
///
/// Returns `None` when the task has ended. A caller that shows the task state
/// alone cannot tell a job that is waiting in the queue for a machine from one
/// that is running, and those two need different answers from the operator.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the task holds no job, and the store
/// error when the read fails.
pub async fn live_status(context: &Arc<HubContext>, task_id: &str) -> Result<Option<String>> {
    let pool = context.store.pool();
    let task = aerie_store::tasks::get(pool, task_id).await?;
    if matches!(task.state.as_str(), "done" | "failed" | "cancelled") {
        return Ok(None);
    }
    let job_id = job_id_of(task_id, task.result.as_deref())?;
    let (status, _) = jobs::job_status(pool, &job_id).await?;
    Ok(Some(status))
}

/// Dispatches every pending child of one task that is done.
///
/// Returns the job identifiers of the dispatched children, in creation order.
/// A child that is not pending keeps its state and gets no job.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the parent is not done, and the
/// error from [`dispatch`] when one child cannot be dispatched. Every refusal
/// names the parent and its state.
pub async fn dispatch_children(context: &Arc<HubContext>, parent_id: &str) -> Result<Vec<String>> {
    let pool = context.store.pool();
    let parent = aerie_store::tasks::get(pool, parent_id).await?;
    match parent.state.as_str() {
        "done" => {}
        // A failed or a cancelled parent leaves its children where they are.
        "failed" | "cancelled" => return Ok(Vec::new()),
        state => {
            return Err(AerieError::PolicyDenied(format!(
                "task {parent_id} is {state}; its children wait until it is done"
            )));
        }
    }
    let mut job_ids = Vec::new();
    for child in aerie_store::tasks::children(pool, parent_id).await? {
        if child.state == "pending" {
            job_ids.push(dispatch(context, &child.id).await?);
        }
    }
    Ok(job_ids)
}

/// Returns the stored payload text of one task.
///
/// [`aerie_store::tasks::Task`] does not carry the payload, so this reads the
/// row that [`aerie_store::tasks::create`] wrote.
async fn payload_text(pool: &AnyPool, task_id: &str) -> Result<String> {
    sqlx::query_scalar("SELECT payload_json FROM tasks WHERE id = $1")
        .bind(task_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("task {task_id}")))
}

/// Records a result on a task that stays open.
///
/// The store writes a result only when a task ends, so a running task needs
/// this direct write.
async fn set_result(pool: &AnyPool, task_id: &str, result: &str) -> Result<()> {
    sqlx::query("UPDATE tasks SET result_json = $1, updated_at = $2 WHERE id = $3")
        .bind(result)
        .bind(now_unix())
        .bind(task_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Returns the identifier of the first active machine, when one exists.
async fn first_active(pool: &AnyPool) -> Result<Option<String>> {
    Ok(jobs::list_machines(pool)
        .await?
        .into_iter()
        .find(|row| row.status == "active")
        .map(|row| row.id))
}

/// Returns the reason that a machine may take no work, when there is one.
async fn unavailable(pool: &AnyPool, task_id: &str, machine: &str) -> Result<Option<AerieError>> {
    if let Some(hold) = aerie_store::fleet::hold(pool).await? {
        return Ok(Some(AerieError::Busy(format!(
            "task {task_id} cannot go to machine {machine}: the fleet is on hold: {}",
            hold.reason
        ))));
    }
    let status = jobs::machine_status(pool, machine).await?;
    if status != "active" {
        return Ok(Some(AerieError::PolicyDenied(format!(
            "task {task_id} cannot go to machine {machine}: the machine is {status}; it takes \
             no task until it is active"
        ))));
    }
    if let Some(hold) = aerie_store::fleet::machine_hold(pool, machine).await? {
        return Ok(Some(AerieError::Busy(format!(
            "task {task_id} cannot go to machine {machine}: the machine is on hold: {}",
            hold.reason
        ))));
    }
    Ok(None)
}

/// Queues one job for a machine, through the same gate as the command line.
///
/// The gate is the one in [`crate::admin`]: the fleet hold, the machine status,
/// the policy engine, the approval record, and the artefact check. The gate is
/// repeated here because the admin queue is private to its module.
async fn queue_job(
    pool: &AnyPool,
    task_id: &str,
    machine: &str,
    argv: &[String],
    cwd: &str,
    container: Option<&str>,
) -> Result<String> {
    if let Some(error) = unavailable(pool, task_id, machine).await? {
        return Err(error);
    }
    let bundle = PolicyBundle::from_json(crate::cli::DEFAULT_POLICY_BUNDLE)?;
    let capabilities = CapabilitySet::baseline();
    let engine = PolicyEngine::new(&bundle, &capabilities);
    let classified = engine.classify(argv)?;
    if let Classified::HardDeny(reason) = classified {
        return Err(AerieError::PolicyDenied(format!(
            "task {task_id} cannot run on machine {machine}: {reason}"
        )));
    }
    let risk = classified.risk();
    if risk == RiskClass::R3 && aerie_store::artefacts::is_installer(argv) {
        // A hash check here cannot stop a change between this check and the
        // run, so the agent checks the same files again before it executes.
        aerie_store::artefacts::check_all(pool, argv).await?;
    }
    let approval_id = if risk.always_needs_approval() {
        let action_hash = aerie_policy::grant::action_hash(argv);
        let Some(found) =
            aerie_store::approvals::find_unconsumed(pool, machine, &action_hash).await?
        else {
            return Err(AerieError::PolicyDenied(format!(
                "task {task_id} cannot go to machine {machine}: {} needs a per-action \
                 approval for this exact command; run \
                 `aerie-hub approve --machine {machine} -- <command>` first",
                risk.label()
            )));
        };
        Some(found)
    } else {
        None
    };
    let job_id = JobId::new().to_string();
    let new_job = NewJob {
        machine_id: machine,
        conversation_id: None,
        argv,
        cwd,
        env_json: "{}",
        risk_class: risk.as_str(),
        network_policy: "none",
        requested_by: None,
        container,
        secrets_json: "[]",
    };
    match &approval_id {
        Some(id) => {
            aerie_store::approvals::consume_and_queue(pool, id, &new_job, &job_id).await?;
        }
        None => jobs::create_job(pool, &new_job, &job_id).await?,
    }
    aerie_store::append_audit(
        pool,
        None,
        None,
        "job.queued",
        &serde_json::json!({
            "job_id": job_id,
            "machine_id": machine,
            "task_id": task_id,
            "risk_class": risk.as_str(),
            "approval_id": approval_id,
        }),
    )
    .await?;
    Ok(job_id)
}

/// Returns the last `max` bytes of one text, on a character boundary.
fn tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;
    use serde_json::json;

    const MACHINE: &str = "00000000-0000-0000-0000-000000000001";

    async fn context() -> (Arc<HubContext>, Store) {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        let context = Arc::new(HubContext {
            store: store.clone(),
            registry: crate::session::SessionRegistry::new(),
            approval_public_key: String::new(),
            approval_key_id: String::new(),
            heartbeat_interval_secs: 5,
            spill_root: std::path::PathBuf::new(),
            data_dir: std::path::PathBuf::new(),
            allowed_subnets: Vec::new(),
            draining: std::sync::atomic::AtomicBool::new(false),
        });
        (context, store)
    }

    async fn active_machine(store: &Store) {
        aerie_store::test_support::insert_machine(store.pool(), MACHINE).await;
    }

    async fn task(store: &Store, payload: serde_json::Value) -> String {
        let owner = aerie_store::current_owner(store.pool())
            .await
            .unwrap()
            .user_id
            .to_string();
        aerie_store::tasks::create(store.pool(), "a task", None, &owner, &payload.to_string())
            .await
            .unwrap()
    }

    async fn child_task(store: &Store, parent: &str, payload: serde_json::Value) -> String {
        let owner = aerie_store::current_owner(store.pool())
            .await
            .unwrap()
            .user_id
            .to_string();
        aerie_store::tasks::create(
            store.pool(),
            "a child task",
            Some(parent),
            &owner,
            &payload.to_string(),
        )
        .await
        .unwrap()
    }

    fn read_argv() -> serde_json::Value {
        json!({ "machine": MACHINE, "argv": ["uname", "-a"] })
    }

    #[tokio::test]
    async fn a_task_with_no_active_machine_is_refused_and_stays_pending() {
        let (context, store) = context().await;
        let id = task(&store, json!({ "argv": ["uname", "-a"] })).await;

        let error = dispatch(&context, &id).await.unwrap_err();

        assert!(error.message().contains(&id), "{}", error.message());
        assert!(
            error.message().contains("no active machine"),
            "{}",
            error.message()
        );
        let stored = aerie_store::tasks::get(store.pool(), &id).await.unwrap();
        assert_eq!(stored.state, "pending");
    }

    #[tokio::test]
    async fn a_task_for_a_quarantined_machine_is_refused_and_stays_pending() {
        let (context, store) = context().await;
        active_machine(&store).await;
        aerie_store::jobs::set_machine_status(store.pool(), MACHINE, "quarantined")
            .await
            .unwrap();
        let id = task(&store, read_argv()).await;

        let error = dispatch(&context, &id).await.unwrap_err();

        assert!(error.message().contains(&id), "{}", error.message());
        assert!(
            error.message().contains("quarantined"),
            "{}",
            error.message()
        );
        let stored = aerie_store::tasks::get(store.pool(), &id).await.unwrap();
        assert_eq!(stored.state, "pending");
    }

    #[tokio::test]
    async fn a_task_refused_for_its_approval_goes_back_to_pending() {
        // The gate runs after the claim. A refusal that left the task claimed
        // stranded it with no job, and a schedule that retried every second
        // added one stranded task per second.
        let (context, store) = context().await;
        active_machine(&store).await;
        let id = task(
            &store,
            serde_json::json!({
                "machine": MACHINE,
                "argv": ["touch", "/tmp/aerie-needs-an-approval"],
                "cwd": "/tmp",
            }),
        )
        .await;

        let error = dispatch(&context, &id).await.unwrap_err();

        assert!(error.message().contains("approval"), "{}", error.message());
        let stored = aerie_store::tasks::get(store.pool(), &id).await.unwrap();
        assert_eq!(stored.state, "pending");
        assert_eq!(stored.machine, None);
        assert_eq!(aerie_store::test_support::job_count(store.pool()).await, 0);
    }

    #[tokio::test]
    async fn a_claimed_task_gets_a_job_id() {
        let (context, store) = context().await;
        active_machine(&store).await;
        let id = task(&store, read_argv()).await;

        let job_id = dispatch(&context, &id).await.unwrap();

        assert!(!job_id.is_empty());
        let stored = aerie_store::tasks::get(store.pool(), &id).await.unwrap();
        assert_eq!(stored.state, "running");
        assert_eq!(stored.machine.as_deref(), Some(MACHINE));
        assert!(stored.result.unwrap().contains(&job_id));
        assert_eq!(aerie_store::test_support::job_count(store.pool()).await, 1);
    }

    #[tokio::test]
    async fn a_task_payload_names_the_directory_the_job_runs_in() {
        // Without this the job carried `.`, which the agent resolved against its
        // own working directory and then refused as outside the roots.
        let (context, store) = context().await;
        active_machine(&store).await;
        let id = task(
            &store,
            json!({ "argv": ["uname", "-a"], "cwd": "/srv/project" }),
        )
        .await;
        let job_id = dispatch(&context, &id).await.unwrap();
        let cwd: String = sqlx::query_scalar("SELECT cwd FROM jobs WHERE id = $1")
            .bind(&job_id)
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(cwd, "/srv/project");
        store.close().await;
    }

    #[tokio::test]
    async fn collect_finishes_a_task_as_done_on_exit_zero() {
        let (context, store) = context().await;
        active_machine(&store).await;
        let id = task(&store, read_argv()).await;
        let job_id = dispatch(&context, &id).await.unwrap();
        aerie_store::jobs::finish_job(
            store.pool(),
            &job_id,
            jobs::JobStatus::Exited,
            Some(0),
            None,
        )
        .await
        .unwrap();

        let result = collect(&context, &id).await.unwrap().unwrap();

        let value: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value["exit_code"], 0);
        let stored = aerie_store::tasks::get(store.pool(), &id).await.unwrap();
        assert_eq!(stored.state, "done");
        assert_eq!(stored.result.as_deref(), Some(result.as_str()));
    }

    #[tokio::test]
    async fn collect_finishes_a_task_as_failed_on_exit_one() {
        let (context, store) = context().await;
        active_machine(&store).await;
        let id = task(&store, read_argv()).await;
        let job_id = dispatch(&context, &id).await.unwrap();
        aerie_store::jobs::finish_job(
            store.pool(),
            &job_id,
            jobs::JobStatus::Exited,
            Some(1),
            None,
        )
        .await
        .unwrap();

        let result = collect(&context, &id).await.unwrap().unwrap();

        let value: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value["exit_code"], 1);
        assert_eq!(value["status"], "exited");
        let stored = aerie_store::tasks::get(store.pool(), &id).await.unwrap();
        assert_eq!(stored.state, "failed");
    }

    #[tokio::test]
    async fn collect_carries_the_stderr_of_a_failed_job() {
        // A job whose only message is on standard error read as "failed" with
        // no output at all, which is the shape a missing program takes.
        let (context, store) = context().await;
        active_machine(&store).await;
        let id = task(&store, read_argv()).await;
        let job_id = dispatch(&context, &id).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        jobs::append_output(
            store.pool(),
            dir.path(),
            &job_id,
            0,
            Stream::Stderr,
            b"setpriv: failed to execute /usr/bin/x: No such file\n",
        )
        .await
        .unwrap();
        aerie_store::jobs::finish_job(
            store.pool(),
            &job_id,
            jobs::JobStatus::Exited,
            Some(127),
            None,
        )
        .await
        .unwrap();

        let result = collect(&context, &id).await.unwrap().unwrap();

        let value: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value["exit_code"], 127);
        assert!(
            value["stderr_tail"]
                .as_str()
                .unwrap_or_default()
                .contains("No such file"),
            "the reason a job failed must reach the collector: {result}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn collect_keeps_a_cancelled_job_cancelled() {
        // A cancel has no exit code, so a collector that read only the code
        // recorded a cancelled task as failed and lost the difference.
        let (context, store) = context().await;
        active_machine(&store).await;
        let id = task(&store, read_argv()).await;
        let job_id = dispatch(&context, &id).await.unwrap();
        aerie_store::jobs::finish_job(
            store.pool(),
            &job_id,
            jobs::JobStatus::Cancelled,
            None,
            Some(15),
        )
        .await
        .unwrap();

        let result = collect(&context, &id).await.unwrap().unwrap();

        let value: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value["status"], "cancelled");
        assert!(value["exit_code"].is_null());
        let stored = aerie_store::tasks::get(store.pool(), &id).await.unwrap();
        assert_eq!(stored.state, "cancelled");
        store.close().await;
    }

    #[tokio::test]
    async fn a_dispatch_on_a_non_pending_task_is_refused() {
        let (context, store) = context().await;
        active_machine(&store).await;
        let id = task(&store, read_argv()).await;
        aerie_store::tasks::claim(store.pool(), &id, MACHINE)
            .await
            .unwrap();

        let error = dispatch(&context, &id).await.unwrap_err();

        assert!(error.message().contains(&id), "{}", error.message());
        assert!(error.message().contains("claimed"), "{}", error.message());
        let stored = aerie_store::tasks::get(store.pool(), &id).await.unwrap();
        assert_eq!(stored.state, "claimed");
    }

    #[tokio::test]
    async fn dispatch_children_refuses_while_the_parent_is_not_done() {
        let (context, store) = context().await;
        active_machine(&store).await;
        let parent = task(&store, read_argv()).await;
        let child = child_task(&store, &parent, read_argv()).await;
        aerie_store::tasks::claim(store.pool(), &parent, MACHINE)
            .await
            .unwrap();

        let error = dispatch_children(&context, &parent).await.unwrap_err();

        assert!(matches!(error, AerieError::PolicyDenied(_)), "{error:?}");
        assert!(error.message().contains(&parent), "{}", error.message());
        assert!(error.message().contains("claimed"), "{}", error.message());
        let stored = aerie_store::tasks::get(store.pool(), &child).await.unwrap();
        assert_eq!(stored.state, "pending");
        assert_eq!(aerie_store::test_support::job_count(store.pool()).await, 0);
    }

    #[tokio::test]
    async fn dispatch_children_leaves_the_children_of_a_failed_parent_pending() {
        let (context, store) = context().await;
        active_machine(&store).await;
        let parent = task(&store, read_argv()).await;
        let child = child_task(&store, &parent, read_argv()).await;
        aerie_store::tasks::claim(store.pool(), &parent, MACHINE)
            .await
            .unwrap();
        aerie_store::tasks::finish(store.pool(), &parent, "failed", None)
            .await
            .unwrap();

        let dispatched = dispatch_children(&context, &parent).await.unwrap();

        assert!(dispatched.is_empty());
        let stored = aerie_store::tasks::get(store.pool(), &child).await.unwrap();
        assert_eq!(stored.state, "pending");
        assert_eq!(aerie_store::test_support::job_count(store.pool()).await, 0);
    }
}
