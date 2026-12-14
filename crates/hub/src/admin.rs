//! The local admin channel.
//!
//! The command line and the listener are separate processes. The first version
//! of `run` wrote a job row straight into the shared database, which works when
//! both processes are on one host and is wrong the moment a command line is not:
//! it needs the store, and the store is the hub's private state.
//!
//! The admin channel is a Unix socket in the data directory, mode `0600`, so the
//! operating system decides who may use it. It carries one JSON request and one
//! JSON response per connection, with one exception: a terminal request keeps
//! the connection open and exchanges [`PtyRequest`] and [`PtyEvent`] lines. It
//! never carries a secret: a job identifier is all a caller gets back.
//!
//! This is a local channel, not a remote one. A remote command line needs the
//! authenticated API, which is a later phase.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use aerie_core::{AerieError, MachineId, RequestId, Result};
use aerie_protocol::messages::Payload;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::transport::HubContext;

/// The socket file in the data directory.
pub const SOCKET_FILE: &str = "admin.sock";

/// The largest request that the channel accepts.
/// The largest request line that the admin channel accepts.
///
/// The channel is a `0600` Unix socket, so the caller is already the owner. The
/// limit is a guard against a runaway writer, not an authentication boundary, and
/// it has to be large enough for the largest thing the channel carries: a file
/// write, which travels as hex and so costs two bytes for each byte of the file.
/// The file tool's own cap is 1 MiB, which needs a little over 2 MiB of line, plus
/// the JSON around it.
const MAX_REQUEST: usize = 4 * 1024 * 1024;

/// The subtask a job carries, as the admin request names it.
///
/// The job is the subtask's process. The identifier is the attribution the agent copies into a
/// secret request, and the depth and budget are the subtask's own caps.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SubtaskRef {
    /// The subtask identifier.
    pub id: String,
    /// The subtask's depth, zero for work a person asked for.
    pub depth: i64,
    /// The subtask's model budget in millionths of a dollar, zero for no ceiling.
    pub budget_micros: i64,
}

/// One request from the command line.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "request", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// Queue a job on a machine.
    ///
    /// An empty `machine` asks the process that owns the sessions to choose the first machine that
    /// can take work. That is the form a trigger or a CLI uses when it cannot see the registry
    /// itself: the choice is made where the answer exists instead of guessed from a row's status.
    Run {
        /// The machine identifier, or empty to let the hub choose a connected machine.
        machine: String,
        /// The argument vector.
        argv: Vec<String>,
        /// The working directory on the machine.
        cwd: String,
        /// The wall-clock limit in seconds.
        timeout_secs: u64,
        /// The approval identifier for an action that needs one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval: Option<String>,
        /// The secrets the job declared it needs, as `<reference or -><:scope[:field]>`.
        ///
        /// A declaration and never a value: the owner answers each one when the job asks.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        secrets: Vec<String>,
        /// Run the job in a container. An empty string asks for the machine's
        /// default image; the agent decides whether it may.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        container: Option<String>,
        /// What the job may reach: `none`, `hub`, or `allowlist`. Absent is `none`, which is what every
        /// caller before this field meant.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        network: String,
        /// The subtask this job is the process of, when it is one.
        ///
        /// The job carries the identifier to the agent's secret request and to the lease, so the
        /// card can say which subtask asks. Depth and budget are the subtask's caps.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subtask: Option<SubtaskRef>,
        /// Who asked for the job, when a bot did. A subtask runs under the parent bot's identity.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        requested_by: Option<String>,
    },
    /// Ask a job to stop.
    Cancel {
        /// The job identifier.
        job: String,
    },
    /// Ask for the state of a job.
    JobStatus {
        /// The job identifier.
        job: String,
    },
    /// Close one machine's session and cancel its work.
    ///
    /// The command line revokes the machine in the store and then asks the
    /// serving process to close the socket, because the registry lives there and
    /// a revocation must not wait for the machine to disconnect.
    MachineEvict {
        /// The machine identifier.
        machine: String,
    },
    /// Cancel every running job and dispatch no new one.
    ///
    /// A stop carries no approval. Stopping is the safe direction, so it needs
    /// no step-up.
    FleetStop {
        /// Why the fleet is stopping.
        reason: String,
        /// The machine to stop. When absent, the stop is global.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
    },
    /// Dispatch jobs again.
    ///
    /// A release needs a step-up approval for the exact action, so a person
    /// cannot undo an emergency stop with one command.
    FleetRelease {
        /// The machine to release. When absent, the global hold is released.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
        /// The approval identifier for this release.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval: Option<String>,
    },
    /// Report the hold and the running jobs.
    FleetStatus {
        /// The machine to report. When absent, the report is global.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
    },
    /// Dispatch one pending task to a machine.
    TaskDispatch {
        /// The task identifier.
        task: String,
    },
    /// Collect the result of one dispatched task.
    TaskCollect {
        /// The task identifier.
        task: String,
    },
    /// Dispatch every pending child of one task that is done.
    TaskRelease {
        /// The parent task identifier.
        parent: String,
    },
    /// Open an interactive terminal on a machine.
    ///
    /// The answer to this request is a stream of [`PtyEvent`] lines, not one
    /// [`Response`]. The caller sends [`PtyRequest`] lines on the same
    /// connection after the request.
    PtyOpen {
        /// The machine identifier.
        machine: String,
        /// The program and its arguments. The transport carries one program.
        argv: Vec<String>,
        /// The working directory on the machine.
        cwd: String,
        /// Columns.
        cols: u16,
        /// Rows.
        rows: u16,
        /// True when the terminal takes no input.
        #[serde(default)]
        read_only: bool,
        /// The approval identifier for a command that needs one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval: Option<String>,
    },
    /// Close a terminal that this hub opened.
    PtyClose {
        /// The terminal identifier.
        terminal: String,
    },
    /// Open a desktop stream on a machine.
    ///
    /// The answer is a stream of [`DesktopEvent`] lines, not one [`Response`].
    /// The caller sends [`DesktopControl`] lines on the same connection after the
    /// request.
    ///
    /// This exists so that a deployment can split the interface from the agents:
    /// only the process that runs `serve` holds the machine sessions, so an `api`
    /// listener in another process reaches the desktop through here instead of
    /// finding an empty map (plan §7.49.102).
    DesktopOpen {
        /// The machine identifier.
        machine: String,
        /// The session identifier the store issued.
        session_id: String,
        /// The image format.
        image: String,
        /// The display, or the empty string for the main one.
        display: String,
        /// True when the session may send input to the machine.
        #[serde(default)]
        input: bool,
    },
    /// Read one file on a machine.
    FileRead {
        /// The machine identifier.
        machine: String,
        /// The path on the machine.
        path: String,
    },
    /// Write one file on a machine.
    FileWrite {
        /// The machine identifier.
        machine: String,
        /// The path on the machine.
        path: String,
        /// The new contents in hex.
        data_hex: String,
    },
    /// Spool a bot's computer up: run its container and keep it running.
    ///
    /// The machine decides whether it may run one, exactly as it does for a job. The answer carries
    /// the container's identifier, which is the only handle a stop has.
    ContainerStart {
        /// The machine identifier.
        machine: String,
        /// The bot whose computer this is.
        bot: String,
        /// The image, or empty for the machine's own default.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        image: String,
        /// What the container may reach, in the agent's words: `none` or `egress`.
        network: String,
        /// The bot's workspace on the machine, which is the container's only mount.
        workspace: String,
    },
    /// Stop one bot's computer by the identifier its start answered with.
    ContainerStop {
        /// The machine identifier.
        machine: String,
        /// The container identifier.
        container: String,
    },
    /// Ask whether a container is still running.
    ///
    /// This is what reconciliation asks when the hub starts: a row that says `awake` while the
    /// machine that ran the container has rebooted is a window claiming a computer that is gone.
    ContainerCheck {
        /// The machine identifier.
        machine: String,
        /// The container identifier.
        container: String,
    },
}

/// One response to the command line.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "response", rename_all = "snake_case", deny_unknown_fields)]
pub enum Response {
    /// The job is queued.
    Accepted {
        /// The job identifier.
        job_id: String,
    },
    /// The state of a job.
    Status {
        /// The status name.
        status: String,
        /// The exit code, when the process exited on its own.
        exit_code: Option<i32>,
        /// Standard output, tail only.
        stdout: String,
        /// Standard error, tail only.
        stderr: String,
        /// True when the output is known to be incomplete.
        output_gap: bool,
        /// Why the machine ended the job this way, when it said so.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// The state of a task.
    Task {
        /// The state name.
        state: String,
        /// The exit code, when the task ended with one.
        exit_code: Option<i32>,
        /// Standard output, tail only.
        stdout_tail: String,
        /// Standard error, tail only. A failure often explains itself here.
        stderr_tail: String,
        /// Why the task ended as it did, when a record says so.
        reason: Option<String>,
    },
    /// The children of the task are dispatched.
    Released {
        /// The job identifiers of the dispatched children, in creation order.
        job_ids: Vec<String>,
    },
    /// The state of the fleet.
    Fleet {
        /// True when the fleet is held.
        held: bool,
        /// Why the fleet is held. Empty when it is not.
        reason: String,
        /// When the hold was set, in Unix seconds. Zero when it is not held.
        since: i64,
        /// The jobs that are running now.
        running: u64,
        /// The machine that the report covers. Absent when it is global.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
    },
    /// The result of a file read or write.
    File {
        /// The path that the agent handled.
        path: String,
        /// The contents in hex. Empty for a write, and on a refusal.
        data_hex: String,
        /// The refusal text. Absent on success.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// The state of a bot's computer.
    Container {
        /// The container identifier. Empty when there is none.
        container_id: String,
        /// True when the container is running.
        running: bool,
    },
    /// The terminal is closed.
    Closed {
        /// The terminal identifier.
        terminal_id: String,
    },
    /// The request was refused.
    Rejected {
        /// A stable code, the same one that an error carries.
        code: String,
        /// A short explanation.
        message: String,
    },
}

/// One line that the hub sends on a terminal connection.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum PtyEvent {
    /// The terminal is ready.
    Opened {
        /// The terminal identifier.
        terminal_id: String,
    },
    /// One chunk of terminal output.
    Output {
        /// The output in hex.
        data_hex: String,
    },
    /// The terminal ended.
    Closed {
        /// The exit code when the process exited on its own.
        exit_code: Option<i32>,
    },
    /// The terminal failed.
    Error {
        /// The reason, in text for the user.
        message: String,
    },
    /// The terminal did not open.
    Rejected {
        /// A stable code, the same one that an error carries.
        code: String,
        /// A short explanation.
        message: String,
    },
}

/// One line that the caller sends on a terminal connection.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "control", rename_all = "snake_case", deny_unknown_fields)]
pub enum PtyRequest {
    /// Bytes for the terminal.
    Input {
        /// The bytes in hex.
        data_hex: String,
    },
    /// A new window size.
    Resize {
        /// Columns.
        cols: u16,
        /// Rows.
        rows: u16,
    },
    /// Close the terminal.
    Close,
}

/// One line that the hub sends on a desktop connection.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesktopEvent {
    /// The stream is open. The protocol bytes follow as frames.
    ///
    /// The machine names the image it started and the display it claimed,
    /// because only the machine knows them. The listener in this process is
    /// the only caller that can read them, so they travel here.
    Opened {
        /// The container image the machine started.
        image: String,
        /// The display the machine claimed, as `:N`.
        display: String,
    },
    /// One chunk of the display stream, as the agent sent it.
    Frame {
        /// The bytes in hex.
        data_hex: String,
    },
    /// The stream ended.
    Closed {
        /// The exit code, when the machine reported one.
        exit_code: Option<i32>,
        /// Why it ended, when the machine said so.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// The stream failed.
    Error {
        /// The reason, in text for the user.
        message: String,
    },
    /// The stream did not open.
    Rejected {
        /// A stable code, the same one that an error carries.
        code: String,
        /// A short explanation.
        message: String,
    },
}

/// One line that the caller sends on a desktop connection.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "control", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesktopControl {
    /// Bytes for the machine, which the agent filters by its own view-only rule.
    Input {
        /// The bytes in hex.
        data_hex: String,
    },
    /// A paste, as text. The agent encodes the RFB message and decides whether
    /// this session may take input at all.
    Paste {
        /// The text.
        text: String,
    },
    /// End the stream.
    Close,
}

/// Returns the socket path for a data directory.
#[must_use]
pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SOCKET_FILE)
}

/// Serves the admin channel until the process stops.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the socket cannot be created.
#[cfg(unix)]
pub async fn serve(data_dir: &Path, context: Arc<HubContext>) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let path = socket_path(data_dir);
    // A socket left by a crash would block the bind, so remove it first. The
    // data directory is private, so this cannot remove another user's socket.
    if path.exists() {
        std::fs::remove_file(&path)
            .map_err(|e| AerieError::Storage(format!("remove the old socket: {e}")))?;
    }
    let listener = tokio::net::UnixListener::bind(&path)
        .map_err(|e| AerieError::Storage(format!("bind the admin socket: {e}")))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| AerieError::Storage(format!("set the socket mode: {e}")))?;
    tracing::info!(path = %path.display(), "admin channel started");
    loop {
        let (stream, _) = listener
            .accept()
            .await
            .map_err(|e| AerieError::Storage(format!("accept on the admin socket: {e}")))?;
        let context = Arc::clone(&context);
        tokio::spawn(async move {
            if let Err(error) = handle(stream, context).await {
                tracing::warn!(error = %error, "admin request failed");
            }
        });
    }
}

/// Reports that the channel needs a Unix host.
///
/// # Errors
///
/// Always returns [`AerieError::Config`].
#[cfg(not(unix))]
pub async fn serve(_data_dir: &Path, _context: Arc<HubContext>) -> Result<()> {
    Err(AerieError::Config(
        "the admin channel needs a Unix socket, which this host does not have".to_owned(),
    ))
}

#[cfg(unix)]
async fn handle(stream: tokio::net::UnixStream, context: Arc<HubContext>) -> Result<()> {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .await
        .map_err(|e| AerieError::Storage(format!("read the request: {e}")))?;
    if line.len() > MAX_REQUEST {
        return reply(&mut write, refused("invalid", "the request is too large")).await;
    }
    let request = match serde_json::from_str::<Request>(&line) {
        Ok(request) => request,
        Err(error) => {
            return reply(
                &mut write,
                refused("invalid", &format!("the request is not valid: {error}")),
            )
            .await;
        }
    };
    match request {
        Request::PtyOpen {
            machine,
            argv,
            cwd,
            cols,
            rows,
            read_only,
            approval,
        } => {
            terminal_stream(
                reader,
                write,
                &context,
                TerminalOpen {
                    machine,
                    argv,
                    cwd,
                    cols,
                    rows,
                    read_only,
                    approval,
                },
            )
            .await
        }
        Request::DesktopOpen {
            machine,
            session_id,
            image,
            display,
            input,
        } => {
            desktop_stream(
                reader,
                write,
                DesktopOpenRequest {
                    machine,
                    session_id,
                    image,
                    display,
                    input,
                },
            )
            .await
        }
        other => reply(&mut write, answer(&context, other).await).await,
    }
}

#[cfg(unix)]
async fn reply(write: &mut tokio::net::unix::OwnedWriteHalf, response: Response) -> Result<()> {
    let mut text = serde_json::to_string(&response)
        .map_err(|e| AerieError::Internal(format!("encode the response: {e}")))?;
    text.push('\n');
    write
        .write_all(text.as_bytes())
        .await
        .map_err(|e| AerieError::Storage(format!("write the response: {e}")))?;
    write
        .shutdown()
        .await
        .map_err(|e| AerieError::Storage(format!("close the response: {e}")))?;
    Ok(())
}

fn refused(code: &str, message: &str) -> Response {
    Response::Rejected {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

/// Turns an error into a refusal, so a caller sees the reason instead of a
/// closed socket.
#[cfg(unix)]
fn from_error(error: &AerieError) -> Response {
    refused(error.code(), error.message())
}

/// Turns a result into a response, refusing with the error's own words.
#[cfg(unix)]
fn settle(result: Result<Response>) -> Response {
    result.unwrap_or_else(|error| from_error(&error))
}

/// The machine that owns each terminal that this channel opened.
static TERMINAL_MACHINES: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn terminal_machines() -> &'static Mutex<HashMap<String, String>> {
    TERMINAL_MACHINES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Sends one terminal event as a JSON line.
#[cfg(unix)]
async fn send_event(write: &mut tokio::net::unix::OwnedWriteHalf, event: &PtyEvent) -> Result<()> {
    let mut text = serde_json::to_string(event)
        .map_err(|e| AerieError::Internal(format!("encode the terminal event: {e}")))?;
    text.push('\n');
    write
        .write_all(text.as_bytes())
        .await
        .map_err(|e| AerieError::Storage(format!("write the terminal event: {e}")))
}

/// One terminal that the caller asked to open.
#[cfg(unix)]
struct TerminalOpen {
    machine: String,
    argv: Vec<String>,
    cwd: String,
    cols: u16,
    rows: u16,
    read_only: bool,
    approval: Option<String>,
}

/// Checks the approval that the caller named and returns its grant facts.
///
/// The hub owns the approval row, so this is the only place that reads it. The
/// caller sends the signed grant to the agent, and the agent verifies it with
/// the key that the installer gave it.
#[cfg(unix)]
async fn check_terminal_approval(
    context: &Arc<HubContext>,
    machine_id: &str,
    argv: &[String],
    approval: Option<&str>,
) -> Result<(String, i64)> {
    let action_hash = aerie_policy::grant::action_hash(argv);
    let found =
        aerie_store::approvals::find_unconsumed(context.store.pool(), machine_id, &action_hash)
            .await?;
    let Some(found) = found else {
        return Err(AerieError::PolicyDenied(format!(
            "this command needs a per-action approval; run `aerie-hub approve --machine \
             {machine_id} -- {}` first",
            argv.join(" ")
        )));
    };
    if approval.is_some_and(|requested| requested != found) {
        return Err(AerieError::PolicyDenied(
            "the approval is not the unused grant for this machine and command".to_owned(),
        ));
    }
    let rows = aerie_store::approvals::list(context.store.pool(), Some(machine_id)).await?;
    let expires_at = rows
        .into_iter()
        .find(|row| row.id == found)
        .map(|row| row.expires_at)
        .ok_or_else(|| {
            AerieError::PolicyDenied("the approval vanished from the hub store".to_owned())
        })?;
    Ok((found, expires_at))
}

/// Returns the grant that one approval row carries.
///
/// The signature was made when the row was issued, so this reads and does not
/// sign. A row that somebody edited by hand produces a grant the agent refuses.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the row is gone or is not signed.
async fn terminal_grant(
    context: &Arc<HubContext>,
    approval_id: &str,
) -> Result<aerie_policy::grant::ApprovalGrant> {
    let row = aerie_store::approvals::get(context.store.pool(), approval_id)
        .await?
        .ok_or_else(|| {
            AerieError::PolicyDenied("the approval vanished from the hub store".to_owned())
        })?;
    aerie_store::approvals::grant_for(&row)
}

/// Splits one `--secret` declaration into its reference, scope, and variable.
///
/// A reference contains a colon of its own — `secret://` — so a split at the first colon would
/// read the scheme as the reference and the path as a scope. The entry is split at the first
/// colon whose remainder starts with a scope this build has, which is the only colon that can be
/// the separator. A path that itself contains `:` and is followed by the word `fd`, `stdin`, or
/// `file` would be misread; no provider in this build has such a path.
fn split_declaration(entry: &str) -> Result<(&str, &str, &str)> {
    let after_scheme = entry.find("://").map_or(0, |at| at + 3);
    for (offset, _) in entry[after_scheme..].match_indices(':') {
        let at = after_scheme + offset;
        let (head, tail) = entry.split_at(at);
        let tail = &tail[1..];
        let (scope, field) = match tail.split_once(':') {
            Some((scope, field)) => (scope, field),
            None => (tail, ""),
        };
        // A colon whose head is not a reference is part of the reference, so the scan moves on.
        // A colon whose head *is* a reference separates the scope, and the word after it must be
        // one this build has: a misspelled scope is a mistake worth naming rather than a suffix
        // that silently becomes part of a path.
        let head_is_reference = head == "-" || aerie_store::secrets::parse_reference(head).is_ok();
        if !head_is_reference {
            continue;
        }
        if matches!(scope, "stdin" | "fd" | "file") {
            return Ok((head, scope, field));
        }
        return Err(AerieError::Invalid(format!(
            "{scope:?} is not a secret scope this build can inject; the scopes are fd, stdin, \
             and file"
        )));
    }
    Ok((entry, "stdin", ""))
}

/// Parses the `--secret` declarations of one job.
///
/// The value is `<reference or ->[:<scope>[:<field>]]`. `-` names no provider, for a job whose
/// purpose is enough and whose owner will type the value. The scope is `stdin` (the default),
/// `fd`, or `file`. An `fd` secret must name the variable that holds the descriptor number, and
/// a `file` secret the variable that holds the path; `stdin` names nothing because there is only
/// one standard input.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a scope this build cannot inject, an `fd` or `file`
/// declaration without a variable, or a reference that is not a `secret://` reference.
fn declared_secrets(
    entries: &[String],
    subtask: Option<&SubtaskRef>,
    argv: &[String],
) -> Result<Vec<aerie_store::jobs::JobSecret>> {
    let mut declared = Vec::with_capacity(entries.len());
    // The card names the process the value reaches, because an owner who cannot see what runs
    // with the secret cannot judge the request. The line is capped; the audit and the job row
    // keep the real argv.
    let command: String = argv.join(" ").chars().take(200).collect();
    for entry in entries {
        let (reference, scope, field) = split_declaration(entry)?;
        let reference = if reference == "-" { "" } else { reference };
        if !reference.is_empty() {
            aerie_store::secrets::parse_reference(reference)?;
        }
        match scope {
            "stdin" => {}
            "file" | "fd" => {
                if field.is_empty() {
                    return Err(AerieError::Invalid(format!(
                        "a {scope} secret names the variable the child reads: \
                         --secret <reference>:{scope}:{}",
                        if scope == "fd" {
                            "AERIE_SECRET_FD"
                        } else {
                            "DB_PASSWORD_FILE"
                        }
                    )));
                }
            }
            other => {
                return Err(AerieError::Invalid(format!(
                    "{other:?} is not a secret scope this build can inject; the scopes are fd, \
                     stdin, and file"
                )));
            }
        }
        declared.push(aerie_store::jobs::JobSecret {
            reference: reference.to_owned(),
            scope: scope.to_owned(),
            field: field.to_owned(),
            // The card names the subtask when the job carries one; an ordinary job keeps the
            // sentence it always had.
            purpose: match subtask {
                Some(subtask) => format!(
                    "subtask {} needs this secret for `{command}`; the owner decides",
                    subtask.id
                ),
                None => format!(
                    "the job {} needs this secret; the owner decides",
                    entries.len()
                ),
            },
        });
    }
    Ok(declared)
}

/// Opens one terminal on a machine.
#[cfg(unix)]
async fn open_terminal(
    context: &Arc<HubContext>,
    request: &TerminalOpen,
) -> Result<crate::transport::PtyStream> {
    let machine_id = active_machine(context, &request.machine).await?.to_string();
    if request.argv.is_empty() {
        return Err(AerieError::Invalid(
            "the terminal command is empty".to_owned(),
        ));
    }
    let bundle = aerie_policy::PolicyBundle::from_json(crate::cli::DEFAULT_POLICY_BUNDLE)?;
    let capabilities = aerie_policy::CapabilitySet::baseline();
    let engine = aerie_policy::PolicyEngine::new(&bundle, &capabilities);
    let classified = engine.classify(&request.argv)?;
    if let aerie_policy::Classified::HardDeny(reason) = classified {
        return Err(AerieError::PolicyDenied(reason));
    }
    let grant = match classified.risk() {
        aerie_policy::RiskClass::R3 => {
            return Err(AerieError::PolicyDenied(
                "a terminal never runs a critical action; an approval does not change that"
                    .to_owned(),
            ));
        }
        aerie_policy::RiskClass::R2 => {
            let (approval_id, _expires_at) = check_terminal_approval(
                context,
                &machine_id,
                &request.argv,
                request.approval.as_deref(),
            )
            .await?;
            let grant = terminal_grant(context, &approval_id).await?;
            // The hub spends its own row, so one approval never signs two
            // grants, even when the second open comes from another caller.
            if !aerie_store::approvals::consume(context.store.pool(), &approval_id).await? {
                return Err(AerieError::PolicyDenied(
                    "the approval was already used or has expired".to_owned(),
                ));
            }
            Some(grant)
        }
        _ => None,
    };
    let open = aerie_protocol::messages::PtyOpen {
        terminal_id: RequestId::new().to_string(),
        argv: request.argv.clone(),
        cwd: request.cwd.clone(),
        cols: request.cols,
        rows: request.rows,
        read_only: request.read_only,
        grant,
    };
    crate::transport::pty_open(&machine_id, open).await
}

/// Opens one terminal and copies its output to the caller until it ends.
#[cfg(unix)]
async fn terminal_stream(
    mut reader: BufReader<tokio::net::unix::OwnedReadHalf>,
    mut write: tokio::net::unix::OwnedWriteHalf,
    context: &Arc<HubContext>,
    request: TerminalOpen,
) -> Result<()> {
    let machine = request.machine.clone();
    let terminal = open_terminal(context, &request).await;
    let mut stream = match terminal {
        Ok(stream) => stream,
        Err(error) => {
            send_event(
                &mut write,
                &PtyEvent::Rejected {
                    code: error.code().to_owned(),
                    message: error.message().to_owned(),
                },
            )
            .await?;
            return Ok(());
        }
    };
    let terminal_id = stream.terminal_id.clone();
    if let Ok(mut machines) = terminal_machines().lock() {
        machines.insert(terminal_id.clone(), machine.clone());
    }
    let mut line = String::new();
    loop {
        let read = tokio::select! {
            event = stream.events.recv() => {
                if forward_pty_event(event, &mut write, &terminal_id).await? {
                    break;
                }
                continue;
            }
            read = reader.read_line(&mut line) => read,
        };
        let read = match read {
            Ok(read) => read,
            Err(error) => {
                tracing::warn!(error = %error, "cannot read a terminal control line");
                let _ = crate::transport::pty_close(&machine, &terminal_id).await;
                break;
            }
        };
        if read == 0 {
            // The caller closed its side, so the terminal has no reader.
            let _ = crate::transport::pty_close(&machine, &terminal_id).await;
            break;
        }
        let control = serde_json::from_str::<PtyRequest>(&line);
        line.clear();
        let control = match control {
            Ok(control) => control,
            Err(error) => {
                send_event(
                    &mut write,
                    &PtyEvent::Error {
                        message: format!("the control line is not valid: {error}"),
                    },
                )
                .await?;
                let _ = crate::transport::pty_close(&machine, &terminal_id).await;
                break;
            }
        };
        if let Err(error) = apply_control(control, &machine, &terminal_id).await {
            send_event(
                &mut write,
                &PtyEvent::Error {
                    message: error.message().to_owned(),
                },
            )
            .await?;
            break;
        }
    }
    if let Ok(mut machines) = terminal_machines().lock() {
        machines.remove(&terminal_id);
    }
    Ok(())
}

/// Forwards one terminal event to the caller, returning true when the stream ends.
#[cfg(unix)]
async fn forward_pty_event(
    event: Option<crate::transport::PtyEvent>,
    write: &mut tokio::net::unix::OwnedWriteHalf,
    terminal_id: &str,
) -> Result<bool> {
    match event {
        Some(crate::transport::PtyEvent::Opened) => {
            send_event(
                write,
                &PtyEvent::Opened {
                    terminal_id: terminal_id.to_owned(),
                },
            )
            .await?;
            Ok(false)
        }
        Some(crate::transport::PtyEvent::Output(bytes)) => {
            send_event(
                write,
                &PtyEvent::Output {
                    data_hex: aerie_core::hash::hex_encode(&bytes),
                },
            )
            .await?;
            Ok(false)
        }
        Some(crate::transport::PtyEvent::Ended { exit_code, message }) => {
            let answer = match message {
                Some(message) => PtyEvent::Error { message },
                None => PtyEvent::Closed { exit_code },
            };
            send_event(write, &answer).await?;
            Ok(true)
        }
        None => Ok(true),
    }
}

/// Applies one control line to the terminal.
async fn apply_control(control: PtyRequest, machine: &str, terminal_id: &str) -> Result<()> {
    match control {
        PtyRequest::Input { data_hex } => match aerie_core::hash::hex_decode(&data_hex) {
            Ok(bytes) => crate::transport::pty_input(machine, terminal_id, &bytes).await,
            Err(error) => Err(AerieError::Invalid(format!(
                "the terminal input is not hex: {error}"
            ))),
        },
        PtyRequest::Resize { cols, rows } => {
            crate::transport::pty_resize(machine, terminal_id, cols, rows).await
        }
        PtyRequest::Close => crate::transport::pty_close(machine, terminal_id).await,
    }
}

/// One desktop stream request, as the channel carries it.
#[cfg(unix)]
struct DesktopOpenRequest {
    machine: String,
    session_id: String,
    image: String,
    display: String,
    input: bool,
}

/// Relays one desktop stream between the caller and the agent.
///
/// The caller is the API listener in another process; the agent session lives in
/// this one. Frames travel out, bytes travel in, and both ends of the store row
/// stay in the process that has the session.
#[cfg(unix)]
async fn desktop_stream(
    mut reader: BufReader<tokio::net::unix::OwnedReadHalf>,
    mut write: tokio::net::unix::OwnedWriteHalf,
    request: DesktopOpenRequest,
) -> Result<()> {
    use aerie_protocol::messages::DesktopOpen;

    let machine = request.machine.clone();
    let session_id = request.session_id.clone();
    let opened = crate::transport::desktop_open(
        &machine,
        DesktopOpen {
            session_id: session_id.clone(),
            image: request.image,
            display: request.display,
            input: request.input,
            cols: 0,
            rows: 0,
        },
    )
    .await;
    let mut stream = match opened {
        Ok(stream) => stream,
        Err(error) => {
            send_desktop_event(
                &mut write,
                &DesktopEvent::Rejected {
                    code: error.code().to_owned(),
                    message: error.message().to_owned(),
                },
            )
            .await?;
            return Ok(());
        }
    };
    let mut line = String::new();
    loop {
        let event = tokio::select! {
            event = stream.events.recv() => {
                match event {
                    Some(crate::transport::DesktopEvent::Opened { image, display }) => {
                        send_desktop_event(
                            &mut write,
                            &DesktopEvent::Opened { image, display },
                        )
                        .await?;
                        continue;
                    }
                    Some(crate::transport::DesktopEvent::Frame(bytes)) => {
                        send_desktop_event(
                            &mut write,
                            &DesktopEvent::Frame {
                                data_hex: aerie_core::hash::hex_encode(&bytes),
                            },
                        )
                        .await?;
                        continue;
                    }
                    Some(crate::transport::DesktopEvent::Ended { exit_code, message }) => {
                        send_desktop_event(&mut write, &DesktopEvent::Closed { exit_code, message })
                            .await?;
                    }
                    // A clipboard transfer reaches the viewer through its own
                    // route; the stream carries pixels and input.
                    Some(crate::transport::DesktopEvent::Clipboard(_)) => continue,
                    Some(crate::transport::DesktopEvent::Input(_)) => continue,
                    None => {}
                }
                break;
            }
            read = reader.read_line(&mut line) => read,
        };
        let read = match event {
            Ok(read) => read,
            Err(error) => {
                tracing::warn!(error = %error, session = %session_id, "cannot read a desktop control line");
                let _ = crate::transport::desktop_close(&machine, &session_id).await;
                break;
            }
        };
        if read == 0 {
            // The caller closed its side, so nothing is watching the stream.
            let _ = crate::transport::desktop_close(&machine, &session_id).await;
            break;
        }
        let control = serde_json::from_str::<DesktopControl>(&line);
        line.clear();
        let control = match control {
            Ok(control) => control,
            Err(error) => {
                send_desktop_event(
                    &mut write,
                    &DesktopEvent::Error {
                        message: format!("the control line is not valid: {error}"),
                    },
                )
                .await?;
                let _ = crate::transport::desktop_close(&machine, &session_id).await;
                break;
            }
        };
        let result = match control {
            DesktopControl::Input { data_hex } => match aerie_core::hash::hex_decode(&data_hex) {
                Ok(bytes) => crate::transport::desktop_input(&machine, &session_id, &bytes).await,
                Err(error) => Err(AerieError::Invalid(format!(
                    "the desktop input is not hex: {error}"
                ))),
            },
            DesktopControl::Paste { text } => {
                crate::transport::desktop_clipboard(&machine, &session_id, "in", &text).await
            }
            DesktopControl::Close => crate::transport::desktop_close(&machine, &session_id).await,
        };
        if let Err(error) = result {
            send_desktop_event(
                &mut write,
                &DesktopEvent::Error {
                    message: error.message().to_owned(),
                },
            )
            .await?;
            break;
        }
    }
    Ok(())
}

/// Writes one desktop event as a line.
#[cfg(unix)]
async fn send_desktop_event(
    write: &mut tokio::net::unix::OwnedWriteHalf,
    event: &DesktopEvent,
) -> Result<()> {
    let mut text = serde_json::to_string(event)
        .map_err(|e| AerieError::Internal(format!("encode the desktop event: {e}")))?;
    text.push('\n');
    write
        .write_all(text.as_bytes())
        .await
        .map_err(|e| AerieError::Storage(format!("write the desktop event: {e}")))?;
    Ok(())
}

/// Closes one terminal that this channel opened.
#[cfg(unix)]
async fn close_terminal(terminal: &str) -> Result<()> {
    let machine = terminal_machines()
        .lock()
        .ok()
        .and_then(|machines| machines.get(terminal).cloned())
        .ok_or_else(|| {
            AerieError::NotFound(format!(
                "no terminal {terminal} is open through this hub; start one with `aerie-hub pty`"
            ))
        })?;
    crate::transport::pty_close(&machine, terminal).await?;
    if let Ok(mut machines) = terminal_machines().lock() {
        machines.remove(terminal);
    }
    Ok(())
}

#[cfg(unix)]
async fn answer(context: &Arc<HubContext>, request: Request) -> Response {
    match request {
        Request::Run {
            machine,
            argv,
            cwd,
            timeout_secs,
            approval,
            secrets,
            container,
            network,
            subtask,
            requested_by,
        } => settle(
            queue(
                context,
                &machine,
                &argv,
                cwd,
                timeout_secs,
                approval.as_deref(),
                &secrets,
                container.as_deref(),
                &network,
                subtask.as_ref(),
                requested_by.as_deref(),
            )
            .await
            .map(|job_id| Response::Accepted { job_id }),
        ),
        Request::Cancel { job } => settle(
            aerie_store::jobs::request_cancel(context.store.pool(), &job)
                .await
                .map(|()| Response::Accepted { job_id: job }),
        ),
        Request::JobStatus { job } => status(context, &job).await,
        Request::MachineEvict { machine } => revoke_machine(context, machine).await,
        Request::FleetStop { reason, machine } => settle(
            fleet_stop(context, &reason, machine.as_deref())
                .await
                .map(|stopped| Response::Accepted {
                    job_id: format!("{stopped} cancelled"),
                }),
        ),
        Request::FleetRelease { machine, approval } => {
            settle(release(context, machine.as_deref(), approval.as_deref()).await)
        }
        Request::FleetStatus { machine } => settle(fleet_status(context, machine.as_deref()).await),
        // A person's own dispatch: `aerie-hub task dispatch` names the task and the machine, and
        // queueing one for a machine whose agent is down is a deliberate act rather than the silent
        // wait the connected-machine rule exists to remove. The scheduler and the tools keep the
        // strict path.
        Request::TaskDispatch { task } => settle(
            crate::tasks::dispatch_explicitly(context, &task)
                .await
                .map(|job_id| Response::Accepted { job_id }),
        ),
        Request::TaskCollect { task } => collect_task(context, &task).await,
        Request::TaskRelease { parent } => settle(
            crate::tasks::dispatch_children(context, &parent)
                .await
                .map(|job_ids| Response::Released { job_ids }),
        ),
        Request::DesktopOpen { .. } => refused(
            "invalid",
            "a desktop stream is not one response; it cannot be answered here",
        ),
        Request::PtyOpen { .. } => refused(
            "invalid",
            "the terminal needs a stream connection, and this channel answers once",
        ),
        Request::PtyClose { terminal } => {
            settle(close_terminal(&terminal).await.map(|()| Response::Closed {
                terminal_id: terminal,
            }))
        }
        Request::FileRead { machine, path } => file_read(context, &machine, &path).await,
        Request::FileWrite {
            machine,
            path,
            data_hex,
        } => file_write(context, &machine, &path, &data_hex).await,
        Request::ContainerStart {
            machine,
            bot,
            image,
            network,
            workspace,
        } => settle(container_start(context, &machine, &bot, &image, &network, &workspace).await),
        Request::ContainerStop { machine, container } => {
            settle(container_stop(context, &machine, &container).await)
        }
        Request::ContainerCheck { machine, container } => {
            settle(container_check(context, &machine, &container).await)
        }
    }
}

/// Revokes one machine and settles the jobs that it was running.
#[cfg(unix)]
async fn revoke_machine(context: &Arc<HubContext>, machine: String) -> Response {
    let cancelled =
        match aerie_store::fleet::cancel_running_machine(context.store.pool(), &machine).await {
            Ok(count) => count,
            Err(error) => return from_error(&error),
        };
    // The agent will not report an exit, because its session is about to
    // end. The hub owns the row, so it settles the running jobs itself.
    let settled = match aerie_store::jobs::settle_machine_jobs(
        context.store.pool(),
        &machine,
        "the machine was revoked while the job was running",
    )
    .await
    {
        Ok(ids) => ids,
        Err(error) => return from_error(&error),
    };
    match context.registry.close(&machine) {
        Ok(closed) => {
            tracing::warn!(
                machine = %machine,
                cancelled,
                settled = settled.len(),
                closed,
                "machine evicted"
            );
            Response::Accepted {
                job_id: format!(
                    "{cancelled} cancelled, {} settled, session closed: {closed}",
                    settled.len()
                ),
            }
        }
        Err(error) => from_error(&error),
    }
}

/// Turns the agent's word for a network policy into the one the agent enforces.
///
/// `hub` and `allowlist` are carried rather than refused here: the container is what cannot express
/// them, so the refusal belongs to the machine and reaches the person in the machine's words.
#[cfg(unix)]
fn container_network(network: &str) -> Result<aerie_policy::NetworkPolicy> {
    use aerie_policy::NetworkPolicy;
    match network.trim() {
        "" | "none" | "off" => Ok(NetworkPolicy::None),
        "egress" | "on" | "full" => Ok(NetworkPolicy::Full),
        "hub" => Ok(NetworkPolicy::Hub),
        "allowlist" => Ok(NetworkPolicy::Allowlist),
        other => Err(AerieError::Invalid(format!(
            "{other:?} is not a network policy; use none or egress"
        ))),
    }
}

/// Turns one container answer into the admin channel's answer.
#[cfg(unix)]
fn container_answer(answer: aerie_protocol::messages::ContainerResult) -> Response {
    match answer.error {
        Some(message) => refused("refused", &message),
        None => Response::Container {
            container_id: answer.container_id,
            running: answer.running,
        },
    }
}

/// Asks one machine to spool a bot's computer up.
#[cfg(unix)]
async fn container_start(
    context: &Arc<HubContext>,
    machine: &str,
    bot: &str,
    image: &str,
    network: &str,
    workspace: &str,
) -> Result<Response> {
    let machine_id = active_machine(context, machine).await?.to_string();
    let network = container_network(network)?;
    let request = RequestId::new();
    let payload = Payload::ContainerStart(aerie_protocol::messages::ContainerStart {
        request,
        bot: bot.to_owned(),
        image: (!image.trim().is_empty()).then(|| image.to_owned()),
        workspace: workspace.to_owned(),
        network,
    });
    let answer = crate::transport::container_request(&machine_id, payload, request).await?;
    Ok(container_answer(answer))
}

/// Asks one machine to stop a bot's computer.
#[cfg(unix)]
async fn container_stop(
    context: &Arc<HubContext>,
    machine: &str,
    container: &str,
) -> Result<Response> {
    let machine_id = active_machine(context, machine).await?.to_string();
    let request = RequestId::new();
    let payload = Payload::ContainerStop(aerie_protocol::messages::ContainerStop {
        request,
        container: container.to_owned(),
    });
    let answer = crate::transport::container_request(&machine_id, payload, request).await?;
    Ok(container_answer(answer))
}

/// Asks one machine whether a container is still running.
#[cfg(unix)]
async fn container_check(
    context: &Arc<HubContext>,
    machine: &str,
    container: &str,
) -> Result<Response> {
    let machine_id = active_machine(context, machine).await?.to_string();
    let request = RequestId::new();
    let payload = Payload::ContainerCheck(aerie_protocol::messages::ContainerCheck {
        request,
        container: container.to_owned(),
    });
    let answer = crate::transport::container_request(&machine_id, payload, request).await?;
    Ok(container_answer(answer))
}

/// Answers one file read from a machine.
#[cfg(unix)]
async fn file_read(context: &Arc<HubContext>, machine: &str, path: &str) -> Response {
    let machine = match active_machine(context, machine).await {
        Ok(machine) => machine.to_string(),
        Err(error) => return from_error(&error),
    };
    let request = RequestId::new();
    let payload = Payload::FileRead(aerie_protocol::messages::FileRead {
        request,
        path: path.to_owned(),
    });
    match crate::transport::file_request(&machine, payload, request).await {
        Ok(result) => Response::File {
            path: result.path,
            data_hex: result.data_hex,
            error: result.error,
        },
        Err(error) => from_error(&error),
    }
}

/// Answers one file write to a machine.
#[cfg(unix)]
async fn file_write(
    context: &Arc<HubContext>,
    machine: &str,
    path: &str,
    data_hex: &str,
) -> Response {
    let machine = match active_machine(context, machine).await {
        Ok(machine) => machine.to_string(),
        Err(error) => return from_error(&error),
    };
    let request = RequestId::new();
    let payload = Payload::FileWrite(aerie_protocol::messages::FileWrite {
        request,
        path: path.to_owned(),
        data_hex: data_hex.to_owned(),
    });
    match crate::transport::file_request(&machine, payload, request).await {
        Ok(result) => Response::File {
            path: result.path,
            data_hex: String::new(),
            error: result.error,
        },
        Err(error) => from_error(&error),
    }
}

/// Resolves a machine argument, and refuses one that is not enrolled.
async fn known_machine(context: &Arc<HubContext>, machine: &str) -> Result<MachineId> {
    let machine_id = MachineId::parse(machine)?;
    aerie_store::jobs::machine_status(context.store.pool(), &machine_id.to_string()).await?;
    Ok(machine_id)
}

/// Returns a machine that may serve a request, or refuses with its state.
///
/// A job is refused for a machine that is not active, and so is a file read, a file write, and a
/// terminal: quarantining a machine and then reading its files would make the quarantine a label.
/// Fleet operations use [`known_machine`], because an operator must be able to see and release a
/// machine whatever state it is in.
///
/// The row's `active` is a decision and not a connection. A request that names a machine goes to that
/// machine's session, so this also asks the registry: an active row with no session is refused here,
/// in a sentence that names the reason, rather than one layer down as "no open session" after the
/// gate has already been asked to approve the work.
async fn active_machine(context: &Arc<HubContext>, machine: &str) -> Result<MachineId> {
    let machine_id = known_machine(context, machine).await?;
    let status =
        aerie_store::jobs::machine_status(context.store.pool(), &machine_id.to_string()).await?;
    if status != "active" {
        return Err(AerieError::PolicyDenied(format!(
            "machine {machine_id} is {status}; it serves no request until it is active"
        )));
    }
    if !context.registry.is_connected(&machine_id.to_string())? {
        return Err(AerieError::PolicyDenied(crate::dispatch::no_session(
            &machine_id.to_string(),
        )));
    }
    Ok(machine_id)
}

/// Returns the argument vector that names one release action.
///
/// A global release is `["fleet", "release"]`. A scoped release appends the
/// machine identifier, so a grant for one machine never releases another.
#[must_use]
pub(crate) fn release_action(machine: Option<&str>) -> Vec<String> {
    let mut argv = vec!["fleet".to_owned(), "release".to_owned()];
    if let Some(machine) = machine {
        argv.push(machine.to_owned());
    }
    argv
}

/// Returns the machine row of the hub host, when one exists.
///
/// The hub has no machine identity of its own. A hub host that also runs the
/// agent has one, and the local machine row carries the host name. A global
/// release uses that row, because an approval always belongs to a machine.
pub(crate) async fn hub_machine_id(pool: &sqlx::AnyPool) -> Result<Option<String>> {
    let hostname = aerie_core::host::host_name_or_unknown();
    let id: Option<String> = sqlx::query_scalar(
        "SELECT id FROM machines WHERE hostname = $1 AND status = 'active' \
         ORDER BY created_at ASC, id ASC LIMIT 1",
    )
    .bind(hostname)
    .fetch_optional(pool)
    .await?;
    Ok(id)
}

/// Clears a hold and records that it did.
///
/// The hold is global when `machine` is absent, and scoped to one machine
/// otherwise. A release needs an unconsumed approval for the exact action. The
/// approval is consumed before the hold is cleared, so a failure never clears a
/// hold without spending the grant.
#[cfg(unix)]
async fn release(
    context: &Arc<HubContext>,
    machine: Option<&str>,
    approval: Option<&str>,
) -> Result<Response> {
    let pool = context.store.pool();
    let target = match machine {
        Some(machine) => Some(known_machine(context, machine).await?.to_string()),
        None => None,
    };
    let argv = release_action(target.as_deref());
    let action_hash = aerie_policy::grant::action_hash(&argv);
    let approval_machine = match &target {
        Some(machine_id) => machine_id.clone(),
        None => hub_machine_id(pool).await?.ok_or_else(|| {
            AerieError::Invalid(
                "a global release needs an approval issued for the hub machine, and this hub has \
                 no machine row"
                    .to_owned(),
            )
        })?,
    };
    let Some(approval_id) =
        aerie_store::approvals::find_unconsumed(pool, &approval_machine, &action_hash).await?
    else {
        return Err(AerieError::Invalid(format!(
            "a release needs a step-up approval; run `aerie-hub approve --machine \
             {approval_machine} {}`",
            argv.join(" ")
        )));
    };
    if approval.is_some_and(|requested| requested != approval_id) {
        return Err(AerieError::Invalid(
            "the approval is not the unused grant for this release".to_owned(),
        ));
    }
    if !aerie_store::approvals::consume(pool, &approval_id).await? {
        return Err(AerieError::Invalid(
            "the approval was already used or has expired".to_owned(),
        ));
    }

    let Some(machine_id) = target else {
        let was_held = aerie_store::fleet::clear_hold(pool).await?;
        if was_held {
            aerie_store::append_audit(
                pool,
                None,
                None,
                "fleet.release",
                &serde_json::json!({"approval_id": approval_id}),
            )
            .await?;
            tracing::warn!("the fleet hold is released");
        }
        return Ok(Response::Fleet {
            held: false,
            reason: if was_held {
                String::new()
            } else {
                "the fleet was not held".to_owned()
            },
            since: 0,
            running: running(context).await.unwrap_or(0),
            machine: None,
        });
    };
    let was_held = aerie_store::fleet::clear_machine_hold(pool, &machine_id).await?;
    if was_held {
        aerie_store::append_audit(
            pool,
            None,
            None,
            "fleet.release",
            &serde_json::json!({"machine_id": machine_id, "approval_id": approval_id}),
        )
        .await?;
        tracing::warn!(machine_id = %machine_id, "the machine hold is released");
    }
    Ok(Response::Fleet {
        held: false,
        reason: if was_held {
            String::new()
        } else {
            "the machine was not held".to_owned()
        },
        since: 0,
        running: running_machine(context, &machine_id).await.unwrap_or(0),
        machine: Some(machine_id),
    })
}

/// Sets a hold, then asks running jobs to stop.
///
/// The hold is global when `machine` is absent, and scoped to one machine
/// otherwise. A global hold stops every machine, so the machine hold is only a
/// narrower stop.
#[cfg(unix)]
async fn fleet_stop(context: &Arc<HubContext>, reason: &str, machine: Option<&str>) -> Result<u64> {
    let pool = context.store.pool();
    let Some(machine) = machine else {
        aerie_store::fleet::set_hold(pool, reason).await?;
        let cancelled = aerie_store::fleet::cancel_running(pool).await?;
        aerie_store::append_audit(
            pool,
            None,
            None,
            "fleet.hold",
            &serde_json::json!({"reason": reason, "cancelled": cancelled}),
        )
        .await?;
        tracing::warn!(cancelled, "the fleet is on hold");
        return Ok(cancelled);
    };
    let machine_id = known_machine(context, machine).await?;
    let machine_id = machine_id.to_string();
    aerie_store::fleet::hold_machine(pool, &machine_id, reason).await?;
    let cancelled = aerie_store::fleet::cancel_running_machine(pool, &machine_id).await?;
    aerie_store::append_audit(
        pool,
        None,
        None,
        "fleet.hold",
        &serde_json::json!({
            "machine_id": machine_id,
            "reason": reason,
            "cancelled": cancelled,
        }),
    )
    .await?;
    tracing::warn!(cancelled, machine_id = %machine_id, "the machine is on hold");
    Ok(cancelled)
}

#[cfg(unix)]
async fn running(context: &Arc<HubContext>) -> Result<u64> {
    let row: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM jobs WHERE status = 'running'")
        .fetch_one(context.store.pool())
        .await?;
    Ok(u64::try_from(row.0).unwrap_or(0))
}

#[cfg(unix)]
async fn running_machine(context: &Arc<HubContext>, machine_id: &str) -> Result<u64> {
    let row: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM jobs WHERE status = 'running' AND machine_id = $1")
            .bind(machine_id)
            .fetch_one(context.store.pool())
            .await?;
    Ok(u64::try_from(row.0).unwrap_or(0))
}

/// Reports the hold, global or for one machine, and the running jobs.
#[cfg(unix)]
async fn fleet_status(context: &Arc<HubContext>, machine: Option<&str>) -> Result<Response> {
    let pool = context.store.pool();
    let Some(machine) = machine else {
        let hold = aerie_store::fleet::hold(pool).await?;
        return Ok(Response::Fleet {
            held: hold.is_some(),
            reason: hold.as_ref().map(|h| h.reason.clone()).unwrap_or_default(),
            since: hold.as_ref().map(|h| h.since).unwrap_or(0),
            running: running(context).await?,
            machine: None,
        });
    };
    let machine_id = known_machine(context, machine).await?;
    let machine_id = machine_id.to_string();
    // A global hold stops every machine, so it is the effective state of this
    // one. An operator who asks about a machine must not see "running" while the
    // dispatcher sends it no job.
    let hold = match aerie_store::fleet::hold(pool).await? {
        Some(hold) => Some(hold),
        None => aerie_store::fleet::machine_hold(pool, &machine_id).await?,
    };
    Ok(Response::Fleet {
        held: hold.is_some(),
        reason: hold.as_ref().map(|h| h.reason.clone()).unwrap_or_default(),
        since: hold.as_ref().map(|h| h.since).unwrap_or(0),
        running: running_machine(context, &machine_id).await?,
        machine: Some(machine_id),
    })
}

/// Answers one task collect from the task store.
#[cfg(unix)]
async fn collect_task(context: &Arc<HubContext>, task: &str) -> Response {
    let result = match crate::tasks::collect(context, task).await {
        Ok(result) => result,
        Err(error) => return from_error(&error),
    };
    let stored = match aerie_store::tasks::get(context.store.pool(), task).await {
        Ok(stored) => stored,
        Err(error) => return from_error(&error),
    };
    // A task that failed has to say why. Without this an operator reads
    // "failed" for a refusal, a crash, and a timeout alike, and the reason sits
    // in a row nobody prints.
    let reason = result
        .as_deref()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .and_then(|value| {
            value
                .get("reason")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        });
    let (exit_code, stdout_tail, stderr_tail) = result
        .as_deref()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .map_or((None, String::new(), String::new()), |value| {
            let exit_code = value
                .get("exit_code")
                .and_then(serde_json::Value::as_i64)
                .and_then(|code| i32::try_from(code).ok());
            let stdout_tail = value
                .get("stdout_tail")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let stderr_tail = value
                .get("stderr_tail")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();
            (exit_code, stdout_tail, stderr_tail)
        });
    // A task that has not ended reports the status of its job. Its own state is
    // "running" from the dispatch onwards, which would call a job waiting in the
    // queue for an offline machine "running".
    let state = if result.is_some() {
        stored.state
    } else {
        match crate::tasks::live_status(context, task).await {
            Ok(Some(status)) => status,
            Ok(None) => stored.state,
            Err(error) => return from_error(&error),
        }
    };
    Response::Task {
        state,
        exit_code,
        stdout_tail,
        stderr_tail,
        reason,
    }
}

#[cfg(unix)]
async fn status(context: &Arc<HubContext>, job: &str) -> Response {
    let pool = context.store.pool();
    let (status, exit_code) = match aerie_store::jobs::job_status(pool, job).await {
        Ok(pair) => pair,
        Err(error) => return from_error(&error),
    };
    let stdout =
        aerie_store::jobs::read_tail(pool, job, aerie_store::jobs::Stream::Stdout, 64 * 1024)
            .await
            .unwrap_or_default();
    let stderr =
        aerie_store::jobs::read_tail(pool, job, aerie_store::jobs::Stream::Stderr, 64 * 1024)
            .await
            .unwrap_or_default();
    let output_gap = aerie_store::jobs::output_gap(pool, job)
        .await
        .unwrap_or(false);
    let reason = aerie_store::jobs::failure_reason(pool, job)
        .await
        .unwrap_or(None);
    Response::Status {
        status,
        exit_code,
        stdout,
        stderr,
        output_gap,
        reason,
    }
}

#[cfg(unix)]
#[allow(
    clippy::too_many_arguments,
    reason = "the arguments are the fields of one request, and the caller already holds them \
              as a request"
)]
async fn queue(
    context: &Arc<HubContext>,
    machine: &str,
    argv: &[String],
    cwd: String,
    timeout_secs: u64,
    approval: Option<&str>,
    secrets: &[String],
    container: Option<&str>,
    network: &str,
    subtask: Option<&SubtaskRef>,
    requested_by: Option<&str>,
) -> Result<String> {
    if argv.is_empty() {
        return Err(AerieError::Invalid("the command is empty".to_owned()));
    }
    if let Some(hold) = aerie_store::fleet::hold(context.store.pool()).await? {
        return Err(AerieError::Busy(format!(
            "the fleet is on hold: {}; release it before you queue a job",
            hold.reason
        )));
    }
    // An empty machine asks this process — the one that owns the sessions — to choose, so a caller
    // that cannot see the registry (a CLI, a trigger in an API-only listener) does not have to guess
    // from a row's status. A named machine is checked against the row and then against the registry.
    let machine = resolve_machine(context, machine).await?;
    let machine = machine.as_str();
    let machine_id = MachineId::parse(machine)?;
    let known = aerie_store::jobs::list_machines(context.store.pool()).await?;
    let Some(row) = known.iter().find(|row| row.id == machine_id.to_string()) else {
        return Err(AerieError::NotFound(format!("machine {machine}")));
    };
    if row.status != "active" {
        return Err(AerieError::PolicyDenied(format!(
            "machine {machine} is {}; it takes no job until it is active",
            row.status
        )));
    }
    if let Some(hold) =
        aerie_store::fleet::machine_hold(context.store.pool(), &machine_id.to_string()).await?
    {
        return Err(AerieError::Busy(format!(
            "machine {machine} is on hold: {}; release it before you queue a job",
            hold.reason
        )));
    }
    // §7.15: "No bot runs on a locked resource." A person's queue command is work too, and the same
    // lock refuses it; the sentence names the resource, the holder, and the end, because that is what
    // the person needs in order to ask the holder or wait.
    if let Some(locked) = aerie_store::lab::refusal_for_machine(
        context.store.pool(),
        &machine_id.to_string(),
        aerie_core::now_unix(),
    )
    .await?
    {
        return Err(AerieError::Busy(format!(
            "machine {machine} is the lab resource {}, held by {} until {}; a locked resource takes \
             no job",
            locked.resource, locked.owner, locked.until
        )));
    }
    // The row is a decision; the session is the fact. A job queued to a machine whose agent stopped
    // waits in a queue nobody reads until its own timeout, so the wait here is the same bounded one
    // the task dispatcher uses, for the same reconnect it covers.
    if !crate::dispatch::wait_for_session(
        &context.registry,
        &machine_id.to_string(),
        crate::dispatch::RECONNECT_GRACE,
    )
    .await?
    {
        return Err(AerieError::PolicyDenied(crate::dispatch::no_session(
            &machine_id.to_string(),
        )));
    }
    let machine_text = machine_id.to_string();
    let (risk, approval_id) = policy_decision(context, &machine_text, argv, approval).await?;
    let pool = context.store.pool();
    let job_id = aerie_core::JobId::new().to_string();
    // The declaration is parsed here, so a job that names a scope the agent cannot inject is
    // refused before the machine is woken for it.
    let declared = declared_secrets(secrets, subtask, argv)?;
    let secrets_json = serde_json::to_string(&declared)
        .map_err(|e| AerieError::Internal(format!("render the job's secrets: {e}")))?;
    let network_policy = network_policy(network)?;
    let new_job = aerie_store::jobs::NewJob {
        machine_id: &machine_text,
        conversation_id: None,
        argv,
        cwd: &cwd,
        env_json: "{}",
        risk_class: risk.as_str(),
        // The caller's policy or none: an unknown word is refused rather than quietly downgraded to
        // nothing, because a person who asked for `on` and got `off` would debug the wrong thing.
        // The machine's own egress is a **flag** and not a fourth word: `jobs.network_policy` is
        // checked against three (migration 0004) and SQLite cannot widen a CHECK constraint, and the
        // word would only ever mean "a container with an interface" anyway.
        network_policy,
        requested_by,
        container,
        secrets_json: &secrets_json,
    };
    record_job(pool, &job_id, &new_job, &approval_id, subtask).await?;
    // The container's one wide choice, beside the policy rather than inside it: a container has no
    // interface or the runtime's own, and "hub only" and "these hosts" are rules it cannot be given.
    if matches!(network.trim(), "egress" | "on") {
        aerie_store::jobs::set_network_egress(pool, &job_id).await?;
    }
    aerie_store::append_audit(
        pool,
        None,
        None,
        "job.queued",
        &serde_json::json!({
            "job_id": job_id,
            "machine_id": machine_text,
            "risk_class": risk.as_str(),
            "timeout_secs": timeout_secs,
            "approval_id": approval_id,
            "container": container,
        }),
    )
    .await?;
    tracing::info!(job_id = %job_id, machine_id = %machine_id, "job queued from the admin channel");
    Ok(job_id)
}

/// Chooses the machine for a job when the caller named none.
async fn resolve_machine(context: &Arc<HubContext>, machine: &str) -> Result<String> {
    if machine.trim().is_empty() {
        return match crate::dispatch::first(
            context.store.pool(),
            Some(&context.registry),
            crate::dispatch::RECONNECT_GRACE,
        )
        .await?
        {
            Some(row) => Ok(row.id),
            None => Err(AerieError::Busy(crate::dispatch::NO_TARGET.to_owned())),
        };
    }
    Ok(machine.to_owned())
}

/// Classifies the command and finds the approval it needs, if any.
async fn policy_decision(
    context: &Arc<HubContext>,
    machine: &str,
    argv: &[String],
    approval: Option<&str>,
) -> Result<(aerie_policy::RiskClass, Option<String>)> {
    let bundle = aerie_policy::PolicyBundle::from_json(crate::cli::DEFAULT_POLICY_BUNDLE)?;
    let capabilities = aerie_policy::CapabilitySet::baseline();
    let engine = aerie_policy::PolicyEngine::new(&bundle, &capabilities);
    let classified = engine.classify(argv)?;
    if let aerie_policy::Classified::HardDeny(reason) = classified {
        return Err(AerieError::PolicyDenied(reason));
    }
    let risk = classified.risk();
    // The classifier returns a class and not a reason text, so an installer
    // reason is the package manager that heads the vector.
    if risk == aerie_policy::RiskClass::R3 && aerie_store::artefacts::is_installer(argv) {
        // A hash check here cannot stop a change between this check and the
        // run, so the agent checks the same files again before it executes.
        aerie_store::artefacts::check_all(context.store.pool(), argv).await?;
    }
    let pool = context.store.pool();
    let approval_id = if risk.always_needs_approval() {
        // The agent refuses this as well. Refusing here means the job never
        // reaches the queue, so a refusal is not recorded as a failed run.
        let action_hash = aerie_policy::grant::action_hash(argv);
        let Some(found) =
            aerie_store::approvals::find_unconsumed(pool, machine, &action_hash).await?
        else {
            return Err(AerieError::PolicyDenied(format!(
                "{} needs a per-action approval for this exact command; run \
                 `aerie-hub approve --machine {machine} -- <command>` first",
                risk.label()
            )));
        };
        if let Some(requested) = approval
            && requested != found
        {
            return Err(AerieError::PolicyDenied(
                "the approval is not the unused grant for this machine and command".to_owned(),
            ));
        }
        Some(found)
    } else {
        if approval.is_some() {
            return Err(AerieError::Invalid(
                "this action needs no approval; do not pass one".to_owned(),
            ));
        }
        None
    };
    Ok((risk, approval_id))
}

/// Turns the caller's network word into the one the store records.
fn network_policy(network: &str) -> Result<&'static str> {
    match network.trim() {
        "" | "none" | "off" | "egress" | "on" => Ok("none"),
        "hub" => Ok("hub"),
        "allowlist" => Ok("allowlist"),
        other => Err(AerieError::Invalid(format!(
            "{other:?} is not a network policy; use none, egress, or allowlist"
        ))),
    }
}

/// Records the queued job, consuming its approval when one was named.
async fn record_job(
    pool: &sqlx::AnyPool,
    job_id: &str,
    new_job: &aerie_store::jobs::NewJob<'_>,
    approval_id: &Option<String>,
    subtask: Option<&SubtaskRef>,
) -> Result<()> {
    match (approval_id, subtask) {
        (Some(id), None) => {
            if !aerie_store::approvals::consume_and_queue(pool, id, new_job, job_id).await? {
                return Err(AerieError::PolicyDenied(
                    "the approval was already used or has expired".to_owned(),
                ));
            }
        }
        (Some(_), Some(_)) => {
            // The approval path writes the job itself, and this build has no one statement that
            // also writes the subtask link. Refusing is the safe direction: the job is not
            // queued without the attribution its secret request needs.
            return Err(AerieError::PolicyDenied(
                "a subtask process cannot use a per-action approval in this build".to_owned(),
            ));
        }
        (None, Some(subtask)) => {
            aerie_store::jobs::create_job_with_subtask(
                pool,
                new_job,
                job_id,
                &aerie_store::jobs::SubtaskLink {
                    id: subtask.id.clone(),
                    depth: subtask.depth,
                    budget_micros: subtask.budget_micros,
                },
            )
            .await?;
        }
        (None, None) => aerie_store::jobs::create_job(pool, new_job, job_id).await?,
    }
    Ok(())
}

/// Sends one request and returns one response.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no listener owns the socket, and
/// [`AerieError::Protocol`] when the answer is not a response.
pub async fn call(data_dir: &Path, request: &Request) -> Result<Response> {
    #[cfg(not(unix))]
    {
        let _ = (data_dir, request);
        Err(AerieError::Config(
            "the admin channel needs a Unix socket, which this host does not have".to_owned(),
        ))
    }
    #[cfg(unix)]
    {
        let path = socket_path(data_dir);
        let stream = tokio::net::UnixStream::connect(&path).await.map_err(|_| {
            AerieError::NotFound(format!(
                "no listener on {}; start the listener with `aerie-hub serve`",
                path.display()
            ))
        })?;
        let (read, mut write) = stream.into_split();
        let mut text = serde_json::to_string(request)
            .map_err(|e| AerieError::Protocol(format!("encode the request: {e}")))?;
        text.push('\n');
        write
            .write_all(text.as_bytes())
            .await
            .map_err(|e| AerieError::Protocol(format!("send the request: {e}")))?;
        let mut reader = BufReader::new(read);
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .await
            .map_err(|e| AerieError::Protocol(format!("read the response: {e}")))?;
        serde_json::from_str(&line)
            .map_err(|e| AerieError::Protocol(format!("the response is not valid: {e}")))
    }
}

/// One terminal connection to the listener.
///
/// The caller reads events and sends control lines. The listener closes the
/// terminal when the control sender is dropped and the socket closes.
pub struct PtyConnection {
    /// The events that the listener sends, in order.
    pub events: tokio::sync::mpsc::UnboundedReceiver<PtyEvent>,
    /// The control lines. The connection ends when this sender is dropped.
    pub control: tokio::sync::mpsc::UnboundedSender<PtyRequest>,
}

/// Opens one terminal connection to the listener.
///
/// The request must be [`Request::PtyOpen`]. The first event is
/// [`PtyEvent::Opened`] or [`PtyEvent::Rejected`].
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no listener owns the socket, and
/// [`AerieError::Protocol`] when the request or the connection fails.
pub async fn pty_session(data_dir: &Path, request: &Request) -> Result<PtyConnection> {
    #[cfg(not(unix))]
    {
        let _ = (data_dir, request);
        Err(AerieError::Config(
            "the admin channel needs a Unix socket, which this host does not have".to_owned(),
        ))
    }
    #[cfg(unix)]
    {
        let path = socket_path(data_dir);
        let stream = tokio::net::UnixStream::connect(&path).await.map_err(|_| {
            AerieError::NotFound(format!(
                "no listener on {}; start the listener with `aerie-hub serve`",
                path.display()
            ))
        })?;
        let (read, mut write) = stream.into_split();
        let mut text = serde_json::to_string(request)
            .map_err(|e| AerieError::Protocol(format!("encode the request: {e}")))?;
        text.push('\n');
        write
            .write_all(text.as_bytes())
            .await
            .map_err(|e| AerieError::Protocol(format!("send the request: {e}")))?;
        let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
        let (control, mut controls) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut reader = BufReader::new(read);
            let mut line = String::new();
            // A control line that cannot be written means the connection is gone, and that is a
            // reason to stop *sending* and not a reason to stop reading: the hub's last word — a
            // refusal, an exit code — may still be in flight, and dropping the reader here lost it.
            // The client then saw a closed channel and reported success for a command that never
            // ran (issue #44).
            let mut can_send = true;
            loop {
                tokio::select! {
                    read = reader.read_line(&mut line) => {
                        let read = match read {
                            Ok(read) => read,
                            Err(_) => return,
                        };
                        if read == 0 {
                            return;
                        }
                        match serde_json::from_str::<PtyEvent>(&line) {
                            Ok(event) => {
                                if events.send(event).is_err() {
                                    return;
                                }
                            }
                            Err(error) => {
                                let _ = events.send(PtyEvent::Error {
                                    message: format!("the terminal event is not valid: {error}"),
                                });
                                return;
                            }
                        }
                        line.clear();
                    }
                    control = controls.recv(), if can_send => {
                        let Some(control) = control else {
                            // Every sender is gone, so there is nothing left to send and the
                            // session is still worth reading.
                            can_send = false;
                            continue;
                        };
                        let Ok(mut text) = serde_json::to_string(&control) else {
                            can_send = false;
                            continue;
                        };
                        text.push('\n');
                        if write.write_all(text.as_bytes()).await.is_err() {
                            can_send = false;
                        }
                    }
                }
            }
        });
        Ok(PtyConnection {
            events: receiver,
            control,
        })
    }
}

/// A live desktop stream that this process reads through the admin channel.
///
/// The events are the same ones the API listener would have read from the agent
/// directly, so the route above treats a local session and a relayed one the same
/// way.
#[cfg(unix)]
pub struct DesktopConnection {
    /// The events of the stream, in order.
    pub events: tokio::sync::mpsc::UnboundedReceiver<DesktopEvent>,
    /// The control lines to send.
    pub control: tokio::sync::mpsc::UnboundedSender<DesktopControl>,
}

/// The same stream on a host without Unix sockets.
///
/// The relay is never opened there, because [`desktop_session`] refuses. The
/// type still exists so the API route has one shape to compile against: a
/// platform-specific type in a match arm would make the route a `cfg` puzzle
/// for no benefit.
#[cfg(not(unix))]
pub struct DesktopConnection {
    /// The events of the stream, in order.
    pub events: tokio::sync::mpsc::UnboundedReceiver<DesktopEvent>,
    /// The control lines to send.
    pub control: tokio::sync::mpsc::UnboundedSender<DesktopControl>,
}

/// Opens a desktop stream through the admin channel.
///
/// # Errors
///
/// Returns [`AerieError::Config`] where there is no Unix socket, and
/// [`AerieError::NotFound`] when no listener is running.
#[cfg(unix)]
pub async fn desktop_session(data_dir: &Path, request: &Request) -> Result<DesktopConnection> {
    let path = socket_path(data_dir);
    let stream = tokio::net::UnixStream::connect(&path).await.map_err(|_| {
        AerieError::NotFound(format!(
            "no listener on {}; start the listener with `aerie-hub serve`",
            path.display()
        ))
    })?;
    let (read, mut write) = stream.into_split();
    let mut text = serde_json::to_string(request)
        .map_err(|e| AerieError::Protocol(format!("encode the request: {e}")))?;
    text.push('\n');
    write
        .write_all(text.as_bytes())
        .await
        .map_err(|e| AerieError::Protocol(format!("send the request: {e}")))?;
    let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
    let (control, mut controls) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut reader = BufReader::new(read);
        let mut line = String::new();
        loop {
            tokio::select! {
                read = reader.read_line(&mut line) => {
                    let read = match read {
                        Ok(read) => read,
                        Err(_) => return,
                    };
                    if read == 0 {
                        return;
                    }
                    match serde_json::from_str::<DesktopEvent>(&line) {
                        Ok(event) => {
                            if events.send(event).is_err() {
                                return;
                            }
                        }
                        Err(error) => {
                            let _ = events.send(DesktopEvent::Error {
                                message: format!("the desktop event is not valid: {error}"),
                            });
                            return;
                        }
                    }
                    line.clear();
                }
                control = controls.recv() => {
                    let Some(control) = control else {
                        return;
                    };
                    let Ok(mut text) = serde_json::to_string(&control) else {
                        return;
                    };
                    text.push('\n');
                    if write.write_all(text.as_bytes()).await.is_err() {
                        return;
                    }
                }
            }
        }
    });
    Ok(DesktopConnection {
        events: receiver,
        control,
    })
}

/// Refuses a desktop stream on a host without Unix sockets.
///
/// # Errors
///
/// Always returns [`AerieError::Config`], because the admin channel is a Unix
/// stream and a relay with no socket would be a listener with no way to reach it.
#[cfg(not(unix))]
pub async fn desktop_session(_data_dir: &Path, _request: &Request) -> Result<DesktopConnection> {
    Err(AerieError::Config(
        "the admin channel needs a Unix socket, which this host does not have".to_owned(),
    ))
}

/// Returns true when a listener owns the socket.
#[must_use]
pub fn is_listening(data_dir: &Path) -> bool {
    socket_path(data_dir).exists()
}

/// Removes the socket file, for a clean shutdown.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the file exists and cannot be removed.
pub fn remove_socket(data_dir: &Path) -> Result<()> {
    let path = socket_path(data_dir);
    if path.exists() {
        std::fs::remove_file(&path)
            .map_err(|e| AerieError::Storage(format!("remove the socket: {e}")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_request_with_a_secret_round_trips() {
        // The declaration travels to the listener as part of the request, so a field that is
        // dropped in serialisation would look like a job that asked for nothing.
        request_round_trips(Request::Run {
            machine: "m-1".to_owned(),
            argv: vec!["uname".to_owned()],
            cwd: "/tmp".to_owned(),
            timeout_secs: 30,
            approval: None,
            secrets: vec!["secret://vault/db#password:fd:AERIE_SECRET_FD".to_owned()],
            container: None,
            network: String::new(),
            subtask: None,
            requested_by: None,
        });
    }

    #[test]
    fn a_secret_declaration_is_parsed_before_the_machine_is_woken() {
        // The three scopes, and the default: a declaration without a scope is standard input.
        let parsed = declared_secrets(
            &[
                "secret://vault/db#password".to_owned(),
                "secret://vault/db#token:fd:AERIE_SECRET_FD".to_owned(),
                "-:file:DB_PASSWORD_FILE".to_owned(),
            ],
            None,
            &[],
        )
        .unwrap();
        assert_eq!(parsed[0].scope, "stdin");
        assert_eq!(parsed[0].reference, "secret://vault/db#password");
        assert_eq!(parsed[1].scope, "fd");
        assert_eq!(parsed[1].field, "AERIE_SECRET_FD");
        assert_eq!(parsed[2].reference, "", "a dash names no provider");
        assert_eq!(parsed[2].scope, "file");
        // A subtask's declaration names the subtask in the sentence the owner reads.
        let for_subtask = declared_secrets(
            &["secret://vault/db#password".to_owned()],
            Some(&SubtaskRef {
                id: "sub-1".to_owned(),
                depth: 1,
                budget_micros: 0,
            }),
            &[
                "psql".to_owned(),
                "--file".to_owned(),
                "report.sql".to_owned(),
            ],
        )
        .unwrap();
        assert!(
            for_subtask[0].purpose.contains("sub-1"),
            "{}",
            for_subtask[0].purpose
        );

        // A descriptor or file secret without a variable cannot be read by any child, and a
        // scope this build has no injector for is refused here rather than on the machine.
        for bad in [
            "secret://vault/db#token:fd",
            "secret://vault/db#token:file",
            "secret://vault/db#token:mqueue",
            "not-a-reference:stdin",
        ] {
            assert!(
                declared_secrets(&[bad.to_owned()], None, &[]).is_err(),
                "{bad} must be refused"
            );
        }
    }

    fn request_round_trips(request: Request) {
        let text = serde_json::to_string(&request).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&text).unwrap(), request);
    }

    #[test]
    fn a_container_request_carries_the_workspace_and_the_network() {
        // The request is the only way the machine learns what to mount and what the container may
        // reach, so a field that serialisation dropped would be a computer with the wrong reach.
        request_round_trips(Request::ContainerStart {
            machine: "m-1".to_owned(),
            bot: "Aerie".to_owned(),
            image: "alpine:3.20".to_owned(),
            network: "none".to_owned(),
            workspace: "/srv/aerie/workspaces/clients/acme".to_owned(),
        });
        request_round_trips(Request::ContainerStop {
            machine: "m-1".to_owned(),
            container: "ctr-1".to_owned(),
        });
        request_round_trips(Request::ContainerCheck {
            machine: "m-1".to_owned(),
            container: "ctr-1".to_owned(),
        });
    }

    #[cfg(unix)]
    #[test]
    fn the_window_word_for_a_policy_becomes_the_agents_word() {
        // `off` is what a person chose; `none` is what the machine is told. `on` is the machine's own
        // egress, and the two a container cannot express are carried rather than widened, so the
        // machine's refusal is the one the row records.
        use aerie_policy::NetworkPolicy;
        assert_eq!(container_network("off").unwrap(), NetworkPolicy::None);
        assert_eq!(container_network("none").unwrap(), NetworkPolicy::None);
        assert_eq!(container_network("on").unwrap(), NetworkPolicy::Full);
        assert_eq!(container_network("egress").unwrap(), NetworkPolicy::Full);
        assert_eq!(
            container_network("allowlist").unwrap(),
            NetworkPolicy::Allowlist
        );
        assert!(container_network("whatever").is_err());
    }

    #[test]
    fn a_run_request_round_trips() {
        request_round_trips(Request::Run {
            machine: "m-1".to_owned(),
            argv: vec!["uname".to_owned(), "-a".to_owned()],
            cwd: "/tmp".to_owned(),
            timeout_secs: 30,
            approval: None,
            secrets: Vec::new(),
            container: None,
            network: String::new(),
            subtask: None,
            requested_by: None,
        });
        request_round_trips(Request::Run {
            machine: "m-1".to_owned(),
            argv: vec!["rm".to_owned(), "-rf".to_owned(), "/srv/app".to_owned()],
            cwd: "/tmp".to_owned(),
            timeout_secs: 30,
            approval: Some("a-1".to_owned()),
            container: None,
            secrets: Vec::new(),
            network: String::new(),
            subtask: Some(SubtaskRef {
                id: "sub-1".to_owned(),
                depth: 1,
                budget_micros: 500,
            }),
            requested_by: Some("builder".to_owned()),
        });
    }

    #[test]
    fn an_unapproved_run_request_omits_the_field() {
        let text = serde_json::to_string(&Request::Run {
            machine: "m-1".to_owned(),
            argv: vec!["uname".to_owned()],
            cwd: "/tmp".to_owned(),
            timeout_secs: 30,
            approval: None,
            container: None,
            secrets: Vec::new(),
            network: String::new(),
            subtask: None,
            requested_by: None,
        })
        .unwrap();
        assert!(!text.contains("approval"));
    }

    #[test]
    fn a_pty_request_round_trips() {
        request_round_trips(Request::PtyOpen {
            machine: "m-1".to_owned(),
            argv: vec!["/bin/bash".to_owned()],
            cwd: "/tmp".to_owned(),
            cols: 120,
            rows: 40,
            read_only: false,
            approval: None,
        });
        request_round_trips(Request::PtyOpen {
            machine: "m-1".to_owned(),
            argv: vec!["/bin/sh".to_owned()],
            cwd: "/tmp".to_owned(),
            cols: 80,
            rows: 24,
            read_only: true,
            approval: Some("a-1".to_owned()),
        });
        request_round_trips(Request::PtyClose {
            terminal: "t-1".to_owned(),
        });
    }

    #[test]
    fn a_pty_control_round_trips() {
        for control in [
            PtyRequest::Input {
                data_hex: "6869".to_owned(),
            },
            PtyRequest::Resize {
                cols: 100,
                rows: 30,
            },
            PtyRequest::Close,
        ] {
            let text = serde_json::to_string(&control).unwrap();
            assert_eq!(serde_json::from_str::<PtyRequest>(&text).unwrap(), control);
        }
    }

    #[test]
    fn a_pty_event_round_trips() {
        for event in [
            PtyEvent::Opened {
                terminal_id: "t-1".to_owned(),
            },
            PtyEvent::Output {
                data_hex: "6869".to_owned(),
            },
            PtyEvent::Closed { exit_code: Some(0) },
            PtyEvent::Closed { exit_code: None },
            PtyEvent::Error {
                message: "the terminal did not start".to_owned(),
            },
            PtyEvent::Rejected {
                code: "policy_denied".to_owned(),
                message: "needs an approval".to_owned(),
            },
        ] {
            let text = serde_json::to_string(&event).unwrap();
            assert_eq!(serde_json::from_str::<PtyEvent>(&text).unwrap(), event);
        }
    }

    #[test]
    fn a_pty_response_round_trips() {
        let response = Response::Closed {
            terminal_id: "t-1".to_owned(),
        };
        let text = serde_json::to_string(&response).unwrap();
        assert_eq!(serde_json::from_str::<Response>(&text).unwrap(), response);
    }

    #[test]
    fn a_pty_event_rejects_an_unknown_field() {
        assert!(
            serde_json::from_str::<PtyEvent>(r#"{"event":"opened","terminal_id":"t","x":1}"#)
                .is_err()
        );
    }

    #[test]
    fn a_fleet_stop_round_trips() {
        request_round_trips(Request::FleetStop {
            reason: "drill".to_owned(),
            machine: None,
        });
        request_round_trips(Request::FleetStop {
            reason: "drill".to_owned(),
            machine: Some("m-1".to_owned()),
        });
    }

    #[test]
    fn a_scoped_fleet_request_round_trips() {
        request_round_trips(Request::FleetRelease {
            machine: Some("m-1".to_owned()),
            approval: None,
        });
        request_round_trips(Request::FleetRelease {
            machine: Some("m-1".to_owned()),
            approval: Some("a-1".to_owned()),
        });
        request_round_trips(Request::FleetStatus {
            machine: Some("m-1".to_owned()),
        });
        request_round_trips(Request::FleetStatus { machine: None });
    }

    #[test]
    fn an_unscoped_fleet_request_round_trips_without_a_machine() {
        let text = serde_json::to_string(&Request::FleetStatus { machine: None }).unwrap();
        assert_eq!(text, r#"{"request":"fleet_status"}"#);
        let text = serde_json::to_string(&Request::FleetRelease {
            machine: None,
            approval: None,
        })
        .unwrap();
        assert_eq!(text, r#"{"request":"fleet_release"}"#);
        assert_eq!(
            serde_json::from_str::<Request>(r#"{"request":"fleet_stop","reason":"drill"}"#)
                .unwrap(),
            Request::FleetStop {
                reason: "drill".to_owned(),
                machine: None,
            }
        );
    }

    #[test]
    fn a_fleet_answer_round_trips() {
        let response = Response::Fleet {
            held: true,
            reason: "drill".to_owned(),
            since: 1_700_000_000,
            running: 2,
            machine: None,
        };
        let text = serde_json::to_string(&response).unwrap();
        assert_eq!(serde_json::from_str::<Response>(&text).unwrap(), response);

        let response = Response::Fleet {
            held: true,
            reason: "drill".to_owned(),
            since: 1_700_000_000,
            running: 2,
            machine: Some("m-1".to_owned()),
        };
        let text = serde_json::to_string(&response).unwrap();
        assert_eq!(serde_json::from_str::<Response>(&text).unwrap(), response);
    }

    #[test]
    fn a_task_request_round_trips() {
        request_round_trips(Request::TaskDispatch {
            task: "t-1".to_owned(),
        });
        request_round_trips(Request::TaskCollect {
            task: "t-1".to_owned(),
        });
        request_round_trips(Request::TaskRelease {
            parent: "t-1".to_owned(),
        });
        let text = serde_json::to_string(&Request::TaskRelease {
            parent: "t-1".to_owned(),
        })
        .unwrap();
        assert_eq!(text, r#"{"request":"task_release","parent":"t-1"}"#);
        let text = serde_json::to_string(&Request::TaskDispatch {
            task: "t-1".to_owned(),
        })
        .unwrap();
        assert_eq!(text, r#"{"request":"task_dispatch","task":"t-1"}"#);
    }

    #[test]
    fn a_task_answer_round_trips() {
        let response = Response::Task {
            state: "done".to_owned(),
            exit_code: Some(0),
            stdout_tail: "ok\n".to_owned(),
            stderr_tail: "a warning\n".to_owned(),
            reason: Some("the machine was revoked".to_owned()),
        };
        let text = serde_json::to_string(&response).unwrap();
        assert_eq!(serde_json::from_str::<Response>(&text).unwrap(), response);
        let response = Response::Task {
            state: "running".to_owned(),
            exit_code: None,
            stdout_tail: String::new(),
            stderr_tail: String::new(),
            reason: None,
        };
        let text = serde_json::to_string(&response).unwrap();
        assert_eq!(serde_json::from_str::<Response>(&text).unwrap(), response);
    }

    #[test]
    fn an_unknown_field_is_refused() {
        let text = r#"{"request":"job_status","job":"j","extra":1}"#;
        assert!(serde_json::from_str::<Request>(text).is_err());
    }

    #[test]
    fn an_unknown_request_is_refused() {
        assert!(serde_json::from_str::<Request>(r#"{"request":"reboot"}"#).is_err());
    }

    #[test]
    fn a_response_round_trips() {
        let response = Response::Status {
            status: "exited".to_owned(),
            exit_code: Some(0),
            stdout: "ok\n".to_owned(),
            stderr: String::new(),
            output_gap: false,
            reason: None,
        };
        let text = serde_json::to_string(&response).unwrap();
        assert_eq!(serde_json::from_str::<Response>(&text).unwrap(), response);
    }

    #[cfg(unix)]
    mod approvals {
        use super::*;
        use crate::session::SessionRegistry;
        use aerie_store::Store;

        const MACHINE: &str = "00000000-0000-0000-0000-000000000001";

        fn master() -> aerie_store::secret_store::MasterKey {
            aerie_store::secret_store::MasterKey::from_bytes([9u8; 32])
        }

        async fn context() -> (Arc<HubContext>, Store) {
            let store = Store::open_memory().await.unwrap();
            aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
                .await
                .unwrap();
            aerie_store::test_support::insert_machine(store.pool(), MACHINE).await;
            // The fake agent is connected: a job is queued to a session, not to a row.
            let registry = SessionRegistry::new();
            registry
                .attach_with_close(&aerie_core::MachineId::parse(MACHINE).unwrap())
                .unwrap();
            let context = Arc::new(HubContext {
                store: store.clone(),
                registry,
                approval_public_key: String::new(),
                approval_key_id: String::new(),
                heartbeat_interval_secs: 5,
                spill_root: std::env::temp_dir(),
                data_dir: std::path::PathBuf::new(),
                allowed_subnets: Vec::new(),
                draining: std::sync::atomic::AtomicBool::new(false),
            });
            (context, store)
        }

        fn r2_argv() -> Vec<String> {
            vec![
                "rm".to_owned(),
                "-rf".to_owned(),
                "/opt/data/build".to_owned(),
            ]
        }

        #[tokio::test]
        async fn a_terminal_grant_verifies_for_the_agent() {
            let (context, store) = context().await;
            let argv = r2_argv();
            let hash = aerie_policy::grant::action_hash(&argv);
            let owner = aerie_store::current_owner(store.pool()).await.unwrap();
            let id = aerie_store::approvals::issue(
                store.pool(),
                &master(),
                MACHINE,
                &hash,
                &owner.user_id.to_string(),
                300,
            )
            .await
            .unwrap();
            let grant = terminal_grant(&context, &id).await.unwrap();
            // Verify the way the agent does: with the public half only.
            let key = aerie_store::hub_keys::active(store.pool())
                .await
                .unwrap()
                .unwrap();
            let bytes: [u8; 32] = aerie_core::hash::hex_decode(&key.public_key)
                .unwrap()
                .try_into()
                .unwrap();
            let verifying = ed25519_dalek::VerifyingKey::from_bytes(&bytes).unwrap();
            grant
                .verify(&verifying, &hash, aerie_core::now_unix())
                .unwrap();
            assert_eq!(grant.body.machine_id, MACHINE);
            assert_eq!(grant.key_id, key.key_id);
            assert!(
                grant
                    .verify(&verifying, &hash, grant.body.expires_at)
                    .is_err(),
                "an expired grant is refused"
            );
            store.close().await;
        }

        async fn grant(store: &Store) -> String {
            grant_for(store, &r2_argv()).await
        }

        async fn grant_for(store: &Store, argv: &[String]) -> String {
            let owner = aerie_store::current_owner(store.pool()).await.unwrap();
            let hash = aerie_policy::grant::action_hash(argv);
            aerie_store::approvals::issue(
                store.pool(),
                &master(),
                MACHINE,
                &hash,
                &owner.user_id.to_string(),
                300,
            )
            .await
            .unwrap()
        }

        #[tokio::test]
        async fn an_r2_job_without_a_grant_is_refused_and_writes_no_row() {
            let (context, store) = context().await;
            let error = queue(
                &context,
                MACHINE,
                &r2_argv(),
                ".".to_owned(),
                30,
                None,
                &[],
                None,
                "none",
                None,
                None,
            )
            .await
            .unwrap_err();
            assert!(
                matches!(error, AerieError::PolicyDenied(_)),
                "unexpected error: {error:?}"
            );
            assert_eq!(aerie_store::test_support::job_count(store.pool()).await, 0);
        }

        #[tokio::test]
        async fn an_r2_job_with_a_grant_runs_once() {
            let (context, store) = context().await;
            let id = grant(&store).await;
            let job_id = queue(
                &context,
                MACHINE,
                &r2_argv(),
                ".".to_owned(),
                30,
                Some(&id),
                &[],
                None,
                "none",
                None,
                None,
            )
            .await
            .unwrap();
            assert!(!job_id.is_empty());
            assert_eq!(aerie_store::test_support::job_count(store.pool()).await, 1);
            assert!(
                !aerie_store::approvals::consume(store.pool(), &id)
                    .await
                    .unwrap()
            );

            let error = queue(
                &context,
                MACHINE,
                &r2_argv(),
                ".".to_owned(),
                30,
                Some(&id),
                &[],
                None,
                "none",
                None,
                None,
            )
            .await
            .unwrap_err();
            assert!(
                matches!(error, AerieError::PolicyDenied(_)),
                "unexpected error: {error:?}"
            );
            assert_eq!(aerie_store::test_support::job_count(store.pool()).await, 1);
        }

        #[tokio::test]
        async fn an_edited_approval_row_is_refused_by_the_gate() {
            let (context, store) = context().await;
            let id = grant(&store).await;
            sqlx::query("UPDATE approvals SET expires_at = expires_at + 1000 WHERE id = $1")
                .bind(&id)
                .execute(store.pool())
                .await
                .unwrap();
            let error = queue(
                &context,
                MACHINE,
                &r2_argv(),
                ".".to_owned(),
                30,
                Some(&id),
                &[],
                None,
                "none",
                None,
                None,
            )
            .await
            .unwrap_err();
            assert!(
                matches!(&error, AerieError::PolicyDenied(message) if message == "the approval is not signed by this hub"),
                "unexpected error: {error:?}"
            );
            assert_eq!(aerie_store::test_support::job_count(store.pool()).await, 0);
        }

        #[tokio::test]
        async fn a_grant_for_another_command_does_not_allow_the_job() {
            let (context, store) = context().await;
            let id = grant(&store).await;
            let other = vec![
                "rm".to_owned(),
                "-rf".to_owned(),
                "/opt/data/other".to_owned(),
            ];
            let error = queue(
                &context,
                MACHINE,
                &other,
                ".".to_owned(),
                30,
                Some(&id),
                &[],
                None,
                "none",
                None,
                None,
            )
            .await
            .unwrap_err();
            assert!(
                matches!(error, AerieError::PolicyDenied(_)),
                "unexpected error: {error:?}"
            );
            assert_eq!(aerie_store::test_support::job_count(store.pool()).await, 0);
        }

        async fn release_grant(store: &Store) -> String {
            let owner = aerie_store::current_owner(store.pool()).await.unwrap();
            let hash = aerie_policy::grant::action_hash(&release_action(Some(MACHINE)));
            aerie_store::approvals::issue(
                store.pool(),
                &master(),
                MACHINE,
                &hash,
                &owner.user_id.to_string(),
                300,
            )
            .await
            .unwrap()
        }

        async fn hold(store: &Store) {
            aerie_store::fleet::hold_machine(store.pool(), MACHINE, "drill")
                .await
                .unwrap();
        }

        #[tokio::test]
        async fn a_release_without_an_approval_is_refused_and_the_hold_stays() {
            let (context, store) = context().await;
            hold(&store).await;
            let error = release(&context, Some(MACHINE), None).await.unwrap_err();
            assert!(
                matches!(error, AerieError::Invalid(_)),
                "unexpected error: {error:?}"
            );
            assert!(
                aerie_store::fleet::machine_hold(store.pool(), MACHINE)
                    .await
                    .unwrap()
                    .is_some()
            );
        }

        #[tokio::test]
        async fn a_release_with_a_consumed_approval_is_refused() {
            let (context, store) = context().await;
            let id = release_grant(&store).await;
            assert!(
                aerie_store::approvals::consume(store.pool(), &id)
                    .await
                    .unwrap()
            );
            hold(&store).await;
            let error = release(&context, Some(MACHINE), Some(&id))
                .await
                .unwrap_err();
            assert!(
                matches!(error, AerieError::Invalid(_)),
                "unexpected error: {error:?}"
            );
            assert!(
                aerie_store::fleet::machine_hold(store.pool(), MACHINE)
                    .await
                    .unwrap()
                    .is_some()
            );
        }

        #[tokio::test]
        async fn a_release_with_a_fresh_approval_clears_the_hold_and_consumes_it() {
            let (context, store) = context().await;
            let id = release_grant(&store).await;
            hold(&store).await;
            let response = release(&context, Some(MACHINE), Some(&id)).await.unwrap();
            match response {
                Response::Fleet {
                    held,
                    reason,
                    machine,
                    ..
                } => {
                    assert!(!held);
                    assert!(reason.is_empty());
                    assert_eq!(machine.as_deref(), Some(MACHINE));
                }
                other => panic!("unexpected answer: {other:?}"),
            }
            assert!(
                aerie_store::fleet::machine_hold(store.pool(), MACHINE)
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(
                !aerie_store::approvals::consume(store.pool(), &id)
                    .await
                    .unwrap()
            );
        }

        #[tokio::test]
        async fn an_empty_terminal_command_is_refused() {
            let (context, _store) = context().await;
            let request = TerminalOpen {
                machine: MACHINE.to_owned(),
                argv: Vec::new(),
                cwd: ".".to_owned(),
                cols: 80,
                rows: 24,
                read_only: false,
                approval: None,
            };
            let error = open_terminal(&context, &request).await.unwrap_err();
            assert_eq!(error.code(), "invalid");
        }

        #[tokio::test]
        async fn a_terminal_with_arguments_reaches_the_agent() {
            let (context, _store) = context().await;
            let request = TerminalOpen {
                machine: MACHINE.to_owned(),
                argv: vec!["/bin/cat".to_owned(), "/etc/hostname".to_owned()],
                cwd: ".".to_owned(),
                cols: 80,
                rows: 24,
                read_only: false,
                approval: None,
            };
            let error = open_terminal(&context, &request).await.unwrap_err();
            assert_eq!(
                error.code(),
                "not_found",
                "the request moved past the argument check to a machine without a session"
            );
        }

        #[tokio::test]
        async fn a_close_for_an_unknown_terminal_is_refused() {
            let (context, _store) = context().await;
            let dir = tempfile::tempdir().unwrap();
            let server = tokio::spawn({
                let dir = dir.path().to_path_buf();
                let context = Arc::clone(&context);
                async move { serve(&dir, context).await }
            });
            let path = socket_path(dir.path());
            for _ in 0..200 {
                if path.exists() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            let response = call(
                dir.path(),
                &Request::PtyClose {
                    terminal: "t-1".to_owned(),
                },
            )
            .await
            .unwrap();
            match response {
                Response::Rejected { code, .. } => assert_eq!(code, "not_found"),
                other => panic!("unexpected answer: {other:?}"),
            }
            server.abort();
        }

        fn installer_argv(file: &Path) -> Vec<String> {
            vec![
                "apt-get".to_owned(),
                "install".to_owned(),
                "-y".to_owned(),
                file.display().to_string(),
            ]
        }

        #[tokio::test]
        async fn an_r3_installer_without_a_record_is_refused_and_writes_no_row() {
            let (context, store) = context().await;
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("aerie.deb");
            std::fs::write(&file, b"payload").unwrap();
            let argv = installer_argv(&file);
            let error = queue(
                &context,
                MACHINE,
                &argv,
                ".".to_owned(),
                30,
                None,
                &[],
                None,
                "none",
                None,
                None,
            )
            .await
            .unwrap_err();
            assert!(
                matches!(&error, AerieError::PolicyDenied(message) if message.contains("no verified artefact record")),
                "unexpected error: {error:?}"
            );
            assert_eq!(aerie_store::test_support::job_count(store.pool()).await, 0);
        }

        #[tokio::test]
        async fn an_r3_installer_with_a_record_is_accepted() {
            let (context, store) = context().await;
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("aerie.deb");
            std::fs::write(&file, b"payload").unwrap();
            let sha256 = aerie_core::hash::sha256_file_hex(&file).unwrap();
            aerie_store::artefacts::record(store.pool(), &file, &sha256, "sig", "key")
                .await
                .unwrap();
            let argv = installer_argv(&file);
            let id = grant_for(&store, &argv).await;
            let job_id = queue(
                &context,
                MACHINE,
                &argv,
                ".".to_owned(),
                30,
                Some(&id),
                &[],
                None,
                "none",
                None,
                None,
            )
            .await
            .unwrap();
            assert!(!job_id.is_empty());
            assert_eq!(aerie_store::test_support::job_count(store.pool()).await, 1);
        }

        #[tokio::test]
        async fn an_installer_file_changed_after_verification_is_refused() {
            let (context, store) = context().await;
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("aerie.deb");
            std::fs::write(&file, b"payload").unwrap();
            let sha256 = aerie_core::hash::sha256_file_hex(&file).unwrap();
            aerie_store::artefacts::record(store.pool(), &file, &sha256, "sig", "key")
                .await
                .unwrap();
            std::fs::write(&file, b"tampered payload").unwrap();
            let argv = installer_argv(&file);
            let error = queue(
                &context,
                MACHINE,
                &argv,
                ".".to_owned(),
                30,
                None,
                &[],
                None,
                "none",
                None,
                None,
            )
            .await
            .unwrap_err();
            assert!(
                matches!(&error, AerieError::PolicyDenied(message) if message.contains("changed after it was verified")),
                "unexpected error: {error:?}"
            );
            assert_eq!(aerie_store::test_support::job_count(store.pool()).await, 0);
        }
    }

    #[cfg(unix)]
    mod task_requests {
        use super::*;
        use crate::session::SessionRegistry;
        use aerie_store::Store;

        const MACHINE: &str = "00000000-0000-0000-0000-000000000001";

        async fn context() -> (Arc<HubContext>, Store) {
            let store = Store::open_memory().await.unwrap();
            aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
                .await
                .unwrap();
            let registry = SessionRegistry::new();
            registry
                .attach_with_close(&aerie_core::MachineId::parse(MACHINE).unwrap())
                .unwrap();
            let context = Arc::new(HubContext {
                store: store.clone(),
                registry,
                approval_public_key: String::new(),
                approval_key_id: String::new(),
                heartbeat_interval_secs: 5,
                spill_root: std::env::temp_dir(),
                data_dir: std::path::PathBuf::new(),
                allowed_subnets: Vec::new(),
                draining: std::sync::atomic::AtomicBool::new(false),
            });
            (context, store)
        }

        async fn task(store: &Store) -> String {
            let owner = aerie_store::current_owner(store.pool())
                .await
                .unwrap()
                .user_id
                .to_string();
            let payload = serde_json::json!({
                "machine": MACHINE,
                "argv": ["uname", "-a"],
            });
            aerie_store::tasks::create(store.pool(), "a task", None, &owner, &payload.to_string())
                .await
                .unwrap()
        }

        async fn child_task(store: &Store, parent: &str) -> String {
            let owner = aerie_store::current_owner(store.pool())
                .await
                .unwrap()
                .user_id
                .to_string();
            let payload = serde_json::json!({
                "machine": MACHINE,
                "argv": ["uname", "-a"],
            });
            aerie_store::tasks::create(
                store.pool(),
                "a child",
                Some(parent),
                &owner,
                &payload.to_string(),
            )
            .await
            .unwrap()
        }

        #[tokio::test]
        async fn a_dispatch_of_a_non_pending_task_names_the_state() {
            let (context, store) = context().await;
            aerie_store::test_support::insert_machine(store.pool(), MACHINE).await;
            let id = task(&store).await;
            aerie_store::tasks::claim(store.pool(), &id, MACHINE)
                .await
                .unwrap();

            let response = answer(&context, Request::TaskDispatch { task: id.clone() }).await;

            let Response::Rejected { code, message } = response else {
                panic!("expected a refusal, got {response:?}");
            };
            assert_eq!(code, "policy_denied");
            assert!(message.contains(&id), "{message}");
            assert!(message.contains("claimed"), "{message}");
        }

        #[tokio::test]
        async fn a_job_for_a_machine_with_no_agent_says_so_instead_of_queueing() {
            // The row says `active`, so the old gate let the job through and it waited out its
            // timeout. The refusal names the fact that is missing and writes no job.
            const OTHER: &str = "00000000-0000-0000-0000-000000000002";
            let (context, store) = context().await;
            aerie_store::test_support::insert_machine(store.pool(), OTHER).await;

            let error = queue(
                &context,
                OTHER,
                &["uname".to_owned(), "-a".to_owned()],
                ".".to_owned(),
                30,
                None,
                &[],
                None,
                "none",
                None,
                None,
            )
            .await
            .unwrap_err();

            assert!(
                matches!(&error, AerieError::PolicyDenied(message) if message.contains("no agent is connected")),
                "{error:?}"
            );
            assert_eq!(aerie_store::test_support::job_count(store.pool()).await, 0);
        }

        #[tokio::test]
        async fn a_collect_of_a_finished_task_reports_done_and_the_exit_code() {
            let (context, store) = context().await;
            aerie_store::test_support::insert_machine(store.pool(), MACHINE).await;
            let id = task(&store).await;
            let job_id = crate::tasks::dispatch(&context, &id).await.unwrap();
            aerie_store::jobs::finish_job(
                store.pool(),
                &job_id,
                aerie_store::jobs::JobStatus::Exited,
                Some(0),
                None,
            )
            .await
            .unwrap();

            let response = answer(&context, Request::TaskCollect { task: id }).await;

            assert_eq!(
                response,
                Response::Task {
                    state: "done".to_owned(),
                    exit_code: Some(0),
                    stdout_tail: String::new(),
                    stderr_tail: String::new(),
                    reason: None,
                }
            );
        }

        #[tokio::test]
        async fn a_release_of_a_task_that_is_not_done_names_the_state() {
            let (context, store) = context().await;
            aerie_store::test_support::insert_machine(store.pool(), MACHINE).await;
            let id = task(&store).await;
            let child = child_task(&store, &id).await;
            aerie_store::tasks::claim(store.pool(), &id, MACHINE)
                .await
                .unwrap();

            let response = answer(&context, Request::TaskRelease { parent: id.clone() }).await;

            let Response::Rejected { code, message } = response else {
                panic!("expected a refusal, got {response:?}");
            };
            assert_eq!(code, "policy_denied");
            assert!(message.contains(&id), "{message}");
            assert!(message.contains("claimed"), "{message}");
            let stored = aerie_store::tasks::get(store.pool(), &child).await.unwrap();
            assert_eq!(stored.state, "pending");
        }

        #[tokio::test]
        async fn a_release_of_a_failed_parent_answers_with_an_empty_list() {
            let (context, store) = context().await;
            aerie_store::test_support::insert_machine(store.pool(), MACHINE).await;
            let id = task(&store).await;
            let child = child_task(&store, &id).await;
            aerie_store::tasks::claim(store.pool(), &id, MACHINE)
                .await
                .unwrap();
            aerie_store::tasks::finish(store.pool(), &id, "failed", None)
                .await
                .unwrap();

            let response = answer(&context, Request::TaskRelease { parent: id.clone() }).await;

            assert_eq!(
                response,
                Response::Released {
                    job_ids: Vec::new()
                }
            );
            let stored = aerie_store::tasks::get(store.pool(), &child).await.unwrap();
            assert_eq!(stored.state, "pending");
        }
    }
}
