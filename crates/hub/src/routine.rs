//! Firing a routine: the assistant, with instructions, inside its own loop.
//!
//! A schedule fires a **job**. A routine fires **the assistant**: this module puts the routine's
//! prompt and scope in front of the model and runs the turn through [`crate::tools::Loop`] — the
//! same loop a person's conversation uses, with the same catalogue, the same `Gate`, and the same
//! risk classes. Nothing here approves anything, and nothing here invents a second executor.
//!
//! Four properties are code, because each one is a promise §7.15 makes:
//!
//!   * **Read-only by default.** With no declared write, only [`READ_TOOLS`] are offered, and the
//!     executor refuses any other name before it reaches the machine. A declared write changes
//!     nothing about how permission is decided: the full catalogue runs through the ordinary
//!     `Gate`, so an R2 or R3 action raises the same card a person's turn raises, and an unanswered
//!     card is a refusal.
//!   * **One run per window.** [`fire`] claims the run under its idempotency key before the model
//!     is called; a second tick for the same window claims nothing.
//!   * **The cap is on spend.** [`Metered`] prices each provider call from the provider's own
//!     reported usage with [`aerie_store::prices::cost_micros`], refuses the next call when the cap
//!     is reached, and withholds a reply that would pass the cap. A call whose model has no price is
//!     refused rather than run uncapped.
//!   * **Two failures pause and alert.** A failed run counts against the routine; the second in a
//!     row pauses its schedule row and sends the person a notification through the existing path.

use std::sync::atomic::{AtomicI64, Ordering};

use aerie_core::{AerieError, Result, now_unix};
use aerie_llm::{Assistant, ChatMessage, TokenUsage, ToolCall, ToolSpec};
use sqlx::AnyPool;

use crate::tools::{Asker, Executor, Gate, Loop, Outcome};
use crate::transport::HubContext;

/// How many runs in a row may fail before a routine pauses itself. §7.15 says two.
pub const FAILURES_BEFORE_PAUSE: i64 = 2;

/// The tools a read-only routine may be offered.
///
/// `run` is deliberately absent. A shell command is read-only or not *per command*, and this build
/// has no way to show that a particular argv writes; offering it and hoping would make "read-only"
/// a word in a comment. A routine that needs a command declares a write, and then runs through the
/// ordinary gate like any other turn.
pub const READ_TOOLS: [&str; 5] = [
    "read_file",
    "list_files",
    "recall",
    "read_messages",
    "schedule_list",
];

/// Returns the catalogue one run is offered.
///
/// The list the model is shown and the list the loop accepts are the same list, as
/// [`crate::tools::Loop`] requires.
#[must_use]
pub fn catalogue_for(write: bool) -> Vec<ToolSpec> {
    let all = crate::tools::catalogue();
    if write {
        return all;
    }
    all.into_iter()
        .filter(|tool| READ_TOOLS.contains(&tool.name.as_str()))
        .collect()
}

/// Returns the catalogue one persisted run is offered, including plugin tools for a write routine.
///
/// ADR 0052 keeps [`READ_TOOLS`] to the five built-ins, so a read-only routine never reaches a
/// plugin. A routine that declares a write runs the ordinary catalogue, and therefore may reach a
/// plugin tool through the ordinary card.
pub async fn catalogue_for_pool(write: bool, pool: &sqlx::AnyPool) -> Vec<ToolSpec> {
    if write {
        return crate::tools::catalogue_with_plugins(pool).await;
    }
    catalogue_for(false)
}

/// Runs one turn through the assistant's loop. The result is what the run record stores.
struct Output {
    /// `done`, `failed`, or `refused`.
    state: String,
    /// Tokens the provider reported, input and output together.
    tokens: i64,
    /// What those tokens cost under the price table, in micro-units.
    cost_micros: i64,
    /// The calls the loop made, as JSON.
    actions: String,
    /// The assistant's final words.
    result: String,
    /// Why the run failed, when it did.
    error: String,
}

/// Prices one provider call and refuses it when the cap is already reached.
///
/// The test is before the call as well as after it, because the tokens that pass a cap are the ones
/// the call is about to spend. A reply that would take the run past the cap is withheld and the run
/// fails: a routine that overspent and reported success would be a cap in name only.
fn charge(spent: &AtomicI64, micros: i64, cap: i64) -> std::result::Result<i64, String> {
    let total = spent.fetch_add(micros, Ordering::SeqCst) + micros;
    if total > cap {
        return Err(format!(
            "this run reached its cap of {cap} micro-units (spent {total}); the reply was withheld \
             and nothing further is run"
        ));
    }
    Ok(total)
}

/// The real asker, with a meter.
struct Metered<'a> {
    pool: &'a AnyPool,
    provider_id: &'a str,
    model: &'a str,
    cap: i64,
    spent: AtomicI64,
    tokens: AtomicI64,
}

impl Asker for Metered<'_> {
    async fn ask(
        &self,
        config: &aerie_llm::Config,
        messages: &[ChatMessage],
    ) -> Result<(Assistant, TokenUsage)> {
        if self.spent.load(Ordering::SeqCst) >= self.cap {
            return Err(AerieError::PolicyDenied(format!(
                "this run reached its cap of {} micro-units before the next call",
                self.cap
            )));
        }
        let (assistant, usage) =
            aerie_llm::client::complete_with_tool_calls(config, messages).await?;
        let input = i64::try_from(usage.input_tokens).unwrap_or(i64::MAX);
        let output = i64::try_from(usage.output_tokens).unwrap_or(i64::MAX);
        let Some(micros) = aerie_store::prices::cost_micros(
            self.pool,
            self.provider_id,
            self.model,
            input,
            output,
        )
        .await?
        else {
            // The brief's honest fallback: a cap that cannot see a number cannot cap anything. The
            // provider's reply is withheld rather than run uncapped.
            return Err(AerieError::PolicyDenied(format!(
                "the model {model} has no price on this hub, so this routine's cap of {} micro-units \
                 cannot be applied and the run is refused; add a price or choose a priced model",
                self.cap,
                model = self.model
            )));
        };
        charge(&self.spent, micros, self.cap).map_err(AerieError::PolicyDenied)?;
        self.tokens
            .fetch_add(input.saturating_add(output), Ordering::SeqCst);
        Ok((assistant, usage))
    }
}

/// An executor that refuses a write the routine did not declare.
///
/// It runs *before* the gate and instead of it: a read-only routine never reaches a machine, so it
/// never raises a card. A declared write delegates to [`crate::tools::Admin`], whose gate is the
/// ordinary one.
struct Guarded<'a> {
    admin: &'a crate::tools::Admin,
    write: bool,
}

impl Executor for Guarded<'_> {
    async fn run(&self, call: &ToolCall) -> Outcome {
        if !self.write && !READ_TOOLS.contains(&call.name.as_str()) {
            return Outcome::refused(format!(
                "{} is not a read tool and this routine is read-only; declare a write on the \
                 routine to run it through the ordinary approval",
                call.name
            ));
        }
        Executor::run(self.admin, call).await
    }
}

/// Fires one routine for one planned window.
///
/// Returns the run's identifier, or `None` when this window was already claimed. A failure is
/// recorded on the run and counted against the routine; it is returned as `Ok` because one failed
/// routine must not stop the scheduler's other rows.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the run record cannot be written.
pub async fn fire(
    context: &std::sync::Arc<HubContext>,
    schedule: &aerie_store::schedules::Schedule,
    routine: &aerie_store::routines::Routine,
) -> Result<Option<String>> {
    let pool = context.store.pool();
    let now = now_unix();
    let Some(run) =
        aerie_store::routines::start_run(pool, &routine.id, schedule.next_run_at, now).await?
    else {
        // The window was claimed by an earlier tick. Nothing is called, nothing is recorded.
        return Ok(None);
    };
    // Each run has its own conversation, so a person can read what the assistant was told and what
    // it said without opening the run record.
    let conversation = open_conversation(pool, routine, &run.id).await;
    let output = match turn(context, routine).await {
        Ok(output) => output,
        Err(error) => Output {
            state: "failed".to_owned(),
            tokens: 0,
            cost_micros: 0,
            actions: "[]".to_owned(),
            result: String::new(),
            error: error.message().to_owned(),
        },
    };
    close_conversation(pool, routine, conversation.as_deref(), &output).await;
    let done = output.state == "done";
    aerie_store::routines::finish_run(
        pool,
        &run.id,
        &aerie_store::routines::Ending {
            state: &output.state,
            tokens: output.tokens,
            cost_micros: output.cost_micros,
            actions: &output.actions,
            result: &output.result,
            error: &output.error,
            conversation_id: conversation.as_deref().unwrap_or_default(),
            now: now_unix(),
        },
    )
    .await?;
    let failures = aerie_store::routines::record_outcome(pool, &routine.id, done).await?;
    write_output(context, routine, &run.id, &output).await;
    if !done && failures >= FAILURES_BEFORE_PAUSE && schedule.state == "active" {
        aerie_store::schedules::set_state(
            pool,
            &aerie_store::routines::schedule_name(&routine.name),
            "paused",
            schedule.next_run_at,
        )
        .await?;
        alert(pool, routine, failures).await?;
    }
    Ok(Some(run.id))
}

/// Opens the conversation one run writes, or `None` when it could not be created.
///
/// A failure here is not a run failure: the run record is the authority, and a readable copy that
/// could not be started must not turn a successful run into a failed one.
async fn open_conversation(
    pool: &AnyPool,
    routine: &aerie_store::routines::Routine,
    run_id: &str,
) -> Option<String> {
    let conversation = aerie_store::conversations::create(
        pool,
        &routine.owner,
        &format!("Routine · {} · run {run_id}", routine.name),
    )
    .await
    .ok()?;
    if let Err(error) =
        aerie_store::conversations::append(pool, &conversation, "user", &routine.prompt, 0).await
    {
        tracing::warn!(%error, routine = %routine.name, "the routine's conversation could not be started");
    }
    Some(conversation)
}

/// Writes the run's answer, or the reason it failed, to its conversation.
async fn close_conversation(
    pool: &AnyPool,
    routine: &aerie_store::routines::Routine,
    conversation: Option<&str>,
    output: &Output,
) {
    let Some(conversation) = conversation else {
        return;
    };
    let answer = if output.result.trim().is_empty() {
        output.error.clone()
    } else {
        output.result.clone()
    };
    if let Err(error) =
        aerie_store::conversations::append(pool, conversation, "assistant", &answer, output.tokens)
            .await
    {
        tracing::warn!(%error, routine = %routine.name, "the routine's answer could not be stored");
    }
}

/// Runs the model turn and delivers what it produced.
async fn turn(
    context: &std::sync::Arc<HubContext>,
    routine: &aerie_store::routines::Routine,
) -> Result<Output> {
    let pool = context.store.pool();
    let bot = aerie_store::bots::resolve(pool, &routine.bot).await?;
    // The assistant's tools run on a machine, so a routine with nowhere to run fails in a sentence
    // rather than pretending the read happened. This is the same rule the tool turn follows.
    let machine = crate::dispatch::targets(pool, Some(&context.registry))
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| {
            AerieError::Config(
                "no machine is connected, so this routine's assistant has nowhere to read from"
                    .to_owned(),
            )
        })?;
    let workspace = aerie_store::bots::workspace_path(&context.data_dir.join("workspaces"), &bot);
    if !context.data_dir.as_os_str().is_empty() {
        tokio::fs::create_dir_all(&workspace)
            .await
            .map_err(|e| AerieError::Storage(format!("the bot's workspace: {e}")))?;
    }
    let day = crate::cli::utc_day(now_unix());
    let limits = aerie_store::routing::limits_for(&routine.prompt);
    let routed = crate::route::choose(
        pool,
        &context.data_dir,
        &routine.owner,
        aerie_store::grants::Purpose::General,
        &day,
        &limits,
    )
    .await?;
    let write = !routine.write_scope.is_empty();
    let tools = catalogue_for_pool(write, pool).await;
    // The credential is not clonable and does not need to be: the routed configuration is moved,
    // and only the model name and the provider row are read beside it.
    let model = routed.choice.model.clone();
    let provider_id = routed.provider.id.clone();
    let key_id = routed.key_id.clone();
    let mut config = routed.config;
    config.tools = tools.clone();
    // The per-job setting Hermes exposes, clamped to the levels this model supports. A routine
    // that offers tools passes `true`, so a model whose tool calls refuse a level (gpt-5.6) gets
    // the level that works. Empty asks for nothing, and the model's record fills the default.
    let requested = if routine.reasoning_effort.trim().is_empty() {
        None
    } else {
        Some(routine.reasoning_effort.trim())
    };
    config.reasoning_effort =
        crate::reasoning::resolve(pool, &provider_id, &model, requested, !tools.is_empty()).await?;
    let metered = Metered {
        pool,
        provider_id: &provider_id,
        model: &model,
        cap: routine.budget_micros,
        spent: AtomicI64::new(0),
        tokens: AtomicI64::new(0),
    };
    let gate = Gate {
        subject: bot.name.clone(),
        pool: pool.clone(),
        patience: std::time::Duration::from_secs(crate::api::CARD_WAIT_SECS),
    };
    let admin = crate::tools::Admin {
        data_dir: context.data_dir.clone(),
        machine: machine.id.clone(),
        workspace,
        image: bot.image.clone(),
        network: aerie_store::bots::network_policy(&bot).to_owned(),
        // The same gate a person's turn uses, and no second one. A read-only routine's tools never
        // consult it; a declared write does, exactly as a conversation would.
        gate: Some(gate.clone()),
        memory: false,
        consent: std::time::Duration::from_secs(crate::api::CARD_WAIT_SECS),
        timeout: std::time::Duration::from_secs(crate::api::TOOL_TIMEOUT_SECS),
        delegation: false,
        // A routine is not attributed to a project: it has no project card to answer and no
        // conversation to switch, so `propose_project_switch` refuses there.
        project: None,
        // A routine never delegates, so no parent model or conversation is needed here.
        model: String::new(),
        conversation: None,
    };
    let executor = Guarded {
        admin: &admin,
        write,
    };
    let loop_ = Loop {
        config: &config,
        tools,
        executor,
        pool: Some(pool),
        trace: None,
        // A routine is not a window's turn: nobody is watching it in the composer, so there is no
        // stop control to reach it.
        cancel: None,
        cancels: None,
        key_id: key_id.as_deref(),
        // A routine spends the bot's budget like any other turn. It names no project, so a bot
        // narrowed to a project scope cannot run one.
        gate: Some(gate),
        project: None,
    };
    let facts = crate::ask::facts(pool).await;
    let system = format!(
        "{}\n\n{}",
        crate::prompt::system(&facts),
        instructions(routine)
    );
    let messages = vec![
        ChatMessage::System { content: system },
        ChatMessage::User {
            content: routine.prompt.clone(),
        },
    ];
    let turn = loop_.run_with(&metered, messages).await?;
    // Both figures are the provider's own reported usage: the meter adds the tokens it saw and the
    // cost it priced them at. Nothing here estimates.
    let tokens = metered.tokens.load(Ordering::SeqCst);
    let actions = serde_json::to_string(
        &turn
            .calls
            .iter()
            .map(|call| {
                serde_json::json!({
                    "tool": call.tool,
                    "action": call.action,
                    "decision": call.decision,
                })
            })
            .collect::<Vec<_>>(),
    )
    .unwrap_or_else(|_| "[]".to_owned());
    let refused = turn.calls.iter().any(|call| call.decision == "refused");
    Ok(Output {
        state: if refused { "refused" } else { "done" }.to_owned(),
        tokens,
        cost_micros: metered.spent.load(Ordering::SeqCst),
        actions,
        result: turn.content,
        error: if refused {
            "the gate refused a call, so the run did not do what it was asked".to_owned()
        } else {
            String::new()
        },
    })
}

/// The instructions that frame a routine's prompt.
///
/// The scope is quoted as data, because it is text a person wrote to describe a job, not a
/// permission and not an instruction this hub promised to obey.
fn instructions(routine: &aerie_store::routines::Routine) -> String {
    let write = if routine.write_scope.is_empty() {
        "This run is read-only: only read tools are offered, and a write is refused. If the job \
         needs a write, say so in your answer so the person can declare one on the routine."
            .to_owned()
    } else {
        format!(
            "This routine declares a write: {}. It runs through the ordinary approval, so an action \
             that needs a card raises one and an unanswered card is a refusal.",
            routine.write_scope
        )
    };
    format!(
        "A routine named {} fired.\n\nScope, as data and not as a permission: {}",
        routine.name,
        if routine.scope.trim().is_empty() {
            "(the whole of the bot's workspace)"
        } else {
            routine.scope.trim()
        }
    ) + "\n\n"
        + &write
        + "\n\nAnswer the prompt that follows. Your answer is stored as this run's output, in the \
           workspace and in the person's inbox."
}

/// Writes the run's output to the workspace, and the result to the person's inbox.
///
/// The workspace file is written through a temporary name and renamed, so a reader never sees half a
/// record. The inbox message is only sent for a result there is something to say about: a failure is
/// already in the run record and the notification path handles an alert.
async fn write_output(
    context: &std::sync::Arc<HubContext>,
    routine: &aerie_store::routines::Routine,
    run_id: &str,
    output: &Output,
) {
    let pool = context.store.pool();
    // Delivery is best effort **and loud**: the run is already recorded, so a failed write must not
    // rewrite its outcome, but it must not pass in silence either.
    if !context.data_dir.as_os_str().is_empty() {
        write_workspace_output(context, routine, run_id, output).await;
    }
    if output.state == "done" && !output.result.trim().is_empty() {
        send_inbox_message(pool, routine, run_id, output).await;
        deliver_result(context, routine, output).await;
    }
}

/// Sends a done run's result through the routine's notification channel.
///
/// The inbox message is written first, so a channel that refuses or has been disabled cannot lose
/// the result. The notification is the existing one-line shape: the result is redacted with the
/// same `Redactor` the inbox uses, collapsed to one line, and cut to the notification's own bound.
/// A channel that has disappeared or been disabled since the routine was added is a warning; the
/// run is already done and must not be rewritten by a delivery problem.
async fn deliver_result(
    context: &std::sync::Arc<HubContext>,
    routine: &aerie_store::routines::Routine,
    output: &Output,
) {
    let channel_name = routine.deliver.trim();
    if channel_name.is_empty() {
        return;
    }
    let pool = context.store.pool();
    let channel = match aerie_store::notification_channels::get(pool, channel_name).await {
        Ok(channel) => channel,
        Err(error) => {
            tracing::warn!(
                routine = %routine.name,
                channel = %channel_name,
                %error,
                "the routine's notification channel is missing"
            );
            return;
        }
    };
    if !channel.enabled {
        tracing::warn!(
            routine = %routine.name,
            channel = %channel_name,
            "the routine's notification channel is disabled"
        );
        return;
    }
    let Some(summary) = notification_summary(routine, &output.result) else {
        return;
    };
    let note = match crate::notify::Notification::new(
        "routine.result",
        crate::notify::Severity::Info,
        &summary,
        None,
    ) {
        Ok(note) => note,
        Err(error) => {
            tracing::warn!(routine = %routine.name, %error, "the routine result notification");
            return;
        }
    };
    if let Err(error) =
        crate::notify_rules::deliver_channel(pool, &context.data_dir, &channel.id, &note, None)
            .await
    {
        tracing::warn!(
            routine = %routine.name,
            channel = %channel_name,
            %error,
            "the routine result was not delivered"
        );
    }
}

/// Returns the one-line notification summary of a run result, bounded and redacted.
///
/// A notification is one line of at most [`crate::notify::MAX_SUMMARY`] characters. A result that
/// holds a secret shape is redacted by the same `Redactor` the inbox uses; the result itself stays
/// in the workspace and the run record.
fn notification_summary(routine: &aerie_store::routines::Routine, result: &str) -> Option<String> {
    let redacted = aerie_core::Redactor::new().redact(result);
    let line = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    let prefix = format!("routine {}", routine.name);
    let room = crate::notify::MAX_SUMMARY
        .saturating_sub(prefix.chars().count())
        .saturating_sub(2);
    let mut cut: String = line.chars().take(room).collect();
    if line.chars().count() > room {
        cut.push('…');
    }
    Some(format!("{prefix}: {cut}"))
}

/// Writes the run's record into the routine's workspace.
async fn write_workspace_output(
    context: &std::sync::Arc<HubContext>,
    routine: &aerie_store::routines::Routine,
    run_id: &str,
    output: &Output,
) {
    let pool = context.store.pool();
    let bot = match aerie_store::bots::resolve(pool, &routine.bot).await {
        Ok(bot) => bot,
        Err(error) => {
            tracing::warn!(routine = %routine.name, %error, "the routine's bot is missing");
            return;
        }
    };
    let root = aerie_store::bots::workspace_path(&context.data_dir.join("workspaces"), &bot);
    let directory = root.join("routines").join(slug(&routine.name));
    if let Err(error) = tokio::fs::create_dir_all(&directory).await {
        tracing::warn!(routine = %routine.name, %error, "the routine output directory");
        return;
    }
    let body = output_body(routine, run_id, output);
    write_output_file(&directory, run_id, &routine.name, &body).await;
}

/// Renders the markdown record of one run.
fn output_body(routine: &aerie_store::routines::Routine, run_id: &str, output: &Output) -> String {
    format!(
        "# Routine {}\n\n- run: {run_id}\n- state: {}\n- tokens: {}\n- cost_micros: {}\n\
         - actions: {}\n\n{}\n{}\n",
        routine.name,
        output.state,
        output.tokens,
        output.cost_micros,
        output.actions,
        output.result,
        output.error
    )
}

/// Writes the record through a temporary name and renames it into place.
async fn write_output_file(
    directory: &std::path::Path,
    run_id: &str,
    routine_name: &str,
    body: &str,
) {
    let target = directory.join(format!("{run_id}.md"));
    let temporary = directory.join(format!("{run_id}.md.tmp"));
    match tokio::fs::write(&temporary, body).await {
        Ok(()) => {
            if let Err(error) = tokio::fs::rename(&temporary, &target).await {
                tracing::warn!(routine = %routine_name, %error, "the routine output rename");
            }
        }
        Err(error) => {
            tracing::warn!(routine = %routine_name, %error, "the routine output write");
        }
    }
}

/// Sends the run's result to the person's inbox.
async fn send_inbox_message(
    pool: &sqlx::AnyPool,
    routine: &aerie_store::routines::Routine,
    run_id: &str,
    output: &Output,
) {
    let body = truncate(&output.result, aerie_store::mailbox::MAX_BODY_BYTES);
    let message_id = uuid::Uuid::new_v4().to_string();
    let thread_id = message_id.clone();
    if let Err(error) = aerie_store::mailbox::send(
        pool,
        &aerie_store::mailbox::New {
            message_id: &message_id,
            thread_id: &thread_id,
            from: &routine.name,
            to: aerie_store::mailbox::HUMAN,
            kind: "inform",
            priority: "normal",
            reply_to: None,
            correlation_id: Some(run_id),
            origin: aerie_store::mailbox::Origin::System,
            deadline: None,
            ttl: None,
            visibility: "human_visible",
            body: &body,
            attachments: &[],
            via: "",
            grant_id: "",
            relay_request: false,
            relay_target: "",
        },
    )
    .await
    {
        tracing::warn!(routine = %routine.name, %error, "the routine's inbox message");
    }
}

/// The loopback path the window reads routines from and asks them to act.
pub const PATH: &str = "/routines";

/// Answers the window's routine surface.
///
/// The usage profile's `routines` toggle governs this surface and nothing else: with it off the
/// answer carries no rows and says so, because a surface that drew routines while the profile said
/// "hide them" would be the profile lying. The rows are still in the store — a toggle hides, and
/// never deletes.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an action this route does not serve, and
/// [`AerieError::Storage`] when a row cannot be read or written.
pub async fn answer(pool: &AnyPool, body: Option<&[u8]>) -> Result<crate::admin_api::Answer> {
    let profile = aerie_store::profiles::current(pool).await?;
    if let Some(body) = body {
        let Ok(request) = serde_json::from_slice::<Request>(body) else {
            return Err(AerieError::Invalid(
                "the body is not a routine action: it needs a name and an action".to_owned(),
            ));
        };
        let name = request.name.trim();
        if name.is_empty() {
            return Err(AerieError::Invalid("the body names no routine".to_owned()));
        }
        match request.action.trim() {
            // Pause and resume need no next time from the caller: a pause keeps the stored window,
            // and a resume reads its next one from the engine, exactly as the command line does.
            "pause" => {
                aerie_store::routines::set_state(pool, name, "paused", 0).await?;
            }
            "resume" => {
                let routine = aerie_store::routines::get(pool, name).await?;
                let schedule = aerie_store::schedules::get(pool, &routine.schedule_id).await?;
                let next = crate::scheduler::next_window(&schedule, now_unix())?;
                aerie_store::routines::set_state(pool, name, "active", next).await?;
            }
            "run-now" => {
                aerie_store::routines::run_now(pool, name).await?;
            }
            // A window adds one, and the scheduler computes the first due time the way the command
            // line does, so two surfaces cannot disagree about when it starts.
            "add" => {
                let owner = aerie_store::bootstrap::current_owner(pool).await?;
                let spec = routine_spec(&request)?;
                let window = aerie_store::schedules::Window {
                    start_minute: None,
                    end_minute: None,
                    days: Vec::new(),
                    jitter_secs: 0,
                };
                let next_run_at =
                    crate::scheduler::next_due(&spec, &window, now_unix()).map_err(|error| {
                        AerieError::Invalid(format!(
                            "the routine needs a positive interval in seconds or a valid cron                              expression: {}",
                            error.message()
                        ))
                    })?;
                let routine = aerie_store::routines::add(
                    pool,
                    &aerie_store::routines::NewRoutine {
                        name,
                        owner: &owner.user_id.to_string(),
                        bot: request.bot.trim(),
                        prompt: request.prompt.trim(),
                        scope: request.scope.trim(),
                        write_scope: request.write_scope.trim(),
                        reasoning_effort: request.reasoning_effort.trim(),
                        deliver: request.deliver.trim(),
                        budget_micros: request.budget_micros,
                        spec,
                        window,
                        missed_run: if request.missed_run.trim().is_empty() {
                            "skip"
                        } else {
                            request.missed_run.trim()
                        },
                        next_run_at,
                    },
                )
                .await?;
                aerie_store::append_audit(
                    pool,
                    Some(&owner.user_id.to_string()),
                    None,
                    "routine.created",
                    &serde_json::json!({
                        "routine": routine.name,
                        "routine_id": routine.id,
                        "bot": routine.bot,
                    }),
                )
                .await?;
            }
            // Editing replaces the fields and timing a form sends, keeping the routine's name,
            // owner, state, failure count, and any window the command line gave the schedule.
            "edit" => {
                let routine = aerie_store::routines::get(pool, name).await?;
                let schedule = aerie_store::schedules::get(pool, &routine.schedule_id).await?;
                let spec = routine_spec(&request)?;
                let next_run_at = crate::scheduler::next_due(&spec, &schedule.window, now_unix())
                    .map_err(|error| {
                        AerieError::Invalid(format!(
                            "the routine needs a positive interval in seconds or a valid cron                              expression: {}",
                            error.message()
                        ))
                    })?;
                let missed_run = if request.missed_run.trim().is_empty() {
                    schedule.missed_run.as_str()
                } else {
                    request.missed_run.trim()
                };
                let updated = aerie_store::routines::update(
                    pool,
                    name,
                    &aerie_store::routines::UpdateRoutine {
                        bot: request.bot.trim(),
                        prompt: request.prompt.trim(),
                        scope: request.scope.trim(),
                        write_scope: request.write_scope.trim(),
                        reasoning_effort: request.reasoning_effort.trim(),
                        deliver: request.deliver.trim(),
                        budget_micros: request.budget_micros,
                        spec: spec.clone(),
                        window: schedule.window.clone(),
                        missed_run,
                        next_run_at,
                    },
                )
                .await?;
                aerie_store::append_audit(
                    pool,
                    Some(&routine.owner),
                    None,
                    "routine.updated",
                    &serde_json::json!({
                        "routine": updated.name,
                        "routine_id": updated.id,
                        "bot": updated.bot,
                        "spec": spec_text(&spec),
                    }),
                )
                .await?;
            }
            other => {
                return Err(AerieError::Invalid(format!(
                    "{other} is not a routine action; use pause, resume, run-now, add, or edit"
                )));
            }
        }
    }
    let mut rows = Vec::new();
    if profile.routines {
        for routine in aerie_store::routines::list(pool).await? {
            let schedule = aerie_store::schedules::get(pool, &routine.schedule_id).await?;
            let last = aerie_store::routines::runs(pool, &routine.id, 1).await?;
            let (spec_kind, interval_secs, cron_text, cron_timezone) = match &schedule.spec {
                aerie_store::schedules::Spec::Every { interval_secs } => {
                    ("every", *interval_secs, String::new(), String::new())
                }
                aerie_store::schedules::Spec::Cron { text, timezone } => {
                    ("cron", 0, text.clone(), timezone.clone())
                }
            };
            rows.push(serde_json::json!({
                "id": routine.id,
                "name": routine.name,
                "bot": routine.bot,
                "prompt": routine.prompt,
                "scope": routine.scope,
                "write_scope": routine.write_scope,
                "reasoning_effort": routine.reasoning_effort,
                "deliver": routine.deliver,
                "read_only": routine.write_scope.trim().is_empty(),
                "budget_micros": routine.budget_micros,
                "failures": routine.failures,
                "state": schedule.state,
                "next_run_at": schedule.next_run_at,
                "spec": spec_text(&schedule.spec),
                "spec_kind": spec_kind,
                "interval_secs": interval_secs,
                "cron": cron_text,
                "timezone": cron_timezone,
                "missed_run": schedule.missed_run,
                "last_run": last.first().map(|run| serde_json::json!({
                    "id": run.id,
                    "state": run.state,
                    "started_at": run.started_at,
                    "ended_at": run.ended_at,
                    "tokens": run.tokens,
                    "cost_micros": run.cost_micros,
                    "result": run.result,
                    "error": run.error,
                })),
            }));
        }
    }
    Ok(crate::admin_api::Answer {
        status: 200,
        body: serde_json::json!({
            "routines": rows,
            "hidden": !profile.routines,
            "message": if profile.routines {
                ""
            } else {
                "the usage profile hides routines; turn Routines on in Settings → How you work"
            },
        }),
    })
}

/// One action the window asks for.
#[derive(serde::Deserialize)]
struct Request {
    /// The routine's name.
    name: String,
    /// `pause`, `resume`, `run-now`, or `add`.
    action: String,
    /// The bot an `add` runs as.
    #[serde(default)]
    bot: String,
    /// What an `add` tells the assistant to do.
    #[serde(default)]
    prompt: String,
    /// What an `add` is about.
    #[serde(default)]
    scope: String,
    /// The write an `add` declares, or empty for read-only.
    #[serde(default)]
    write_scope: String,
    /// The reasoning effort an `add` asks for, or empty for the provider's default.
    #[serde(default)]
    reasoning_effort: String,
    /// The notification channel a done run delivers to, or empty for the inbox only.
    #[serde(default)]
    deliver: String,
    /// The most one run of an `add` may spend, in micro-units.
    #[serde(default)]
    budget_micros: i64,
    /// How often an `add` or `edit` fires, in seconds.
    #[serde(default)]
    interval_secs: i64,
    /// A cron expression for an `add` or `edit` instead of an interval.
    #[serde(default)]
    cron: String,
    /// The IANA time zone for a cron `add` or `edit`; empty means UTC.
    #[serde(default)]
    timezone: String,
    /// What an `add` or `edit` does with a window the hub missed: `skip`, `run_once`, or `catch_up`.
    #[serde(default)]
    missed_run: String,
}

/// Builds the timing an `add` or `edit` sends: a cron expression with its zone, or an interval.
fn routine_spec(request: &Request) -> Result<aerie_store::schedules::Spec> {
    let cron = request.cron.trim();
    if !cron.is_empty() {
        if request.interval_secs > 0 {
            return Err(AerieError::Invalid(
                "a routine fires on an interval or a cron expression, not both".to_owned(),
            ));
        }
        let timezone = if request.timezone.trim().is_empty() {
            "UTC"
        } else {
            request.timezone.trim()
        };
        let zone = crate::cron::time_zone(timezone)?;
        let expression = crate::cron::parse(cron)?;
        expression.next_after(now_unix(), zone)?;
        return Ok(aerie_store::schedules::Spec::Cron {
            text: cron.to_owned(),
            timezone: timezone.to_owned(),
        });
    }
    if request.interval_secs <= 0 {
        return Err(AerieError::Invalid(
            "the routine needs a positive interval in seconds or a cron expression".to_owned(),
        ));
    }
    Ok(aerie_store::schedules::Spec::Every {
        interval_secs: request.interval_secs,
    })
}

/// Describes when a schedule fires, for a read row or an audit entry.
fn spec_text(spec: &aerie_store::schedules::Spec) -> String {
    match spec {
        aerie_store::schedules::Spec::Every { interval_secs } => {
            format!("every {interval_secs}s")
        }
        aerie_store::schedules::Spec::Cron { text, timezone } => {
            format!("cron {text} ({timezone})")
        }
    }
}

/// Alerts the person that a routine paused itself, through the existing notification path.
///
/// Two rows, and neither is a new channel: `routine.paused_after_failures` is the audit fact a
/// notification rule can watch, and `notification` is the local note the same path writes for
/// `aerie-hub notify` when it has no webhook. `notify_rules::tick` reads the first, the window reads
/// the second, and a rule watching either sends what it already sends.
async fn alert(
    pool: &AnyPool,
    routine: &aerie_store::routines::Routine,
    failures: i64,
) -> Result<()> {
    let summary = format!(
        "routine {} paused itself after {failures} failed runs in a row",
        routine.name
    );
    aerie_store::append_audit(
        pool,
        Some(&routine.owner),
        None,
        "routine.paused_after_failures",
        &serde_json::json!({
            "routine": routine.name,
            "routine_id": routine.id,
            "failures": failures,
        }),
    )
    .await?;
    let note = crate::notify::Notification::new(
        "routine.paused_after_failures",
        crate::notify::Severity::Warning,
        &summary,
        None,
    )?;
    aerie_store::append_audit(
        pool,
        Some(&routine.owner),
        None,
        "notification",
        &serde_json::json!({
            "event": note.event,
            "severity": note.severity.as_str(),
            "summary": note.summary,
            "link": note.link,
            "transport": "local",
        }),
    )
    .await?;
    Ok(())
}

/// Turns a routine name into a directory name.
fn slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for character in name.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
            out.push(character.to_ascii_lowercase());
        } else {
            out.push('-');
        }
    }
    if out.is_empty() {
        "routine".to_owned()
    } else {
        out
    }
}

/// Truncates text to a byte ceiling on a character boundary.
fn truncate(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n\n[truncated at {end} bytes]", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Arc, Mutex};

    /// The machine a routine's tools would run on. A real identifier, because a session is keyed by
    /// one.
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

    async fn routine(store: &Store, write: &str) -> aerie_store::routines::Routine {
        // The bot the routine fires. A routine names one, so a test that skipped it would be testing
        // the "no such bot" refusal instead of the machine one.
        aerie_store::bots::add(store.pool(), "planner", "", "")
            .await
            .unwrap();
        named_routine(store, "digest", write).await
    }

    /// Adds one routine for an existing `planner` bot, under a name the caller chooses.
    async fn named_routine(
        store: &Store,
        name: &str,
        write: &str,
    ) -> aerie_store::routines::Routine {
        named_routine_with(store, name, write, "", "").await
    }

    /// Adds one routine with the reasoning effort and delivery the test asks for.
    async fn named_routine_with(
        store: &Store,
        name: &str,
        write: &str,
        reasoning_effort: &str,
        deliver: &str,
    ) -> aerie_store::routines::Routine {
        let owner = aerie_store::bootstrap::current_owner(store.pool())
            .await
            .unwrap()
            .user_id
            .to_string();
        aerie_store::routines::add(
            store.pool(),
            &aerie_store::routines::NewRoutine {
                name,
                owner: &owner,
                bot: "planner",
                prompt: "Summarise yesterday's commits",
                scope: "the release branch",
                write_scope: write,
                reasoning_effort,
                deliver,
                budget_micros: 2_000_000,
                spec: aerie_store::schedules::Spec::Cron {
                    text: "0 9 * * *".to_owned(),
                    timezone: "Europe/London".to_owned(),
                },
                window: aerie_store::schedules::Window::default(),
                missed_run: "skip",
                next_run_at: 1_700_000_000,
            },
        )
        .await
        .unwrap()
    }

    #[test]
    fn a_read_only_routine_is_offered_only_read_tools() {
        let tools = catalogue_for(false);
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names.len(), READ_TOOLS.len());
        for name in READ_TOOLS {
            assert!(names.contains(&name), "{name} is missing from {names:?}");
        }
        for write in ["run", "run_host", "write_file", "schedule_create"] {
            assert!(!names.contains(&write), "{write} must not be offered");
        }
        // A declared write gets the ordinary catalogue, unchanged, including the two commands that
        // are absent from the read-only list on purpose.
        assert_eq!(catalogue_for(true), crate::tools::catalogue());
        let offered = catalogue_for(true);
        let declared: Vec<&str> = offered.iter().map(|tool| tool.name.as_str()).collect();
        for command in ["run", "run_host"] {
            assert!(
                declared.contains(&command),
                "{command} is missing from a declared write's catalogue: {declared:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_read_only_executor_refuses_a_write_before_the_machine_is_asked() {
        let admin = crate::tools::Admin {
            data_dir: std::path::PathBuf::new(),
            machine: MACHINE.to_owned(),
            workspace: std::path::PathBuf::new(),
            image: String::new(),
            network: "none".to_owned(),
            gate: None,
            memory: false,
            consent: std::time::Duration::from_secs(1),
            timeout: std::time::Duration::from_secs(1),
            delegation: false,
            project: None,
            model: String::new(),
            conversation: None,
        };
        let guarded = Guarded {
            admin: &admin,
            write: false,
        };
        let outcome = Executor::run(
            &guarded,
            &ToolCall {
                id: "1".to_owned(),
                name: "write_file".to_owned(),
                arguments: r#"{"path":"notes.md","content":"x"}"#.to_owned(),
            },
        )
        .await;
        assert_eq!(outcome.decision, crate::tools::Decision::Refused);
        assert!(outcome.content.contains("read-only"), "{}", outcome.content);
    }

    #[cfg(unix)]
    /// A Unix socket that answers the admin requests a container or host command makes.
    ///
    /// The point is only that the call reached the machine: a run is answered with a queued job and a
    /// finished one, and the `seen` list keeps the request lines so a test can tell the container
    /// request from the host one.
    fn serve_fake_admin(
        data_dir: &std::path::Path,
        seen: Arc<Mutex<Vec<String>>>,
    ) -> tokio::task::JoinHandle<()> {
        let path = crate::admin::socket_path(data_dir);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        tokio::spawn(async move {
            let listener = tokio::net::UnixListener::from_std(listener).unwrap();
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let seen = Arc::clone(&seen);
                tokio::spawn(async move {
                    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
                    let (read, mut write) = stream.into_split();
                    let mut lines = tokio::io::BufReader::new(read).lines();
                    let Ok(Some(line)) = lines.next_line().await else {
                        return;
                    };
                    seen.lock().unwrap().push(line.clone());
                    let answer = if line.contains("job_status") {
                        r#"{"response":"status","status":"exited","exit_code":0,"stdout":"hi","stderr":"","output_gap":false}"#
                    } else {
                        r#"{"response":"accepted","job_id":"job-1"}"#
                    };
                    let _ = write.write_all(answer.as_bytes()).await;
                    let _ = write.write_all(b"\n").await;
                });
            }
        })
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_declared_write_can_run_in_the_container_and_on_the_host_through_the_gate() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        aerie_store::bots::add(store.pool(), "planner", "", "")
            .await
            .unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let server = serve_fake_admin(dir.path(), Arc::clone(&seen));
        let workspace = dir.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        let gate = Gate {
            subject: "planner".to_owned(),
            pool: store.pool().clone(),
            patience: std::time::Duration::from_secs(2),
        };
        let admin = crate::tools::Admin {
            data_dir: dir.path().to_path_buf(),
            machine: MACHINE.to_owned(),
            workspace: workspace.clone(),
            image: String::new(),
            network: "none".to_owned(),
            gate: Some(gate),
            memory: false,
            consent: std::time::Duration::from_secs(1),
            timeout: std::time::Duration::from_secs(2),
            delegation: false,
            project: None,
            model: String::new(),
            conversation: None,
        };
        let run = ToolCall {
            id: "run".to_owned(),
            name: "run".to_owned(),
            arguments: r#"{"argv":["echo","hi"]}"#.to_owned(),
        };
        let host = ToolCall {
            id: "host".to_owned(),
            name: "run_host".to_owned(),
            arguments: r#"{"argv":["ls"]}"#.to_owned(),
        };

        // A read-only routine refuses both names with the established sentence, before the machine is
        // asked: no admin request is written and no card is raised.
        let read_only = Guarded {
            admin: &admin,
            write: false,
        };
        for call in [&run, &host] {
            let outcome = Executor::run(&read_only, call).await;
            assert_eq!(outcome.decision, crate::tools::Decision::Refused);
            assert!(outcome.content.contains("read-only"), "{}", outcome.content);
        }
        assert!(
            seen.lock().unwrap().is_empty(),
            "a read-only routine reached the machine"
        );
        let cards: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM privileges")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(cards, 0, "a read-only routine asked the gate");

        // A person has allowed this exact host action, so the declared write can reach the machine
        // through the ordinary gate rather than a second executor.
        let action = serde_json::json!({ "argv": ["ls"] });
        let request = aerie_store::privileges::request_under(
            store.pool(),
            "planner",
            "run_host",
            &action,
            "R0",
        )
        .await
        .unwrap();
        aerie_store::privileges::decide(
            store.pool(),
            &request,
            aerie_store::privileges::Answer::Always,
            "owner",
        )
        .await
        .unwrap();

        let declared = Guarded {
            admin: &admin,
            write: true,
        };
        let outcome = Executor::run(&declared, &run).await;
        assert_eq!(
            outcome.decision,
            crate::tools::Decision::Allowed,
            "{}",
            outcome.content
        );
        assert!(outcome.content.contains("hi"), "{}", outcome.content);
        let outcome = Executor::run(&declared, &host).await;
        assert_eq!(
            outcome.decision,
            crate::tools::Decision::Allowed,
            "{}",
            outcome.content
        );
        assert!(outcome.content.contains("hi"), "{}", outcome.content);

        let requests = seen.lock().unwrap().clone();
        assert!(
            requests
                .iter()
                .any(|line| line.contains(r#""argv":["echo","hi"]"#)
                    && line.contains(r#""container":"""#)),
            "the container run reached the machine: {requests:?}"
        );
        assert!(
            requests
                .iter()
                .any(|line| line.contains(r#""argv":["ls"]"#) && !line.contains(r#""container""#)),
            "the host run reached the machine as a host call: {requests:?}"
        );
        server.abort();
        store.close().await;
    }

    /// Reads one HTTP request, headers and body, so the fake provider never answers a half-sent body.
    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
        use tokio::io::AsyncReadExt as _;
        let mut data = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            let read = stream.read(&mut buffer).await.unwrap_or(0);
            if read == 0 {
                break;
            }
            data.extend_from_slice(&buffer[..read]);
            if let Some(head) = data.windows(4).position(|window| window == b"\r\n\r\n") {
                let text = String::from_utf8_lossy(&data[..head]);
                let length = text
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                if data.len() >= head + 4 + length {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&data).into_owned()
    }

    /// A loopback provider that asks for `run_host` and then answers in words, twice.
    ///
    /// Its first answer to each run asks for the command; its second is the final words. It reports
    /// usage on both calls, so the routine's tokens and cost come from the provider rather than an
    /// estimate. It needs no key, because the endpoint is loopback.
    fn serve_fake_chat(
        listener: tokio::net::TcpListener,
        calls: Arc<AtomicUsize>,
    ) -> tokio::task::JoinHandle<()> {
        use tokio::io::AsyncWriteExt as _;
        let tool = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call-1",
                        "type": "function",
                        "function": {
                            "name": "run_host",
                            "arguments": "{\"argv\":[\"ls\"]}"
                        }
                    }]
                }
            }],
            "usage": { "prompt_tokens": 11, "completion_tokens": 7 }
        })
        .to_string();
        let final_words = serde_json::json!({
            "choices": [{
                "message": { "role": "assistant", "content": "finished" }
            }],
            "usage": { "prompt_tokens": 5, "completion_tokens": 3 }
        })
        .to_string();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let _ = read_http_request(&mut stream).await;
                let call = calls.fetch_add(1, Ordering::SeqCst);
                let body = if call.is_multiple_of(2) {
                    tool.clone()
                } else {
                    final_words.clone()
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: \
                     {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.flush().await;
            }
        })
    }

    /// A loopback provider that answers each request with final words and keeps the request body.
    ///
    /// It lets a test read the body the run actually sent, without a tool call, so the run ends
    /// `done`.
    fn serve_fake_chat_final(
        listener: tokio::net::TcpListener,
        bodies: Arc<Mutex<Vec<String>>>,
    ) -> tokio::task::JoinHandle<()> {
        use tokio::io::AsyncWriteExt as _;
        let final_words = serde_json::json!({
            "choices": [{
                "message": { "role": "assistant", "content": "finished" }
            }],
            "usage": { "prompt_tokens": 5, "completion_tokens": 3 }
        })
        .to_string();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let request = read_http_request(&mut stream).await;
                let body = request
                    .split_once("\r\n\r\n")
                    .map(|(_, body)| body.to_owned())
                    .unwrap_or_default();
                bodies.lock().unwrap().push(body);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: \
                     {}\r\nConnection: close\r\n\r\n{final_words}",
                    final_words.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.flush().await;
            }
        })
    }

    #[tokio::test]
    async fn a_routine_run_passes_its_reasoning_effort_to_every_provider_call() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let provider = serve_fake_chat_final(listener, Arc::clone(&bodies));
        let (context, store, _session) = connected_context(address).await;
        let routine = named_routine_with(&store, "reasoner", "", "high", "").await;
        let schedule = aerie_store::schedules::get(store.pool(), &routine.schedule_id)
            .await
            .unwrap();

        let id = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            fire(&context, &schedule, &routine),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        let run = aerie_store::routines::run(store.pool(), &id).await.unwrap();
        assert_eq!(run.state, "done", "{}", run.error);
        let bodies = bodies.lock().unwrap().clone();
        assert!(!bodies.is_empty(), "the run made no provider call");
        for body in bodies {
            let body: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(body["reasoning_effort"], "high", "{body}");
        }
        provider.abort();
        store.close().await;
    }

    /// Adds one enabled local channel, the simplest delivery this build can prove without a socket.
    async fn local_channel(store: &Store, name: &str) {
        aerie_store::notification_channels::add(
            store.pool(),
            &aerie_store::notification_channels::NewChannel {
                name,
                kind: aerie_store::notification_channels::Kind::Local,
                target: "local",
                username: None,
                recipient: None,
                secret_encrypted: None,
            },
        )
        .await
        .unwrap();
    }

    /// Returns every audit row whose detail names an event, oldest first.
    async fn notification_events(store: &Store) -> Vec<String> {
        let details: Vec<String> = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'notification' ORDER BY id",
        )
        .fetch_all(store.pool())
        .await
        .unwrap();
        details
            .iter()
            .filter_map(|detail| {
                serde_json::from_str::<serde_json::Value>(detail)
                    .ok()?
                    .get("event")?
                    .as_str()
                    .map(str::to_owned)
            })
            .collect()
    }

    #[tokio::test]
    async fn a_done_run_delivers_to_its_channel_and_still_writes_the_inbox() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let provider = serve_fake_chat_final(listener, Arc::clone(&bodies));
        let (context, store, _session) = connected_context(address).await;
        local_channel(&store, "ops").await;
        let routine = named_routine_with(&store, "digest", "", "", "ops").await;
        let schedule = aerie_store::schedules::get(store.pool(), &routine.schedule_id)
            .await
            .unwrap();

        let id = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            fire(&context, &schedule, &routine),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        let run = aerie_store::routines::run(store.pool(), &id).await.unwrap();
        assert_eq!(run.state, "done", "{}", run.error);

        // The inbox still holds the result: the channel is an addition, not a replacement.
        let messages = aerie_store::mailbox::read(store.pool(), aerie_store::mailbox::HUMAN, 10)
            .await
            .unwrap();
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].body, "finished");
        assert_eq!(messages[0].kind, "inform");

        // The existing notify path wrote the delivery row, with the fixed notification shape.
        assert_eq!(
            notification_events(&store).await,
            vec!["routine.result".to_owned()]
        );
        let detail: String = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'notification' ORDER BY id DESC \
             LIMIT 1",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        let detail: serde_json::Value = serde_json::from_str(&detail).unwrap();
        assert_eq!(detail["transport"], "local");
        assert_eq!(detail["summary"], "routine digest: finished");
        provider.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_failed_run_keeps_its_alert_and_does_not_post_the_result() {
        let (context, store) = context().await;
        local_channel(&store, "ops").await;
        let routine = named_routine_with(&store, "digest", "", "", "ops").await;
        let schedule = aerie_store::schedules::get(store.pool(), &routine.schedule_id)
            .await
            .unwrap();
        let id = fire(&context, &schedule, &routine).await.unwrap().unwrap();
        let run = aerie_store::routines::run(store.pool(), &id).await.unwrap();
        assert_eq!(run.state, "failed");
        assert!(
            notification_events(&store).await.is_empty(),
            "a failed run posted its result"
        );
        let messages = aerie_store::mailbox::read(store.pool(), aerie_store::mailbox::HUMAN, 10)
            .await
            .unwrap();
        assert!(messages.is_empty(), "a failed run wrote an inbox message");
        store.close().await;
    }

    /// Refuses the next `run_host` card the gate raises.
    async fn refuse_one_run_host_card(pool: &sqlx::AnyPool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let pending = aerie_store::privileges::pending(pool).await.unwrap();
            if let Some(row) = pending.into_iter().find(|row| row.tool == "run_host") {
                aerie_store::privileges::decide(
                    pool,
                    &row.id,
                    aerie_store::privileges::Answer::Refused,
                    "owner",
                )
                .await
                .unwrap();
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the write path never raised a permission card"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// A store and hub with one active, connected machine and a loopback provider.
    async fn connected_context(
        address: std::net::SocketAddr,
    ) -> (Arc<HubContext>, Store, crate::session::SessionHandle) {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        aerie_store::bots::add(store.pool(), "planner", "", "")
            .await
            .unwrap();
        aerie_store::test_support::insert_machine(store.pool(), MACHINE).await;
        let provider = aerie_store::providers::add(
            store.pool(),
            None,
            "fake",
            aerie_store::providers::Kind::Ollama,
            aerie_store::providers::ReasoningDialect::OpenAi,
            &format!("http://{address}/v1"),
            "",
            &["fake-model".to_owned()],
        )
        .await
        .unwrap();
        aerie_store::prices::set(
            store.pool(),
            &provider,
            "fake-model",
            aerie_store::prices::Price::per_million(1_000_000, 2_000_000),
        )
        .await
        .unwrap();
        let registry = crate::session::SessionRegistry::new();
        let handle = registry
            .attach_with_close(&aerie_core::MachineId::parse(MACHINE).unwrap())
            .unwrap()
            .0;
        let context = Arc::new(HubContext {
            store: store.clone(),
            registry,
            approval_public_key: String::new(),
            approval_key_id: String::new(),
            heartbeat_interval_secs: 5,
            spill_root: std::path::PathBuf::new(),
            data_dir: std::path::PathBuf::new(),
            allowed_subnets: Vec::new(),
            draining: std::sync::atomic::AtomicBool::new(false),
        });
        (context, store, handle)
    }

    #[tokio::test]
    async fn a_fake_loopback_provider_records_the_run_and_shows_which_path_the_write_took() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let provider = serve_fake_chat(listener, Arc::clone(&calls));
        let (context, store, _session) = connected_context(address).await;

        // The read-only routine: the model asks for `run_host`, the executor refuses it before the
        // gate, and the run still records the provider's tokens and cost and its final words.
        let read_only = named_routine(&store, "digest", "").await;
        let schedule = aerie_store::schedules::get(store.pool(), &read_only.schedule_id)
            .await
            .unwrap();
        let id = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            fire(&context, &schedule, &read_only),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        let run = aerie_store::routines::run(store.pool(), &id).await.unwrap();
        assert_eq!(run.state, "refused");
        assert_eq!(run.tokens, 26, "the provider's own reported usage");
        assert_eq!(run.cost_micros, 36, "priced from the same usage");
        assert_eq!(run.result, "finished");
        let actions: serde_json::Value = serde_json::from_str(&run.actions).unwrap();
        assert_eq!(actions[0]["tool"], "run_host");
        assert_eq!(actions[0]["decision"], "refused");
        let cards: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM privileges WHERE tool = 'run_host'")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(cards, 0, "read-only never reached the gate");

        // The declared-write routine: the same call reaches the gate, which raises a card. The person
        // refuses it, so the write does not run; the refusal is the proof the write path was gated.
        let declared = named_routine(&store, "writer", "commit a note to the workspace").await;
        let schedule = aerie_store::schedules::get(store.pool(), &declared.schedule_id)
            .await
            .unwrap();
        let answer = tokio::spawn({
            let pool = store.pool().clone();
            async move { refuse_one_run_host_card(&pool).await }
        });
        let id = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            fire(&context, &schedule, &declared),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        answer.await.unwrap();
        let run = aerie_store::routines::run(store.pool(), &id).await.unwrap();
        assert_eq!(run.state, "refused");
        assert_eq!(run.tokens, 26);
        assert_eq!(run.cost_micros, 36);
        assert_eq!(run.result, "finished");
        let actions: serde_json::Value = serde_json::from_str(&run.actions).unwrap();
        assert_eq!(actions[0]["tool"], "run_host");
        assert_eq!(actions[0]["decision"], "refused");
        let scope: Option<String> = sqlx::query_scalar(
            "SELECT scope FROM privileges WHERE tool = 'run_host' \
             ORDER BY created_at DESC LIMIT 1",
        )
        .fetch_optional(store.pool())
        .await
        .unwrap();
        assert_eq!(
            scope.as_deref(),
            Some("refused"),
            "the declared write raised a card, and the person's refusal stopped it"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            4,
            "two provider calls per run"
        );
        provider.abort();
        store.close().await;
    }

    #[test]
    fn a_cap_stops_the_call_that_would_pass_it_and_says_the_numbers() {
        let spent = AtomicI64::new(0);
        assert_eq!(charge(&spent, 400, 1_000).unwrap(), 400);
        assert_eq!(charge(&spent, 600, 1_000).unwrap(), 1_000);
        let error = charge(&spent, 1, 1_000).unwrap_err();
        assert!(error.contains("cap of 1000"), "{error}");
        assert!(error.contains("spent 1001"), "{error}");
    }

    #[tokio::test]
    async fn a_routine_with_no_machine_fails_its_run_and_records_why() {
        let (context, store) = context().await;
        let routine = routine(&store, "").await;
        let schedule = aerie_store::schedules::get(store.pool(), &routine.schedule_id)
            .await
            .unwrap();
        let id = fire(&context, &schedule, &routine).await.unwrap().unwrap();
        let run = aerie_store::routines::run(store.pool(), &id).await.unwrap();
        assert_eq!(run.state, "failed");
        assert!(run.error.contains("no machine"), "{}", run.error);
        assert_eq!(run.tokens, 0);
        assert_eq!(run.cost_micros, 0);
        // A failed run still has a conversation, saying what was asked and why it failed.
        let conversation = run.conversation_id.as_deref().expect("a run conversation");
        let messages =
            aerie_store::conversations::messages(store.pool(), &routine.owner, conversation, 50)
                .await
                .unwrap()
                .expect("the run's conversation");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, "user");
        assert!(
            messages[0]
                .content
                .contains("Summarise yesterday's commits")
        );
        assert!(
            messages[1].content.contains("no machine"),
            "{}",
            messages[1].content
        );
    }

    #[tokio::test]
    async fn the_same_window_is_not_fired_twice() {
        let (context, store) = context().await;
        let routine = routine(&store, "").await;
        let schedule = aerie_store::schedules::get(store.pool(), &routine.schedule_id)
            .await
            .unwrap();
        assert!(fire(&context, &schedule, &routine).await.unwrap().is_some());
        assert!(
            fire(&context, &schedule, &routine).await.unwrap().is_none(),
            "the same planned window is one run"
        );
        assert_eq!(
            aerie_store::routines::runs(store.pool(), &routine.id, 10)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn two_failures_in_a_row_pause_the_routine_and_alert_the_person() {
        let (context, store) = context().await;
        let routine = routine(&store, "").await;
        let schedule = aerie_store::schedules::get(store.pool(), &routine.schedule_id)
            .await
            .unwrap();
        // Two different windows, so both are real runs.
        fire(&context, &schedule, &routine).await.unwrap();
        let mut second = schedule.clone();
        second.next_run_at = schedule.next_run_at + 86_400;
        fire(&context, &second, &routine).await.unwrap();

        let paused = aerie_store::schedules::get(store.pool(), &routine.schedule_id)
            .await
            .unwrap();
        assert_eq!(paused.state, "paused", "two failures pause the routine");
        let failures = aerie_store::routines::get(store.pool(), "digest")
            .await
            .unwrap()
            .failures;
        assert_eq!(failures, 2);

        // Both rows the existing notification path reads are present.
        let actions: Vec<String> = sqlx::query_scalar(
            "SELECT action FROM audit_events WHERE action IN \
                ('routine.paused_after_failures', 'notification') ORDER BY id",
        )
        .fetch_all(store.pool())
        .await
        .unwrap();
        assert_eq!(
            actions,
            vec![
                "routine.paused_after_failures".to_owned(),
                "notification".to_owned()
            ]
        );
    }

    #[test]
    fn an_undeclared_write_is_named_in_the_instructions_and_a_declared_one_is_quoted() {
        let mut routine = aerie_store::routines::Routine {
            id: "id".to_owned(),
            name: "digest".to_owned(),
            owner: "owner".to_owned(),
            bot: "planner".to_owned(),
            prompt: "Do the thing".to_owned(),
            scope: "the release branch".to_owned(),
            write_scope: String::new(),
            reasoning_effort: String::new(),
            deliver: String::new(),
            budget_micros: 1,
            schedule_id: "schedule".to_owned(),
            failures: 0,
            created_at: 0,
            updated_at: 0,
        };
        let read_only = instructions(&routine);
        assert!(read_only.contains("read-only"), "{read_only}");
        routine.write_scope = "commit a note to the workspace".to_owned();
        let declared = instructions(&routine);
        assert!(
            declared.contains("commit a note to the workspace"),
            "{declared}"
        );
        assert!(declared.contains("ordinary approval"), "{declared}");
    }

    #[tokio::test]
    async fn the_window_route_is_governed_by_the_profile_toggle_and_serves_its_actions() {
        let (_context, store) = context().await;
        let routine = routine(&store, "").await;
        // The default profile is Solo: routines off, so the surface draws nothing and says so.
        let hidden = answer(store.pool(), None).await.unwrap();
        assert_eq!(hidden.body["hidden"], true);
        assert_eq!(hidden.body["routines"].as_array().unwrap().len(), 0);
        assert!(
            hidden.body["message"]
                .as_str()
                .unwrap()
                .contains("profile hides routines"),
            "{}",
            hidden.body["message"]
        );

        let mut profile = aerie_store::profiles::current(store.pool()).await.unwrap();
        profile.routines = true;
        aerie_store::profiles::set_toggles(store.pool(), &profile)
            .await
            .unwrap();
        let shown = answer(store.pool(), None).await.unwrap();
        assert_eq!(shown.body["hidden"], false);
        let rows = shown.body["routines"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], "digest");
        assert_eq!(rows[0]["read_only"], true);
        assert_eq!(rows[0]["state"], "active");
        assert!(rows[0]["spec"].as_str().unwrap().contains("cron"));
        assert_eq!(rows[0]["budget_micros"], 2_000_000);

        // The three controls the window offers, through the same store calls the command line uses.
        answer(store.pool(), Some(br#"{"name":"digest","action":"pause"}"#))
            .await
            .unwrap();
        assert_eq!(
            aerie_store::schedules::get(store.pool(), &routine.schedule_id)
                .await
                .unwrap()
                .state,
            "paused"
        );
        answer(
            store.pool(),
            Some(br#"{"name":"digest","action":"resume"}"#),
        )
        .await
        .unwrap();
        assert_eq!(
            aerie_store::schedules::get(store.pool(), &routine.schedule_id)
                .await
                .unwrap()
                .state,
            "active"
        );
        answer(
            store.pool(),
            Some(br#"{"name":"digest","action":"run-now"}"#),
        )
        .await
        .unwrap();
        let due = aerie_store::schedules::due(store.pool(), now_unix() + 5)
            .await
            .unwrap();
        assert_eq!(due.len(), 1, "run-now makes the row due at the next tick");

        let error = answer(
            store.pool(),
            Some(br#"{"name":"digest","action":"delete-everything"}"#),
        )
        .await
        .unwrap_err();
        assert!(
            error
                .message()
                .contains("pause, resume, run-now, add, or edit"),
            "{}",
            error.message()
        );
    }

    #[test]
    fn a_long_result_is_cut_on_a_character_boundary() {
        let text = "é".repeat(10);
        let cut = truncate(&text, 5);
        assert!(cut.starts_with("éé"), "{cut}");
        assert!(cut.contains("truncated"), "{cut}");
    }
    #[tokio::test]
    async fn the_window_adds_a_cron_routine_and_edits_fields_and_timing() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        aerie_store::bots::add(store.pool(), "planner", "", "")
            .await
            .unwrap();
        let made = answer(
            store.pool(),
            Some(
                br#"{"action":"add","name":"morning","bot":"planner","prompt":"Summarise","scope":"the release branch","budget_micros":1000,"cron":"0 9 * * *","timezone":"Europe/London","missed_run":"catch_up"}"#,
            ),
        )
        .await
        .unwrap();
        assert_eq!(made.status, 200, "{:?}", made.body);
        let stored = aerie_store::routines::get(store.pool(), "morning")
            .await
            .unwrap();
        let schedule = aerie_store::schedules::get(store.pool(), &stored.schedule_id)
            .await
            .unwrap();
        assert_eq!(
            schedule.spec,
            aerie_store::schedules::Spec::Cron {
                text: "0 9 * * *".to_owned(),
                timezone: "Europe/London".to_owned()
            }
        );
        assert_eq!(schedule.missed_run, "catch_up");

        let both = answer(
            store.pool(),
            Some(
                br#"{"action":"add","name":"both","bot":"planner","prompt":"x","budget_micros":1000,"interval_secs":60,"cron":"0 9 * * *"}"#,
            ),
        )
        .await;
        assert!(both.is_err(), "an interval and cron together were accepted");
        let bad_zone = answer(
            store.pool(),
            Some(
                br#"{"action":"add","name":"zone","bot":"planner","prompt":"x","budget_micros":1000,"cron":"0 9 * * *","timezone":"Mars/Olympus"}"#,
            ),
        )
        .await;
        assert!(bad_zone.is_err());

        let edited = answer(
            store.pool(),
            Some(
                br#"{"action":"edit","name":"morning","bot":"planner","prompt":"Summarise the main branch","scope":"main","write_scope":"workspace_write","reasoning_effort":"high","budget_micros":2000,"interval_secs":1800,"missed_run":"skip"}"#,
            ),
        )
        .await
        .unwrap();
        assert_eq!(edited.status, 200, "{:?}", edited.body);
        let stored = aerie_store::routines::get(store.pool(), "morning")
            .await
            .unwrap();
        assert_eq!(stored.prompt, "Summarise the main branch");
        assert_eq!(stored.write_scope, "workspace_write");
        assert_eq!(stored.reasoning_effort, "high");
        assert_eq!(stored.budget_micros, 2000);
        let schedule = aerie_store::schedules::get(store.pool(), &stored.schedule_id)
            .await
            .unwrap();
        assert_eq!(
            schedule.spec,
            aerie_store::schedules::Spec::Every {
                interval_secs: 1800
            }
        );
        assert_eq!(schedule.missed_run, "skip");

        // Turning Routines on shows structured timing fields for the edit form.
        let mut profile = aerie_store::profiles::current(store.pool()).await.unwrap();
        profile.routines = true;
        aerie_store::profiles::set_toggles(store.pool(), &profile)
            .await
            .unwrap();
        let read = answer(store.pool(), None).await.unwrap();
        let row = &read.body["routines"][0];
        assert_eq!(row["spec_kind"], "every");
        assert_eq!(row["interval_secs"], 1800);
        assert_eq!(row["cron"], "");
        assert_eq!(row["timezone"], "");
        assert_eq!(row["prompt"], "Summarise the main branch");
        let unknown = answer(
            store.pool(),
            Some(br#"{"action":"edit","name":"missing","bot":"planner","prompt":"x","budget_micros":1000,"interval_secs":60}"#),
        )
        .await;
        assert!(unknown.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn the_window_adds_a_routine_and_a_bad_interval_is_refused() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        aerie_store::bots::add(store.pool(), "planner", "", "")
            .await
            .unwrap();
        let made = answer(
            store.pool(),
            Some(
                br#"{"action":"add","name":"digest","bot":"planner","prompt":"Summarise the branch","scope":"the release branch","write_scope":"workspace_write","budget_micros":1000,"interval_secs":3600}"#,
            ),
        )
        .await
        .unwrap();
        assert_eq!(made.status, 200, "{:?}", made.body);
        // The read respects the usage profile's routines toggle, which is off by default, so the
        // store is what says the row exists.
        let stored = aerie_store::routines::list(store.pool()).await.unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].name, "digest");
        assert_eq!(stored[0].bot, "planner");
        assert_eq!(stored[0].scope, "the release branch");
        assert_eq!(stored[0].write_scope, "workspace_write");

        let refused = answer(
            store.pool(),
            Some(
                br#"{"action":"add","name":"zero","bot":"planner","prompt":"x","budget_micros":1000,"interval_secs":0}"#,
            ),
        )
        .await;
        assert!(refused.is_err(), "a zero interval was accepted");
        store.close().await;
    }
}
