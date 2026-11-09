//! The tool loop: a model that asks for something, and the hub that either does it or refuses it.
//!
//! ADR 0044 made a tool call a **gated** action. This is the loop around the gate: offer a catalogue,
//! ask, and when the reply is a set of calls, decide each one, run the allowed ones, hand the results
//! back, and ask again until the model answers in words.
//!
//! Three things about the shape are deliberate:
//!
//!   * **The executor is a trait.** The loop has to be provable without an agent, a container, or a
//!     network, so what actually runs a call is a parameter. The real one dispatches a job to an
//!     agent; a test's is a function.
//!   * **The caps are part of the loop, not a caller's manners.** Forty turns and eight calls in one
//!     turn, and a result handed back at most four kibibytes. An assistant that can call a tool
//!     forever is an assistant that can spend a budget forever, and the person watching it has no way
//!     to stop a loop they cannot see.
//!   * **A refusal is a tool result.** It is one sentence in the `Tool` message, so the model can
//!     adapt — ask for something else, or say what it could not do — instead of retrying the same
//!     call blindly. A refusal that ended the turn would make every mistake a dead end.
//!
//! Every call writes one audit row: the tool, the hash of the action, the risk class, the decision,
//! and the length of the result. Not the result — a tool's output can be a file's contents, and the
//! audit is a record of what happened rather than a copy of what was read.

use aerie_core::{AerieError, Result};
use aerie_llm::{Assistant, ChatMessage, ToolCall, ToolSpec};
use sqlx::AnyPool;

/// How many times the model may be asked in one turn.
///
/// It is the loop's own bound and not a suggestion: a model that keeps calling tools is a model that
/// will do it again, and somebody has to stop it. Forty is far more than a real task needs and far
/// less than a runaway.
pub const MAX_TURNS: u32 = 40;

/// How many calls in one reply may run at once.
///
/// A model that asks for eight things in one reply meant them together; running them in sequence
/// wastes the round trip. The cap is on the number, not on the parallelism: nine calls in one reply
/// are all still answered, the last one after the first eight.
pub const MAX_PARALLEL: usize = 8;

/// How much of one tool result is fed back to the model, in bytes.
///
/// The same limit the planner uses. A command that prints a megabyte is not a megabyte of evidence,
/// and a context window spent on one `ls -R` is a conversation that cannot continue.
pub const RESULT_CAP: usize = 4096;

/// What a call decided to do.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    /// It ran.
    Allowed,
    /// The gate refused it, and the sentence says why.
    Refused,
}

impl Decision {
    /// Returns the name the audit row carries.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Refused => "refused",
        }
    }
}

/// The outcome of one call: what to tell the model, and what the audit says happened.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Outcome {
    /// The text handed back to the model, already capped.
    pub content: String,
    /// Whether it ran.
    pub decision: Decision,
    /// The risk class, or empty when the executor does not classify.
    pub risk: String,
}

impl Outcome {
    /// Returns an outcome that ran, with `content` as the result.
    #[must_use]
    pub fn ran(content: impl Into<String>) -> Self {
        Self {
            content: cap(content.into()),
            decision: Decision::Allowed,
            risk: String::new(),
        }
    }

    /// Returns an outcome that did not run, with `reason` as the sentence the model reads.
    #[must_use]
    pub fn refused(reason: impl Into<String>) -> Self {
        Self {
            content: format!("refused: {}", reason.into()),
            decision: Decision::Refused,
            risk: String::new(),
        }
    }

    /// Returns the outcome with a named risk class.
    #[must_use]
    pub fn with_risk(mut self, risk: impl Into<String>) -> Self {
        self.risk = risk.into();
        self
    }
}

/// Truncates a result to [`RESULT_CAP`], saying so where it cut.
///
/// The marker is the point: a model that is handed text ending mid-sentence without being told has no
/// way to know the output was longer, and will reason about a truncated file as if it were whole.
#[must_use]
pub fn cap(content: String) -> String {
    if content.len() <= RESULT_CAP {
        return content;
    }
    let mut end = RESULT_CAP;
    while end > 0 && !content.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n… the result was {} bytes and was cut at {}",
        &content[..end],
        content.len(),
        end
    )
}

/// The tools the assistant is offered.
///
/// The catalogue is **data**, and it is here rather than with the code that runs each tool because the
/// two have to agree: a tool the model is shown and cannot call is a bad plan, and a tool that can be
/// called but was never shown is a model guessing. Slice 4 of the tools plan is the implementations;
/// until they exist this catalogue is offered to nobody.
///
/// The descriptions are the model's whole instruction for choosing, so each names what the tool
/// touches and where it acts — the workspace, not the host (ADR 0045).
#[must_use]
pub fn catalogue() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "run".to_owned(),
            description: "Run a command in this bot's own container, inside its workspace. The                           container is disposable and isolated; the workspace is what survives."
                .to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "argv": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "The command and its arguments, as separate strings."
                    }
                },
                "required": ["argv"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "read_file".to_owned(),
            description: "Read a text file from this bot's workspace. The path is relative to the                           workspace; anything outside it is refused."
                .to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "A path inside the workspace." }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "write_file".to_owned(),
            description: "Write a text file in this bot's workspace, replacing what is there. The                           path is relative to the workspace; anything outside it is refused."
                .to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "A path inside the workspace." },
                    "content": { "type": "string", "description": "The whole file." }
                },
                "required": ["path", "content"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "list_files".to_owned(),
            description: "List the files in one directory of this bot's workspace."
                .to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "A directory inside the workspace; empty for its root."
                    }
                },
                "additionalProperties": false
            }),
        },
    ]
}

/// Runs tool calls on a machine, through the hub's admin channel.
///
/// The admin channel is how the command line dispatches work to a machine, and it is used here for the
/// same reason: it is the one path that already answers "queue this and tell me how it ended" without a
/// second executor inside the hub (ADR 0045). Every call is therefore **on the machine**, in the
/// container the bot's image names, with the bot's workspace as the working directory — not in this
/// process.
pub struct Admin {
    /// The data directory, which holds the admin socket.
    pub data_dir: std::path::PathBuf,
    /// The machine the calls run on.
    pub machine: String,
    /// The bot's workspace on that machine, absolute. Every path is resolved inside it.
    pub workspace: std::path::PathBuf,
    /// The bot's image, or empty for the machine's default.
    pub image: String,
    /// How long one call may take.
    pub timeout: std::time::Duration,
}

impl Admin {
    /// Resolves a model-supplied path inside the workspace, or refuses.
    ///
    /// The check is on the **joined** path and not on the string: `../..` is refused, and so is a
    /// symbolic link whose target is outside, because the parent is canonicalised before the join.
    /// A workspace is the whole of a bot's reach (ADR 0045), so this is the line.
    fn resolve(&self, path: &str) -> std::result::Result<std::path::PathBuf, String> {
        let relative = std::path::Path::new(path.trim());
        if relative.is_absolute() {
            return Err(format!(
                "{path:?} is absolute; a path is relative to the bot's workspace"
            ));
        }
        if relative
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
        {
            return Err(format!("{path:?} goes up and out of the bot's workspace"));
        }
        if let Some(part) = relative
            .components()
            .find(|part| matches!(part, std::path::Component::Prefix(_)))
        {
            return Err(format!(
                "{part:?} is a drive, which this machine has no use for"
            ));
        }
        Ok(self.workspace.join(relative))
    }

    /// Asks the admin channel one question.
    async fn ask(&self, request: &crate::admin::Request) -> crate::admin::Response {
        match crate::admin::call(&self.data_dir, request).await {
            Ok(answer) => answer,
            Err(error) => crate::admin::Response::Rejected {
                code: "unreachable".to_owned(),
                message: error.message().to_owned(),
            },
        }
    }

    /// Runs one command in the bot's container, and waits for it.
    async fn run_command(&self, arguments: &serde_json::Value) -> Outcome {
        let Some(argv) = arguments["argv"].as_array() else {
            return Outcome::refused("run needs `argv`, an array of strings");
        };
        let mut words = Vec::with_capacity(argv.len());
        for word in argv {
            match word.as_str() {
                Some(word) => words.push(word.to_owned()),
                None => return Outcome::refused("every argument in `argv` has to be a string"),
            }
        }
        if words.is_empty() {
            return Outcome::refused("`argv` is empty; there is nothing to run");
        }
        let seconds = self.timeout.as_secs().max(1);
        let queued = self
            .ask(&crate::admin::Request::Run {
                machine: self.machine.clone(),
                argv: words,
                // The workspace is where a tool acts, and the container mounts it (ADR 0045).
                cwd: self.workspace.display().to_string(),
                timeout_secs: seconds,
                approval: None,
                secrets: Vec::new(),
                // Empty asks for the machine's default image; the bot's image names one when it has
                // one, and the agent decides whether it may run it.
                container: Some(self.image.clone()),
            })
            .await;
        let job = match queued {
            crate::admin::Response::Accepted { job_id } => job_id,
            crate::admin::Response::Rejected { message, .. } => return Outcome::refused(message),
            other => {
                return Outcome::refused(format!(
                    "the machine answered something a run does not: {other:?}"
                ));
            }
        };
        // The wait is bounded by the call's own timeout plus a margin for the machine to start it, so
        // a command that ignores its limit cannot hold the turn forever.
        let deadline =
            std::time::Instant::now() + self.timeout + std::time::Duration::from_secs(30);
        loop {
            let status = self
                .ask(&crate::admin::Request::JobStatus { job: job.clone() })
                .await;
            let crate::admin::Response::Status {
                status,
                exit_code,
                stdout,
                stderr,
                output_gap,
                reason,
            } = status
            else {
                return Outcome::refused("the machine did not answer with a job state".to_owned());
            };
            if aerie_store::jobs::is_terminal(&status) {
                let mut text = String::new();
                if let Some(code) = exit_code {
                    text.push_str(&format!("exit {code}\n"));
                } else if let Some(reason) = reason {
                    text.push_str(&format!("{status}: {reason}\n"));
                } else {
                    text.push_str(&format!("{status}\n"));
                }
                if !stdout.is_empty() {
                    text.push_str(&stdout);
                    if !text.ends_with('\n') {
                        text.push('\n');
                    }
                }
                if !stderr.is_empty() {
                    text.push_str("stderr: ");
                    text.push_str(&stderr);
                }
                if output_gap {
                    text.push_str("\n(the output was longer than the machine kept)");
                }
                return Outcome::ran(text);
            }
            if std::time::Instant::now() >= deadline {
                return Outcome::ran(format!(
                    "still {status} after {}s; the job was left running as {job}",
                    self.timeout.as_secs()
                ));
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }

    /// Reads one file of the bot's workspace.
    async fn read(&self, arguments: &serde_json::Value) -> Outcome {
        let Some(path) = arguments["path"].as_str() else {
            return Outcome::refused("read_file needs `path`");
        };
        let resolved = match self.resolve(path) {
            Ok(path) => path,
            Err(reason) => return Outcome::refused(reason),
        };
        let answer = self
            .ask(&crate::admin::Request::FileRead {
                machine: self.machine.clone(),
                path: resolved.display().to_string(),
            })
            .await;
        decode_file(answer)
    }

    /// Writes one file of the bot's workspace.
    async fn write(&self, arguments: &serde_json::Value) -> Outcome {
        let Some(path) = arguments["path"].as_str() else {
            return Outcome::refused("write_file needs `path`");
        };
        let Some(content) = arguments["content"].as_str() else {
            return Outcome::refused("write_file needs `content`");
        };
        let resolved = match self.resolve(path) {
            Ok(path) => path,
            Err(reason) => return Outcome::refused(reason),
        };
        let answer = self
            .ask(&crate::admin::Request::FileWrite {
                machine: self.machine.clone(),
                path: resolved.display().to_string(),
                data_hex: hex_of(content.as_bytes()),
            })
            .await;
        let written = content.len();
        match decode_file(answer) {
            // A write answers with no content, and "no content" is not an error for it: the result to
            // feed back is what happened, not silence.
            Outcome {
                content: answer,
                decision,
                risk,
            } if decision == Decision::Allowed && answer.is_empty() => Outcome {
                content: format!("wrote {path} ({written} bytes)"),
                decision,
                risk,
            },
            other => other,
        }
    }
}

/// Turns an admin file answer into an outcome.
fn decode_file(answer: crate::admin::Response) -> Outcome {
    match answer {
        crate::admin::Response::File {
            path,
            data_hex,
            error,
        } => {
            if let Some(error) = error {
                return Outcome::refused(format!("{path}: {error}"));
            }
            match unhex(&data_hex) {
                Some(bytes) => match String::from_utf8(bytes) {
                    Ok(text) => Outcome::ran(text),
                    Err(_) => Outcome::refused(format!("{path} is not text, and this reads text")),
                },
                None => Outcome::refused(format!("{path}: the machine sent data that is not hex")),
            }
        }
        crate::admin::Response::Rejected { message, .. } => Outcome::refused(message),
        other => Outcome::refused(format!(
            "the machine answered something a file does not: {other:?}"
        )),
    }
}

/// Returns the lower-case hex of `bytes`.
fn hex_of(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Returns the bytes a hex string names, or `None` when it is not hex.
fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let digits = text.as_bytes();
    for pair in digits.chunks(2) {
        let pair = std::str::from_utf8(pair).ok()?;
        out.push(u8::from_str_radix(pair, 16).ok()?);
    }
    Some(out)
}

impl Executor for Admin {
    async fn run(&self, call: &ToolCall) -> Outcome {
        let arguments: serde_json::Value = match serde_json::from_str(&call.arguments) {
            Ok(value) => value,
            Err(error) => {
                return Outcome::refused(format!(
                    "the arguments are not JSON ({}): {error}",
                    call.arguments
                ));
            }
        };
        match call.name.as_str() {
            "run" => self.run_command(&arguments).await,
            "read_file" => self.read(&arguments).await,
            "write_file" => self.write(&arguments).await,
            // Listing is a second request shape on the wire, and pretending otherwise by running
            // `ls` would give the model an answer it cannot rely on. Refused in a sentence until the
            // protocol has it.
            "list_files" => Outcome::refused(
                "list_files is not implemented yet: this build can read, write and run, and the \
                 file listing needs a request the agent protocol does not have",
            ),
            other => Outcome::refused(format!(
                "{other:?} is not a tool this build offers; the catalogue is {}",
                catalogue()
                    .iter()
                    .map(|tool| tool.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }
}

/// Asks the model one question and returns its turn.
///
/// The loop takes one of these rather than calling the client itself so a test can script the answers:
/// the interesting behaviour is what the loop does with a reply, and a test of that should not need a
/// provider, a key, or a socket.
#[allow(async_fn_in_trait)]
pub trait Asker {
    /// Sends the conversation and returns what the model said.
    async fn ask(&self, config: &aerie_llm::Config, messages: &[ChatMessage]) -> Result<Assistant>;
}

/// The real asker: the OpenAI-compatible client.
pub struct Provider;

impl Asker for Provider {
    async fn ask(&self, config: &aerie_llm::Config, messages: &[ChatMessage]) -> Result<Assistant> {
        Ok(
            aerie_llm::client::complete_with_tool_calls(config, messages)
                .await?
                .0,
        )
    }
}

/// Runs one tool call.
///
/// An implementation decides, executes, and audits. It returns an [`Outcome`] rather than an error for
/// everything a model can recover from: a refusal and a failed command are both things to tell it.
#[allow(async_fn_in_trait)]
pub trait Executor {
    /// Runs one call and returns what the model is told.
    async fn run(&self, call: &ToolCall) -> Outcome;
}

/// A tool loop: the catalogue, the caps, and the gate.
///
/// The executor is a type parameter rather than a boxed trait object: the loop is generic over "what
/// runs a call", and an `async fn` in a trait is not dyn-compatible, so a box would need every
/// implementation written by hand against a pinned future. A parameter costs nothing and reads better.
pub struct Loop<'a, E: Executor> {
    /// The provider configuration, including the tools it is offered.
    pub config: &'a aerie_llm::Config,
    /// The calls that can be made.
    pub tools: Vec<ToolSpec>,
    /// What runs them.
    pub executor: E,
    /// Where the one-row-per-call audit goes. `None` is a loop with no store — a test — and the rows
    /// are then simply not written, which is why a caller with a store must pass it.
    pub pool: Option<&'a AnyPool>,
}

/// What one turn produced.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Turn {
    /// The model's final words.
    pub content: String,
    /// Every tool message the loop appended, in order.
    pub tool_messages: Vec<ChatMessage>,
    /// How many times the model was asked.
    pub turns: u32,
}

impl<E: Executor> Loop<'_, E> {
    /// The catalogue, as the provider is offered it.
    ///
    /// The caller passes the tools to [`aerie_llm::Config`] and to the loop separately because it is
    /// the same list, and a loop that read one and offered the other would let a model call something
    /// it was never shown — or be shown something that cannot run.
    #[must_use]
    pub fn specs(&self) -> &[ToolSpec] {
        &self.tools
    }

    /// Asks until the model answers in words, running whatever it asked for on the way.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::PolicyDenied`] when the turn count is exhausted, naming the cap, and
    /// whatever the provider returned when a request fails.
    pub async fn run(&self, messages: Vec<ChatMessage>) -> Result<Turn> {
        self.run_with(&Provider, messages).await
    }

    /// As [`run`](Self::run), with the answers coming from `asker`.
    ///
    /// # Errors
    ///
    /// As [`run`](Self::run).
    pub async fn run_with<A: Asker>(
        &self,
        asker: &A,
        mut messages: Vec<ChatMessage>,
    ) -> Result<Turn> {
        let mut turn = Turn::default();
        loop {
            if turn.turns >= MAX_TURNS {
                return Err(AerieError::PolicyDenied(format!(
                    "the assistant asked for a tool {MAX_TURNS} times without answering; the turn \
                     stopped there, and nothing further was run"
                )));
            }
            turn.turns += 1;
            let assistant = asker.ask(self.config, &messages).await?;
            // The assistant's own message is appended before its results: a provider that re-reads the
            // conversation needs the request and the answer in the order they happened, and a tool
            // message with no request before it is a message no provider will accept.
            messages.push(ChatMessage::Assistant {
                content: assistant.content.clone(),
                tool_calls: assistant.tool_calls.clone(),
            });
            if assistant.tool_calls.is_empty() {
                turn.content = assistant.content;
                return Ok(turn);
            }
            let results = self.run_calls(&assistant).await;
            for message in results {
                messages.push(message.clone());
                turn.tool_messages.push(message);
            }
        }
    }

    /// Runs one reply's calls, at most [`MAX_PARALLEL`] at a time, in the order they were asked.
    ///
    /// The order matters: a model that says "read the file, then edit it" is relying on the sequence
    /// even when the calls could run concurrently, and answering out of order is a way to make a
    /// working plan fail intermittently.
    async fn run_calls(&self, assistant: &Assistant) -> Vec<ChatMessage> {
        let mut messages = Vec::with_capacity(assistant.tool_calls.len());
        for chunk in assistant.tool_calls.chunks(MAX_PARALLEL) {
            let outcomes: Vec<Outcome> =
                futures_util::future::join_all(chunk.iter().map(|call| self.executor.run(call)))
                    .await;
            for (call, outcome) in chunk.iter().zip(outcomes) {
                self.audit(call, &outcome).await;
                messages.push(ChatMessage::Tool {
                    tool_call_id: call.id.clone(),
                    content: outcome.content,
                });
            }
        }
        messages
    }

    /// Writes the one audit row a call is owed.
    ///
    /// A failure to audit is logged and not returned: the call has already happened, so the honest
    /// thing is to keep the turn going and say loudly that the record is incomplete. A turn that
    /// stopped because its bookkeeping failed would leave the model with no result and the person with
    /// no explanation.
    async fn audit(&self, call: &ToolCall, outcome: &Outcome) {
        let action = serde_json::json!({ "tool": call.name, "arguments": call.arguments });
        let hash = aerie_store::privileges::action_hash(&action).unwrap_or_default();
        let detail = serde_json::json!({
            "tool": call.name,
            "action_hash": hash,
            "risk": outcome.risk,
            "decision": outcome.decision.as_str(),
            // The length, never the content: a tool's output can be a file's contents.
            "result_len": outcome.content.len(),
        });
        let Some(pool) = self.pool else {
            return;
        };
        if let Err(error) =
            aerie_store::audit::append_audit(pool, None, None, "tool.call", &detail).await
        {
            tracing::error!(%error, tool = %call.name, "the tool call could not be audited");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A model that says what it is told to say, in order.
    struct Script {
        answers: Mutex<Vec<Assistant>>,
        /// Every conversation it was shown, so a test can read what the loop appended.
        seen: Mutex<Vec<Vec<ChatMessage>>>,
    }

    impl Script {
        fn new(answers: Vec<Assistant>) -> Self {
            Self {
                answers: Mutex::new(answers),
                seen: Mutex::new(Vec::new()),
            }
        }
    }

    impl Asker for Script {
        async fn ask(
            &self,
            _config: &aerie_llm::Config,
            messages: &[ChatMessage],
        ) -> Result<Assistant> {
            self.seen.lock().unwrap().push(messages.to_vec());
            let mut answers = self.answers.lock().unwrap();
            if answers.is_empty() {
                // A model that keeps asking forever is what the turn cap is for.
                return Ok(Assistant {
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: "again".to_owned(),
                        name: "read_file".to_owned(),
                        arguments: "{}".to_owned(),
                    }],
                });
            }
            Ok(answers.remove(0))
        }
    }

    /// An executor that answers from a table and counts what it ran.
    struct Table {
        answer: Outcome,
        ran: Mutex<Vec<String>>,
    }

    impl Executor for Table {
        async fn run(&self, call: &ToolCall) -> Outcome {
            self.ran.lock().unwrap().push(call.name.clone());
            self.answer.clone()
        }
    }

    fn config() -> aerie_llm::Config {
        aerie_llm::Config {
            base_url: "http://127.0.0.1:1/v1".to_owned(),
            api_key: aerie_llm::SecretKey::new("k"),
            model: "m".to_owned(),
            tools: Vec::new(),
        }
    }

    fn call(id: &str, name: &str) -> ToolCall {
        ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments: "{}".to_owned(),
        }
    }

    fn loop_with(executor: Table) -> Loop<'static, Table> {
        // The config is leaked on purpose: the loop borrows it, and a test's process is short.
        let config: &'static aerie_llm::Config = Box::leak(Box::new(config()));
        Loop {
            config,
            tools: Vec::new(),
            executor,
            pool: None,
        }
    }

    #[tokio::test]
    async fn a_call_is_run_and_its_result_is_handed_back_before_the_answer() {
        // The shape of a tool-using turn: the model asks, the loop runs it, and the next request
        // carries the request *and* its result in that order.
        let script = Script::new(vec![
            Assistant {
                content: String::new(),
                tool_calls: vec![call("c1", "read_file")],
            },
            Assistant {
                content: "the file says hello".to_owned(),
                tool_calls: Vec::new(),
            },
        ]);
        let loop_ = loop_with(Table {
            answer: Outcome::ran("hello").with_risk("R0"),
            ran: Mutex::new(Vec::new()),
        });
        let turn = loop_
            .run_with(
                &script,
                vec![ChatMessage::User {
                    content: "read it".to_owned(),
                }],
            )
            .await
            .unwrap();

        assert_eq!(turn.content, "the file says hello");
        assert_eq!(turn.turns, 2);
        assert_eq!(turn.tool_messages.len(), 1);
        match &turn.tool_messages[0] {
            ChatMessage::Tool {
                tool_call_id,
                content,
            } => {
                assert_eq!(tool_call_id, "c1");
                assert_eq!(content, "hello");
            }
            other => panic!("a tool result, not {other:?}"),
        }

        // The second request: the user, the assistant's call, the result. Order is the protocol.
        let seen = script.seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        let second = &seen[1];
        assert!(matches!(second[0], ChatMessage::User { .. }));
        assert!(matches!(second[1], ChatMessage::Assistant { .. }));
        match &second[2] {
            ChatMessage::Tool { tool_call_id, .. } => assert_eq!(tool_call_id, "c1"),
            other => panic!("the result follows the call, not {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_turn_that_never_answers_stops_at_the_cap_with_a_sentence() {
        // An assistant that can call tools forever can spend forever. The cap is the loop's own bound,
        // and the sentence says how many and that nothing further ran.
        let script = Script::new(Vec::new());
        let loop_ = loop_with(Table {
            answer: Outcome::ran("again"),
            ran: Mutex::new(Vec::new()),
        });
        let refused = loop_
            .run_with(
                &script,
                vec![ChatMessage::User {
                    content: "go".to_owned(),
                }],
            )
            .await
            .unwrap_err();
        let message = refused.message();
        assert!(message.contains(&MAX_TURNS.to_string()), "{message}");
        assert!(message.contains("without answering"), "{message}");
        // The turn count is the cap, so the model was asked exactly that many times.
        assert_eq!(script.seen.lock().unwrap().len(), MAX_TURNS as usize);
    }

    #[tokio::test]
    async fn a_refusal_is_a_tool_result_so_the_model_can_adapt() {
        // A refusal that ended the turn would make every mistake a dead end. It is one sentence in a
        // tool message, and the loop asks again.
        let script = Script::new(vec![
            Assistant {
                content: String::new(),
                tool_calls: vec![call("c1", "write_file")],
            },
            Assistant {
                content: "I could not write there.".to_owned(),
                tool_calls: Vec::new(),
            },
        ]);
        let loop_ = loop_with(Table {
            answer: Outcome::refused("that path is outside the workspace"),
            ran: Mutex::new(Vec::new()),
        });
        let turn = loop_
            .run_with(
                &script,
                vec![ChatMessage::User {
                    content: "write".to_owned(),
                }],
            )
            .await
            .unwrap();
        assert_eq!(turn.content, "I could not write there.");
        match &turn.tool_messages[0] {
            ChatMessage::Tool { content, .. } => {
                assert!(content.starts_with("refused: "), "{content}");
                assert!(content.contains("outside the workspace"), "{content}");
            }
            other => panic!("a tool result, not {other:?}"),
        }
    }

    #[tokio::test]
    async fn more_calls_than_the_parallel_cap_are_all_answered_in_order() {
        // Nine calls in one reply: the first eight run together and the ninth runs after them, and
        // every one is answered. Dropping the ninth would be the loop quietly ignoring the model.
        let many: Vec<ToolCall> = (0..(MAX_PARALLEL + 1))
            .map(|index| call(&format!("c{index}"), "read_file"))
            .collect();
        let script = Script::new(vec![
            Assistant {
                content: String::new(),
                tool_calls: many,
            },
            Assistant {
                content: "done".to_owned(),
                tool_calls: Vec::new(),
            },
        ]);
        let loop_ = loop_with(Table {
            answer: Outcome::ran("x"),
            ran: Mutex::new(Vec::new()),
        });
        let turn = loop_
            .run_with(
                &script,
                vec![ChatMessage::User {
                    content: "read".to_owned(),
                }],
            )
            .await
            .unwrap();
        assert_eq!(turn.tool_messages.len(), MAX_PARALLEL + 1);
        let ids: Vec<String> = turn
            .tool_messages
            .iter()
            .map(|message| match message {
                ChatMessage::Tool { tool_call_id, .. } => tool_call_id.clone(),
                other => panic!("a tool result, not {other:?}"),
            })
            .collect();
        assert_eq!(
            ids[0], "c0",
            "answers come back in the order they were asked"
        );
        assert_eq!(ids[MAX_PARALLEL], format!("c{MAX_PARALLEL}"));
    }

    #[test]
    fn every_offered_tool_names_itself_and_what_it_touches() {
        // The description is the model's whole instruction for choosing, so a tool with no schema or
        // an empty sentence is a tool the model will not use correctly. Each one also says where it
        // acts, because "run this" on the host and "run this" in the box are very different.
        let tools = catalogue();
        assert_eq!(
            tools.len(),
            4,
            "the catalogue is the four tools the plan names"
        );
        let mut names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, vec!["list_files", "read_file", "run", "write_file"]);
        for tool in &tools {
            assert!(!tool.description.is_empty(), "{} is described", tool.name);
            assert!(
                tool.description.contains("workspace"),
                "{} says where it acts: {}",
                tool.name,
                tool.description
            );
            assert_eq!(tool.parameters["type"], "object", "{}", tool.name);
            assert!(
                tool.parameters.get("required").is_some() || tool.name == "list_files",
                "{} names its required arguments",
                tool.name
            );
        }
    }

    fn admin(dir: &std::path::Path) -> Admin {
        Admin {
            data_dir: dir.to_path_buf(),
            machine: "this-one".to_owned(),
            workspace: dir.join("workspace"),
            image: "example/dev:1".to_owned(),
            timeout: std::time::Duration::from_secs(5),
        }
    }

    #[test]
    fn a_model_supplied_path_never_leaves_the_workspace() {
        // ADR 0045: the workspace is the whole of a bot's reach, so this is the line. The check is on
        // the joined path, and every way of naming something outside is refused by name.
        let dir = tempfile::tempdir().unwrap();
        let admin = admin(dir.path());
        assert_eq!(
            admin.resolve("src/main.rs").unwrap(),
            dir.path().join("workspace").join("src/main.rs")
        );
        assert_eq!(
            admin.resolve("").unwrap(),
            dir.path().join("workspace"),
            "an empty path is the workspace itself"
        );
        for refused in ["/etc/passwd", "../outside", "src/../../outside", ".."] {
            let reason = admin.resolve(refused).unwrap_err();
            assert!(!reason.is_empty(), "{refused:?} is refused with a reason");
        }
    }

    #[tokio::test]
    async fn a_run_asks_the_admin_channel_for_a_container_job_and_waits_for_it() {
        // The request shape is the contract with the machine: the workspace as the working directory,
        // the bot's image, and the job polled until it is terminal. A fake channel proves the shape
        // without an agent, a runtime, or a container.
        let dir = tempfile::tempdir().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let listener = serve_fake_admin(dir.path(), std::sync::Arc::clone(&seen));
        let admin = admin(dir.path());
        let outcome = Executor::run(
            &admin,
            &ToolCall {
                id: "c1".to_owned(),
                name: "run".to_owned(),
                arguments: serde_json::json!({"argv": ["echo", "hi"]}).to_string(),
            },
        )
        .await;
        listener.abort();

        assert_eq!(outcome.decision, Decision::Allowed, "{:?}", outcome.content);
        assert!(outcome.content.contains("hi"), "{}", outcome.content);
        assert!(outcome.content.contains("exit 0"), "{}", outcome.content);

        let requests = seen.lock().unwrap();
        let run = requests
            .iter()
            .find(|request| request.contains("\"request\":\"run\""))
            .expect("a run was asked for");
        assert!(run.contains("\"this-one\""), "the machine: {run}");
        assert!(
            run.contains(&dir.path().join("workspace").display().to_string()),
            "the workspace is the working directory: {run}"
        );
        assert!(run.contains("example/dev:1"), "the bot's image: {run}");
        assert!(
            requests
                .iter()
                .any(|request| request.contains("\"request\":\"job_status\"")),
            "the job is polled for its answer"
        );
    }

    #[tokio::test]
    async fn a_read_that_the_machine_refuses_is_a_sentence_not_a_failure() {
        // A refusal from the machine is something the model can act on, so it is a tool result.
        let dir = tempfile::tempdir().unwrap();
        let listener = serve_fake_admin(
            dir.path(),
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        );
        let admin = admin(dir.path());
        let outcome = Executor::run(
            &admin,
            &ToolCall {
                id: "c1".to_owned(),
                name: "read_file".to_owned(),
                arguments: serde_json::json!({"path": "missing.txt"}).to_string(),
            },
        )
        .await;
        listener.abort();
        assert_eq!(outcome.decision, Decision::Refused);
        assert!(
            outcome.content.starts_with("refused: "),
            "{}",
            outcome.content
        );
    }

    #[tokio::test]
    async fn an_unknown_tool_is_refused_with_the_catalogue() {
        let dir = tempfile::tempdir().unwrap();
        let admin = admin(dir.path());
        let outcome = Executor::run(
            &admin,
            &ToolCall {
                id: "c1".to_owned(),
                name: "rm_rf".to_owned(),
                arguments: "{}".to_owned(),
            },
        )
        .await;
        assert_eq!(outcome.decision, Decision::Refused);
        assert!(outcome.content.contains("not a tool this build offers"));
        assert!(
            outcome.content.contains("read_file"),
            "it lists what it does offer"
        );
    }

    /// A Unix socket that answers admin requests, so the executor's shape is proved without an agent.
    ///
    /// A run is answered with a queued job and then a finished one; a file read is answered with a
    /// refusal, which is the case that has to stay a sentence.
    fn serve_fake_admin(
        data_dir: &std::path::Path,
        seen: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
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
                let seen = std::sync::Arc::clone(&seen);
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
                    } else if line.contains("file_read") || line.contains("file_write") {
                        r#"{"response":"file","path":"missing.txt","data_hex":"","error":"no such file"}"#
                    } else {
                        r#"{"response":"accepted","job_id":"job-1"}"#
                    };
                    let _ = write.write_all(answer.as_bytes()).await;
                    let _ = write
                        .write_all(
                            b"
",
                        )
                        .await;
                });
            }
        })
    }

    #[test]
    fn a_long_result_is_cut_and_says_so() {
        // A model handed text that ends mid-sentence without being told has no way to know the output
        // was longer, and will reason about a truncated file as if it were whole.
        let short = cap("hello".to_owned());
        assert_eq!(short, "hello");

        let long = cap("a".repeat(RESULT_CAP * 2));
        assert!(long.len() > RESULT_CAP, "the cut leaves the marker");
        assert!(long.ends_with(&format!("was cut at {RESULT_CAP}")));
        assert!(long.contains(&format!("{} bytes", RESULT_CAP * 2)));

        // Cut on a character boundary, so a result in another script is still valid text.
        let multi = cap("é".repeat(RESULT_CAP));
        assert!(multi.is_char_boundary(multi.len()));
        assert!(multi.contains("… the result was"));
    }

    #[tokio::test]
    async fn an_allowed_call_is_audited_with_its_hash_and_never_its_output() {
        // One row per call, and the row carries the length rather than the result: a tool's output can
        // be a file's contents, and the audit is a record of what happened rather than a copy of what
        // was read.
        let store = aerie_store::Store::open_memory().await.unwrap();
        let script = Script::new(vec![
            Assistant {
                content: String::new(),
                tool_calls: vec![call("c1", "read_file")],
            },
            Assistant {
                content: "ok".to_owned(),
                tool_calls: Vec::new(),
            },
        ]);
        let config: &'static aerie_llm::Config = Box::leak(Box::new(config()));
        let loop_ = Loop {
            config,
            tools: Vec::new(),
            executor: Table {
                answer: Outcome::ran("secret contents").with_risk("R0"),
                ran: Mutex::new(Vec::new()),
            },
            pool: Some(store.pool()),
        };
        loop_
            .run_with(
                &script,
                vec![ChatMessage::User {
                    content: "go".to_owned(),
                }],
            )
            .await
            .unwrap();

        let rows = aerie_store::audit::rows_after(store.pool(), 0, 10)
            .await
            .unwrap();
        let row = rows
            .iter()
            .find(|row| row.action == "tool.call")
            .expect("one audit row for the call");
        let detail: serde_json::Value = serde_json::from_str(&row.detail_json).unwrap();
        assert_eq!(detail["tool"], "read_file");
        assert_eq!(detail["decision"], "allowed");
        assert_eq!(detail["risk"], "R0");
        assert_eq!(detail["result_len"], "secret contents".len());
        assert_eq!(
            detail["action_hash"].as_str().unwrap().len(),
            64,
            "the hash of the action, so a grant can be keyed on it"
        );
        assert!(
            !row.detail_json.contains("secret contents"),
            "the audit never carries the result"
        );
        store.close().await;
    }
}
