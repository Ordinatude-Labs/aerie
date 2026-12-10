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
/// The machine is the one the payload names, or the first machine that can take work. A machine can
/// take work when its row says `active` **and** an agent holds its session
/// ([`crate::dispatch`]); a row that says `active` with nothing connected is not a target, because
/// the job would wait in a queue no agent reads until its own timeout.
///
/// A dispatch waits up to [`crate::dispatch::RECONNECT_GRACE`] for a session that is coming back:
/// the supervisor restarts a stopped agent within seconds, and a schedule that failed every time a
/// machine reconnected would be flakier than the machine. The wait is bounded and an inactive row is
/// refused at once — a session cannot make a quarantined machine a target.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the task is not pending or the machine may not take
/// work, [`AerieError::Busy`] when no machine is connected or the fleet is on hold, and
/// [`AerieError::Invalid`] when the payload is not usable. Every refusal names the task and the
/// reason.
pub async fn dispatch(context: &Arc<HubContext>, task_id: &str) -> Result<String> {
    dispatch_within(context, task_id, crate::dispatch::RECONNECT_GRACE, true).await
}

/// Dispatches a task a **person** named with `aerie-hub task dispatch`.
///
/// The connected-machine rule exists because automated work that lands in a queue nobody reads waits
/// in silence until its own timeout. An explicit dispatch is the opposite of automatic: a person named
/// this task and this machine, and queueing it for a machine whose agent is not up is a thing operators
/// do on purpose — the smoke run queues one and then cancels it to prove a cancelled job never ran.
///
/// So the row is still checked (a quarantined or revoked machine is refused, because no session can
/// change that), and the machine's session is **not** required. The warning says what the person has
/// done, and the task stays `queued` where `task collect` will keep saying so.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the task is not pending or the machine may not take work,
/// and [`AerieError::Invalid`] when the payload is not usable.
pub async fn dispatch_explicitly(context: &Arc<HubContext>, task_id: &str) -> Result<String> {
    dispatch_within(context, task_id, std::time::Duration::ZERO, false).await
}

/// [`dispatch`], with the time it may spend waiting for a session to return.
///
/// The tests use [`std::time::Duration::ZERO`] so a machine that is gone does not make every test
/// case wait; the production entry point is [`dispatch`].
async fn dispatch_within(
    context: &Arc<HubContext>,
    task_id: &str,
    grace: std::time::Duration,
    require_session: bool,
) -> Result<String> {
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
    let machine = target_machine(
        context,
        pool,
        task_id,
        payload.machine.as_deref(),
        grace,
        require_session,
    )
    .await?;
    // Check before the claim, so a refusal leaves the task pending.
    if let Some(error) = unavailable(pool, task_id, &machine).await? {
        return Err(error);
    }
    ensure_session(context, task_id, &machine, require_session)?;
    aerie_store::tasks::claim(pool, task_id, &machine).await?;
    let cwd = payload.cwd.as_deref().unwrap_or(".");
    let job_id = queue_or_release(
        context,
        task_id,
        &machine,
        &payload.argv,
        cwd,
        payload.container.as_deref(),
        require_session,
    )
    .await?;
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

/// Returns the machine the task goes to, named or chosen.
async fn target_machine(
    context: &Arc<HubContext>,
    pool: &sqlx::AnyPool,
    task_id: &str,
    named: Option<&str>,
    grace: std::time::Duration,
    require_session: bool,
) -> Result<String> {
    let Some(machine) = named else {
        let Some(machine) = crate::dispatch::first(pool, Some(&context.registry), grace).await?
        else {
            return Err(AerieError::Busy(format!(
                "task {task_id} has no machine that can take work: {}",
                crate::dispatch::NO_TARGET
            )));
        };
        return Ok(machine.id);
    };
    let machine = MachineId::parse(machine)
        .map_err(|error| {
            AerieError::Invalid(format!(
                "task {task_id} payload: {}: {}",
                machine,
                error.message()
            ))
        })?
        .to_string();
    // The row's decision first: a quarantined machine is refused without waiting, because a
    // session cannot change it. Then the fact the row cannot record.
    if let Some(error) = unavailable(pool, task_id, &machine).await? {
        return Err(error);
    }
    if require_session
        && !crate::dispatch::wait_for_session(&context.registry, &machine, grace).await?
    {
        return Err(AerieError::PolicyDenied(format!(
            "task {task_id} cannot go to machine {machine}: {}",
            crate::dispatch::no_session(&machine)
        )));
    }
    Ok(machine)
}

/// Refuses a task whose machine has no session, or warns when one is queued for it.
fn ensure_session(
    context: &Arc<HubContext>,
    task_id: &str,
    machine: &str,
    require_session: bool,
) -> Result<()> {
    if require_session {
        if !context.registry.is_connected(machine)? {
            return Err(AerieError::PolicyDenied(format!(
                "task {task_id} cannot go to machine {machine}: {}",
                crate::dispatch::no_session(machine)
            )));
        }
    } else if !context.registry.is_connected(machine)? {
        // Named on purpose for a machine that is down: say so, and queue it. Silence here would be the
        // same silence the strict rule exists to remove.
        tracing::warn!(
            task_id,
            machine_id = %machine,
            msg = %crate::dispatch::no_session(machine),
            "a person queued a task for a machine with no agent"
        );
    }
    Ok(())
}

/// Queues the job, releasing the claim when the gate refuses it.
async fn queue_or_release(
    context: &Arc<HubContext>,
    task_id: &str,
    machine: &str,
    argv: &[String],
    cwd: &str,
    container: Option<&str>,
    require_session: bool,
) -> Result<String> {
    let pool = context.store.pool();
    let queued = Queued {
        pool,
        registry: &context.registry,
        task_id,
        machine,
        argv,
        cwd,
        container,
        require_session,
    };
    match queue_job(&queued).await {
        Ok(job_id) => Ok(job_id),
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
            Err(error)
        }
    }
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

/// Returns the reason that a machine's row says it may take no work, when there is one.
///
/// This answers the row's decision only. Whether an agent is connected is a different question and
/// [`crate::dispatch`] answers it; a caller that needs both asks both, so the refusal can say which
/// one refused.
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
    // §7.15: "No bot runs on a locked resource." The dispatcher chooses a machine, so this is the
    // only place a lab lock can refuse a task: the resource that is this machine, held by somebody
    // whose lock has not ended. It is asked here, in the gate the fleet hold is asked in, so there is
    // one answer to "why was this refused" and not a second rule beside it.
    if let Some(locked) = aerie_store::lab::refusal_for_machine(pool, machine, now_unix()).await? {
        return Ok(Some(AerieError::Busy(format!(
            "task {task_id} cannot go to machine {machine}: it is the lab resource {}, held by {} \
             until {}; a locked resource takes no work",
            locked.resource, locked.owner, locked.until
        ))));
    }
    Ok(None)
}

/// Queues one job for a machine, through the same gate as the command line.
///
/// The gate is the one in [`crate::admin`]: the fleet hold, the machine status,
/// the policy engine, the approval record, and the artefact check. The gate is
/// repeated here because the admin queue is private to its module.
/// Everything one queued job needs, gathered so the call site reads as a description.
struct Queued<'a> {
    /// The store the job is written to.
    pool: &'a AnyPool,
    /// The sessions, which decide whether the machine is connected.
    registry: &'a crate::session::SessionRegistry,
    /// The task being dispatched.
    task_id: &'a str,
    /// The machine it goes to.
    machine: &'a str,
    /// What to run.
    argv: &'a [String],
    /// Where to run it.
    cwd: &'a str,
    /// A container image, or none for the machine's default.
    container: Option<&'a str>,
    /// Whether a connected agent is required. A person's own dispatch may say no.
    require_session: bool,
}

async fn queue_job(queued: &Queued<'_>) -> Result<String> {
    let Queued {
        pool,
        registry,
        task_id,
        machine,
        argv,
        cwd,
        container,
        require_session,
    } = *queued;
    if let Some(error) = unavailable(pool, task_id, machine).await? {
        return Err(error);
    }
    // Checked again after the claim: a session can end while the gate asks its questions, and a job
    // queued to a socket that has just closed waits for a timeout instead of saying why. An explicit
    // dispatch is the one caller that may skip this, because a person asked for this machine knowing
    // it is down (`dispatch_explicitly`).
    if require_session && !registry.is_connected(machine)? {
        return Err(AerieError::PolicyDenied(format!(
            "task {task_id} cannot go to machine {machine}: {}",
            crate::dispatch::no_session(machine)
        )));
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

    /// An enrolled machine with an agent connected to it: the row says `active` and a session holds
    /// the slot, which is what [`crate::dispatch`] calls a target.
    async fn active_machine(context: &HubContext, store: &Store) {
        aerie_store::test_support::insert_machine(store.pool(), MACHINE).await;
        context
            .registry
            .attach_with_close(&MachineId::parse(MACHINE).unwrap())
            .unwrap();
    }

    /// A machine whose row says `active` and whose agent is not connected: the case that used to be
    /// handed work.
    async fn active_machine_that_is_disconnected(store: &Store) {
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

    /// One build server in the lab, bound to the test's machine.
    async fn lab_server(store: &Store) -> String {
        aerie_store::lab::add(
            store.pool(),
            &aerie_store::lab::NewResource {
                kind: "build_server",
                name: "build-01",
                owner: "alice",
                access_path: "ssh build01.lab",
                machine_id: MACHINE,
                ..aerie_store::lab::NewResource::default()
            },
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_task_for_a_machine_that_is_a_locked_lab_resource_is_refused_and_stays_pending() {
        // §7.15: "No bot runs on a locked resource." The dispatcher chooses a machine, and this
        // machine is the lab's build server; the lock is asked in the same gate the fleet hold is.
        let (context, store) = context().await;
        active_machine(&context, &store).await;
        lab_server(&store).await;
        let lock = aerie_store::lab::lock(store.pool(), "build-01", "alice", 600)
            .await
            .unwrap();
        assert!(lock.enforced);
        let id = task(&store, read_argv()).await;

        let error = dispatch_within(&context, &id, std::time::Duration::ZERO, true)
            .await
            .unwrap_err();

        assert!(
            error.message().contains("the lab resource build-01"),
            "{}",
            error.message()
        );
        assert!(
            error.message().contains("held by alice until"),
            "{}",
            error.message()
        );
        assert!(error.message().contains(&id), "{}", error.message());
        let stored = aerie_store::tasks::get(store.pool(), &id).await.unwrap();
        assert_eq!(stored.state, "pending", "a refusal leaves the task pending");
        assert_eq!(aerie_store::test_support::job_count(store.pool()).await, 0);

        // When the lock ends, the same task is dispatched: the refusal was the lock, not the task.
        aerie_store::lab::unlock(store.pool(), "build-01", "alice")
            .await
            .unwrap();
        dispatch_within(&context, &id, std::time::Duration::ZERO, true)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_stale_lock_does_not_refuse_a_task() {
        // A lock that outlived its holder is visible as stale and is not honoured: the machine is
        // free, and refusing work for a booking nobody renewed would stop the lab for a forgotten
        // row.
        let (context, store) = context().await;
        active_machine(&context, &store).await;
        let id = lab_server(&store).await;
        aerie_store::lab::lock(store.pool(), "build-01", "alice", 60)
            .await
            .unwrap();
        sqlx::query("UPDATE leases SET expires_at = 1 WHERE name = $1")
            .bind(aerie_store::lab::lease_name(&id))
            .execute(store.pool())
            .await
            .unwrap();
        let task = task(&store, read_argv()).await;

        dispatch_within(&context, &task, std::time::Duration::ZERO, true)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_task_with_no_active_machine_is_refused_and_stays_pending() {
        let (context, store) = context().await;
        let id = task(&store, json!({ "argv": ["uname", "-a"] })).await;

        let error = dispatch(&context, &id).await.unwrap_err();

        assert!(error.message().contains(&id), "{}", error.message());
        assert!(
            error.message().contains("no machine that can take work"),
            "{}",
            error.message()
        );
        let stored = aerie_store::tasks::get(store.pool(), &id).await.unwrap();
        assert_eq!(stored.state, "pending");
    }

    #[tokio::test]
    async fn a_task_for_a_disconnected_active_machine_is_refused_and_stays_pending() {
        // The defect: the row said `active`, so the task was queued to a machine whose agent had
        // stopped, and the job waited out its timeout in a queue nobody read.
        let (context, store) = context().await;
        active_machine_that_is_disconnected(&store).await;
        let id = task(&store, read_argv()).await;

        let error = dispatch_within(&context, &id, std::time::Duration::ZERO, true)
            .await
            .unwrap_err();

        assert!(error.message().contains(&id), "{}", error.message());
        assert!(
            error.message().contains("no agent is connected"),
            "{}",
            error.message()
        );
        let stored = aerie_store::tasks::get(store.pool(), &id).await.unwrap();
        assert_eq!(stored.state, "pending");
        assert_eq!(stored.machine, None);
        assert_eq!(aerie_store::test_support::job_count(store.pool()).await, 0);
    }

    #[tokio::test]
    async fn a_task_with_no_named_machine_skips_a_disconnected_row() {
        // One active row with no session is not a target even when it is the only row: the unnamed
        // dispatch must not fall back to it.
        let (context, store) = context().await;
        active_machine_that_is_disconnected(&store).await;
        let id = task(&store, json!({ "argv": ["uname", "-a"] })).await;

        let error = dispatch_within(&context, &id, std::time::Duration::ZERO, true)
            .await
            .unwrap_err();

        assert!(
            error.message().contains("no machine that can take work"),
            "{}",
            error.message()
        );
        assert_eq!(aerie_store::test_support::job_count(store.pool()).await, 0);
    }

    #[tokio::test]
    async fn a_returning_session_is_waited_for() {
        // The reconnect that the supervisor performs within seconds is a legitimate dispatch, so
        // the dispatcher waits a bounded time instead of refusing at the first empty registry.
        let (context, store) = context().await;
        active_machine_that_is_disconnected(&store).await;
        let id = task(&store, read_argv()).await;
        let registry = context.registry.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            registry
                .attach_with_close(&MachineId::parse(MACHINE).unwrap())
                .unwrap();
        });

        let job_id = dispatch_within(&context, &id, std::time::Duration::from_secs(2), true)
            .await
            .unwrap();

        assert!(!job_id.is_empty());
        let stored = aerie_store::tasks::get(store.pool(), &id).await.unwrap();
        assert_eq!(stored.state, "running");
    }

    #[tokio::test]
    async fn a_person_may_queue_a_task_for_a_machine_that_is_down() {
        // The strict rule protects automated work from waiting in a queue nobody reads. An explicit
        // dispatch is not automated: a person named this machine, and the smoke run queues one and
        // cancels it to prove a cancelled job never ran. The state says `queued`, which is the truth.
        let (context, store) = context().await;
        active_machine_that_is_disconnected(&store).await;
        let id = task(&store, read_argv()).await;

        let job_id = dispatch_explicitly(&context, &id).await.unwrap();

        assert!(!job_id.is_empty());
        let stored = aerie_store::tasks::get(store.pool(), &id).await.unwrap();
        assert_eq!(stored.state, "running");
        assert_eq!(stored.machine.as_deref(), Some(MACHINE));
        // And the one rule the explicit path does keep: the job is queued for that machine and has
        // not started, because nothing is there to start it.
        assert_eq!(
            aerie_store::jobs::job_status(store.pool(), &job_id)
                .await
                .unwrap()
                .0,
            "queued"
        );
    }

    #[tokio::test]
    async fn an_explicit_dispatch_still_refuses_a_quarantined_machine() {
        // A session cannot make a quarantined machine a target, and neither can a person naming it.
        let (context, store) = context().await;
        active_machine_that_is_disconnected(&store).await;
        aerie_store::jobs::set_machine_status(store.pool(), MACHINE, "quarantined")
            .await
            .unwrap();
        let id = task(&store, read_argv()).await;

        let error = dispatch_explicitly(&context, &id).await.unwrap_err();

        assert!(error.message().contains(&id), "{}", error.message());
        let stored = aerie_store::tasks::get(store.pool(), &id).await.unwrap();
        assert_eq!(stored.state, "pending");
    }

    #[tokio::test]
    async fn a_task_for_a_quarantined_machine_is_refused_and_stays_pending() {
        let (context, store) = context().await;
        active_machine(&context, &store).await;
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
        active_machine(&context, &store).await;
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
        active_machine(&context, &store).await;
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
        active_machine(&context, &store).await;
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
        active_machine(&context, &store).await;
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
        active_machine(&context, &store).await;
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
        active_machine(&context, &store).await;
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
        active_machine(&context, &store).await;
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
        active_machine(&context, &store).await;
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
        active_machine(&context, &store).await;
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
        active_machine(&context, &store).await;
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
