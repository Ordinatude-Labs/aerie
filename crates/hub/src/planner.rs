//! One planning step with a gate, and a bounded loop around it.
//!
//! The planner asks the model for one command at a time. The policy engine
//! decides on the command before anything runs. This build has no approval
//! flow, so a destructive or critical proposal is refused instead of queued.
//!
//! The loop is bounded in three ways: the step count, the poll count for one
//! job, and the output that returns to the model. Every executed step writes an
//! audit row, so the operator can see what the model proposed and why.

use std::path::Path;
use std::time::Duration;

use aerie_core::{AerieError, Result};
use aerie_llm::{Message, ToolCall};
use aerie_policy::{CapabilitySet, Classified, PolicyBundle, PolicyEngine, RiskClass};
use aerie_store::append_audit;
use serde::Deserialize;
use serde_json::json;
use sqlx::SqlitePool;

/// The number of output bytes that one step sends back to the model.
const OUTPUT_LIMIT: usize = 4 * 1024;

/// The pause between two job status polls.
const POLL_PAUSE: Duration = Duration::from_millis(200);

/// The most status polls that one job may take.
const POLL_LIMIT: u8 = 120;

/// The wall-clock limit for one planned command, in seconds.
const JOB_TIMEOUT_SECS: u64 = 300;

/// The most characters of a bad reply that the error carries.
const REPLY_LIMIT: usize = 200;

/// The state that one planning step needs.
#[derive(Debug)]
pub struct Context<'a> {
    /// The provider call path.
    pub provider: &'a crate::provider::Context<'a>,
    /// The store pool.
    pub pool: &'a SqlitePool,
    /// The data directory that holds the admin socket.
    pub data_dir: &'a Path,
}

/// One command that the model proposes.
///
/// Unknown fields are ignored, so a model that adds an explanation does not
/// break the step.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Proposal {
    /// The program and its arguments.
    pub argv: Vec<String>,
    /// The machine to run on. When absent, the caller's machine applies.
    #[serde(default)]
    pub machine: Option<String>,
    /// Why the model proposes this command.
    pub reason: String,
}

/// One proposal and the decision of the gate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Step {
    /// The proposal.
    pub proposal: Proposal,
    /// The risk class that the gate assigned.
    pub risk: RiskClass,
}

impl Step {
    /// Returns true when the proposal asks the loop to stop.
    ///
    /// A stop proposal carries an empty argument vector and risk class R0,
    /// because nothing runs.
    #[must_use]
    pub fn is_stop(&self) -> bool {
        self.proposal.argv.is_empty()
    }
}

/// Parses the reply of the model.
///
/// The reply must hold one JSON object and nothing else. One fenced code block
/// around the object is tolerated.
///
/// # Errors
///
/// Returns [`AerieError::Protocol`] when the reply is not one JSON object. The
/// message holds the first 200 characters of the reply.
pub fn parse(text: &str) -> Result<Proposal> {
    let body = strip_fence(text).unwrap_or_else(|| text.trim());
    serde_json::from_str(body).map_err(|_| {
        AerieError::Protocol(format!(
            "the planner reply is not one JSON object: {}",
            first_chars(text, REPLY_LIMIT)
        ))
    })
}

/// Classifies one proposal and refuses what this build cannot run.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] for an empty argument vector, for a
/// program name with a path separator, for a hard deny, and for an R2 or R3
/// action. An R2 or R3 action needs a per-action approval, and this build has
/// no approval flow.
pub fn gate(
    proposal: &Proposal,
    bundle: &PolicyBundle,
    capabilities: &CapabilitySet,
) -> Result<RiskClass> {
    let Some(program) = proposal.argv.first() else {
        return Err(AerieError::PolicyDenied(
            "the proposal has an empty argument vector".to_owned(),
        ));
    };
    if program.contains('/') || program.contains('\\') {
        return Err(AerieError::PolicyDenied(format!(
            "the program name {program} holds a path separator; use a bare program name"
        )));
    }
    let engine = PolicyEngine::new(bundle, capabilities);
    match engine.classify(&proposal.argv)? {
        Classified::HardDeny(reason) => Err(AerieError::PolicyDenied(format!(
            "the policy engine refuses this command: {reason}"
        ))),
        Classified::Class(risk) if risk.always_needs_approval() => {
            Err(AerieError::PolicyDenied(format!(
                "this command is {} and needs a per-action approval, and this build has no approval flow",
                risk.label()
            )))
        }
        Classified::Class(risk) => Ok(risk),
    }
}

/// Takes one planning step and returns the gated proposal.
///
/// The step sends the goal, the enrolled machines, and the reply shape to the
/// model. It parses the reply and applies the gate. It never runs anything.
///
/// # Errors
///
/// Returns an error from the store, from the provider call, from [`parse`], or
/// from [`gate`].
pub async fn step(context: &Context<'_>, goal: &str, machine: &str) -> Result<Step> {
    step_with(context, goal, machine, &[]).await
}

/// Runs a bounded planning loop and returns every step that it took.
///
/// The loop takes a step, queues an allowed command over the admin channel,
/// polls the job until it is terminal, and sends the output back as a tool
/// result. It stops when the model answers with an empty argument vector or
/// when `max_steps` steps are done.
///
/// # Errors
///
/// Returns an error from [`step_with`], from the admin channel, from the
/// audit log, or when a job does not reach a terminal state within
/// [`POLL_LIMIT`] polls.
pub async fn run(
    context: &Context<'_>,
    goal: &str,
    machine: &str,
    max_steps: u8,
) -> Result<Vec<Step>> {
    let mut steps: Vec<Step> = Vec::new();
    let mut history: Vec<Message> = Vec::new();
    while steps.len() < usize::from(max_steps) {
        let step = step_with(context, goal, machine, &history).await?;
        if step.is_stop() {
            steps.push(step);
            break;
        }
        let target = step
            .proposal
            .machine
            .clone()
            .unwrap_or_else(|| machine.to_owned());
        let job_id = queue(context, &target, &step.proposal.argv).await?;
        append_audit(
            context.pool,
            None,
            Some(&target),
            "planner.step",
            &json!({
                "job_id": job_id,
                "risk_class": step.risk.as_str(),
                "reason": step.proposal.reason,
            }),
        )
        .await?;
        tracing::info!(
            job_id = %job_id,
            machine_id = %target,
            risk_class = step.risk.as_str(),
            "planner step queued"
        );
        let output = wait(context, &job_id).await?;
        let call_id = format!("planner-{}", steps.len() + 1);
        history.push(Message::Assistant {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: call_id.clone(),
                name: "run".to_owned(),
                arguments: json!({ "argv": step.proposal.argv }).to_string(),
            }],
        });
        history.push(Message::Tool {
            tool_call_id: call_id,
            content: truncate(&output, OUTPUT_LIMIT),
        });
        steps.push(step);
    }
    Ok(steps)
}

/// Takes one planning step with the earlier steps in the message history.
async fn step_with(
    context: &Context<'_>,
    goal: &str,
    machine: &str,
    history: &[Message],
) -> Result<Step> {
    let machines = machine_list(context.pool).await?;
    let mut messages = Vec::with_capacity(history.len() + 2);
    messages.push(Message::System {
        content: prompt(goal, machine, &machines),
    });
    messages.push(Message::User {
        content: goal.to_owned(),
    });
    messages.extend_from_slice(history);
    let reply = crate::provider::call(context.provider, &messages).await?;
    let proposal = parse(&reply)?;
    if proposal.argv.is_empty() {
        return Ok(Step {
            proposal,
            risk: RiskClass::R0,
        });
    }
    let bundle = PolicyBundle::from_json(crate::cli::DEFAULT_POLICY_BUNDLE)?;
    let capabilities = CapabilitySet::baseline();
    let risk = gate(&proposal, &bundle, &capabilities)?;
    Ok(Step { proposal, risk })
}

/// Queues one command over the admin channel and returns the job identifier.
async fn queue(context: &Context<'_>, machine: &str, argv: &[String]) -> Result<String> {
    let request = crate::admin::Request::Run {
        machine: machine.to_owned(),
        argv: argv.to_vec(),
        cwd: ".".to_owned(),
        timeout_secs: JOB_TIMEOUT_SECS,
        approval: None,
    };
    match crate::admin::call(context.data_dir, &request).await? {
        crate::admin::Response::Accepted { job_id } => Ok(job_id),
        crate::admin::Response::Rejected { code, message } => Err(refusal(&code, &message)),
        other => Err(AerieError::Protocol(format!(
            "the listener sent an unexpected answer: {other:?}"
        ))),
    }
}

/// Polls one job until it is terminal and returns the status and the output.
///
/// The loop stops after [`POLL_LIMIT`] polls, so a job that never ends cannot
/// hold the planner forever.
async fn wait(context: &Context<'_>, job_id: &str) -> Result<String> {
    let request = crate::admin::Request::JobStatus {
        job: job_id.to_owned(),
    };
    for _ in 0..POLL_LIMIT {
        match crate::admin::call(context.data_dir, &request).await? {
            crate::admin::Response::Status {
                status,
                stdout,
                stderr,
                ..
            } => {
                if aerie_store::jobs::is_terminal(&status) {
                    return Ok(format!("status: {status}\n{stdout}{stderr}"));
                }
            }
            crate::admin::Response::Rejected { code, message } => {
                return Err(refusal(&code, &message));
            }
            other => {
                return Err(AerieError::Protocol(format!(
                    "the listener sent an unexpected answer: {other:?}"
                )));
            }
        }
        tokio::time::sleep(POLL_PAUSE).await;
    }
    Err(AerieError::Internal(format!(
        "job {job_id} did not reach a terminal state within {POLL_LIMIT} polls"
    )))
}

/// Rebuilds an error from an admin refusal, so the caller sees the same code.
fn refusal(code: &str, message: &str) -> AerieError {
    match code {
        "not_found" => AerieError::NotFound(message.to_owned()),
        "policy_denied" => AerieError::PolicyDenied(message.to_owned()),
        "invalid" => AerieError::Invalid(message.to_owned()),
        "busy" => AerieError::Busy(message.to_owned()),
        "cancelled" => AerieError::Cancelled(message.to_owned()),
        "config" => AerieError::Config(message.to_owned()),
        "storage" => AerieError::Storage(message.to_owned()),
        _ => AerieError::Internal(message.to_owned()),
    }
}

/// Returns the planner prompt.
///
/// The prompt holds the goal, the enrolled machines, and the exact reply
/// shape. It holds no secret and no path from the host.
fn prompt(goal: &str, machine: &str, machines: &[String]) -> String {
    let list = if machines.is_empty() {
        "none".to_owned()
    } else {
        machines.join(", ")
    };
    format!(
        "You are the Aerie planner. You propose one command at a time for an operator.\n\
         The goal is: {goal}\n\
         The default machine is {machine}. The enrolled machines are: {list}.\n\
         Answer with one JSON object and nothing else, in this shape: \
         {{\"argv\": [\"program\", \"arg\"], \"machine\": \"<machine id>\", \"reason\": \"<why>\"}}.\n\
         The argv holds a program and its arguments. The hub never uses a shell. \
         The first element must be a bare program name without a path separator. \
         Answer with an empty argv list when the goal is met or when no safe step exists.\n"
    )
}

/// Returns the enrolled machines, with their status, for the prompt.
async fn machine_list(pool: &SqlitePool) -> Result<Vec<String>> {
    let rows = aerie_store::jobs::list_machines(pool).await?;
    Ok(rows
        .into_iter()
        .map(|row| format!("{} ({})", row.id, row.status))
        .collect())
}

/// Returns the body of one fenced code block, when the reply is fenced.
fn strip_fence(text: &str) -> Option<&str> {
    let rest = text.trim().strip_prefix("```")?;
    let body = rest.split_once('\n')?.1.trim_end();
    Some(body.strip_suffix("```")?.trim())
}

/// Returns at most `limit` characters of the text, without its outer space.
fn first_chars(text: &str, limit: usize) -> String {
    text.trim().chars().take(limit).collect()
}

/// Cuts the text to `limit` bytes on a character boundary.
///
/// A long output gets a marker, so the model knows that the text is not
/// complete.
fn truncate(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    const MARKER: &str = "\n[truncated]";
    let mut end = limit.saturating_sub(MARKER.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{MARKER}", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proposal(parts: &[&str]) -> Proposal {
        Proposal {
            argv: parts.iter().map(|part| (*part).to_owned()).collect(),
            machine: None,
            reason: "test".to_owned(),
        }
    }

    fn bundle() -> PolicyBundle {
        PolicyBundle::from_json(crate::cli::DEFAULT_POLICY_BUNDLE).unwrap()
    }

    #[test]
    fn a_bare_object_parses() {
        let text = r#"{"argv":["uname","-a"],"machine":"m-1","reason":"kernel"}"#;
        let parsed = parse(text).unwrap();
        assert_eq!(parsed.argv, vec!["uname".to_owned(), "-a".to_owned()]);
        assert_eq!(parsed.machine.as_deref(), Some("m-1"));
        assert_eq!(parsed.reason, "kernel");
    }

    #[test]
    fn a_fenced_object_parses() {
        let text = "```json\n{\"argv\":[\"ls\"],\"reason\":\"list\"}\n```\n";
        let parsed = parse(text).unwrap();
        assert_eq!(parsed.argv, vec!["ls".to_owned()]);
        assert_eq!(parsed.machine, None);
    }

    #[test]
    fn garbage_is_a_protocol_error() {
        let error = parse("I will run ls for you.").unwrap_err();
        assert!(matches!(error, AerieError::Protocol(_)), "{error:?}");
        assert!(error.message().contains("I will run ls"), "{error}");
    }

    #[test]
    fn a_read_is_allowed() {
        let risk = gate(
            &proposal(&["uname", "-a"]),
            &bundle(),
            &CapabilitySet::baseline(),
        )
        .unwrap();
        assert_eq!(risk, RiskClass::R0);
    }

    #[test]
    fn a_hard_deny_is_refused() {
        let error = gate(
            &proposal(&["rm", "-rf", "/"]),
            &bundle(),
            &CapabilitySet::baseline(),
        )
        .unwrap_err();
        assert!(matches!(error, AerieError::PolicyDenied(_)), "{error:?}");
    }

    #[test]
    fn a_destructive_command_is_refused() {
        let error = gate(
            &proposal(&["rm", "-rf", "/opt/data/build"]),
            &bundle(),
            &CapabilitySet::baseline(),
        )
        .unwrap_err();
        assert!(matches!(error, AerieError::PolicyDenied(_)), "{error:?}");
        assert!(error.message().contains("destructive"), "{error}");
    }

    #[test]
    fn a_program_with_a_path_separator_is_refused() {
        let error = gate(
            &proposal(&["/usr/bin/uname"]),
            &bundle(),
            &CapabilitySet::baseline(),
        )
        .unwrap_err();
        assert!(matches!(error, AerieError::PolicyDenied(_)), "{error:?}");
    }

    #[test]
    fn a_long_output_is_cut_on_a_character_boundary() {
        let text = "é".repeat(OUTPUT_LIMIT);
        let cut = truncate(&text, OUTPUT_LIMIT);
        assert!(cut.len() <= OUTPUT_LIMIT, "{}", cut.len());
        assert!(cut.ends_with("[truncated]"));
    }
}
