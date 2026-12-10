//! Message families.
//!
//! Every body struct rejects an unknown field. The family name in `type` is a
//! closed set: an unknown name fails to parse.

use std::collections::BTreeMap;

use aerie_core::{JobId, MachineId, RequestId};
use aerie_policy::{ActionDescriptor, ApprovalGrant, NetworkPolicy, RiskClass};
use serde::{Deserialize, Serialize};

use crate::version::Version;

/// One message body, tagged by family name.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Payload {
    /// First message from an agent. Carries the version and the machine facts.
    #[serde(rename = "hello")]
    Hello(Hello),
    /// The hub accepts the agent. Carries the pinned approval key.
    #[serde(rename = "welcome")]
    Welcome(Welcome),
    /// The hub refuses the agent.
    #[serde(rename = "rejected")]
    Rejected(Rejected),
    /// A keep-alive with the agent integrity hash.
    #[serde(rename = "heartbeat")]
    Heartbeat(Heartbeat),
    /// Machine metrics for the fleet view.
    #[serde(rename = "stats")]
    Stats(Stats),
    /// Start a job on the machine.
    #[serde(rename = "job.start")]
    JobStart(JobStart),
    /// The job started and has a process identifier.
    #[serde(rename = "job.started")]
    JobStarted(JobStarted),
    /// One output chunk.
    #[serde(rename = "job.output")]
    JobOutput(JobOutput),
    /// The job ended.
    #[serde(rename = "job.exit")]
    JobExit(JobExit),
    /// Cancel a running job.
    #[serde(rename = "job.cancel")]
    JobCancel(JobCancel),
    /// Open an interactive terminal.
    #[serde(rename = "pty.open")]
    PtyOpen(PtyOpen),
    /// The terminal is ready.
    #[serde(rename = "pty.opened")]
    PtyOpened(PtyOpened),
    /// Terminal input from the user.
    #[serde(rename = "pty.input")]
    PtyInput(PtyInput),
    /// Terminal output to the user.
    #[serde(rename = "pty.output")]
    PtyOutput(PtyOutput),
    /// Resize the terminal window.
    #[serde(rename = "pty.resize")]
    PtyResize(PtyResize),
    /// Close the terminal.
    #[serde(rename = "pty.close")]
    PtyClose(PtyClose),
    /// The terminal ended.
    #[serde(rename = "pty.closed")]
    PtyClosed(PtyClosed),
    /// The terminal was refused, or it failed.
    #[serde(rename = "pty.error")]
    PtyError(PtyError),
    /// Open a remote desktop session.
    #[serde(rename = "desktop.open")]
    DesktopOpen(DesktopOpen),
    /// The desktop session is ready.
    #[serde(rename = "desktop.opened")]
    DesktopOpened(DesktopOpened),
    /// One desktop image frame.
    #[serde(rename = "desktop.frame")]
    DesktopFrame(DesktopFrame),
    /// Desktop input from the user.
    #[serde(rename = "desktop.input")]
    DesktopInput(DesktopInput),
    /// A clipboard transfer for the desktop session.
    #[serde(rename = "desktop.clipboard")]
    DesktopClipboard(DesktopClipboard),
    /// The desktop session ended.
    #[serde(rename = "desktop.closed")]
    DesktopClosed(DesktopClosed),
    /// Read one file on the machine.
    #[serde(rename = "file.read")]
    FileRead(FileRead),
    /// Write one file on the machine.
    #[serde(rename = "file.write")]
    FileWrite(FileWrite),
    /// The result of a file read or write.
    #[serde(rename = "file.result")]
    FileResult(FileResult),
    /// Spool a bot's computer up: run its container and keep it running.
    #[serde(rename = "container.start")]
    ContainerStart(ContainerStart),
    /// Stop a bot's computer by the identifier the start answered with.
    #[serde(rename = "container.stop")]
    ContainerStop(ContainerStop),
    /// Ask whether a container is still running.
    #[serde(rename = "container.check")]
    ContainerCheck(ContainerCheck),
    /// The answer to a container start, stop, or check.
    #[serde(rename = "container.result")]
    ContainerResult(ContainerResult),
    /// Read a file.
    #[serde(rename = "fs.read")]
    FsRead(FsRead),
    /// The contents of a file.
    #[serde(rename = "fs.read_result")]
    FsReadResult(FsReadResult),
    /// Write a file.
    #[serde(rename = "fs.write")]
    FsWrite(FsWrite),
    /// Apply a patch to a file.
    #[serde(rename = "fs.patch")]
    FsPatch(FsPatch),
    /// List a directory.
    #[serde(rename = "fs.list")]
    FsList(FsList),
    /// One directory entry.
    #[serde(rename = "fs.entry")]
    FsEntry(FsEntry),
    /// Stat a path.
    #[serde(rename = "fs.stat")]
    FsStat(FsStat),
    /// Metadata for a path.
    #[serde(rename = "fs.stat_result")]
    FsStatResult(FsStatResult),
    /// Search inside a root.
    #[serde(rename = "fs.search")]
    FsSearch(FsSearch),
    /// Plan a persistence change.
    #[serde(rename = "fs.persist.plan")]
    FsPersistPlan(FsPersistPlan),
    /// Apply a planned persistence change.
    #[serde(rename = "fs.persist.apply")]
    FsPersistApply(FsPersistApply),
    /// Revert a persistence change.
    #[serde(rename = "fs.persist.revert")]
    FsPersistRevert(FsPersistRevert),
    /// Start a screen capture session.
    #[serde(rename = "capture.start")]
    CaptureStart(CaptureStart),
    /// One captured frame.
    #[serde(rename = "capture.frame")]
    CaptureFrame(CaptureFrame),
    /// Stop a capture session.
    #[serde(rename = "capture.stop")]
    CaptureStop(CaptureStop),
    /// List the windows that the agent can capture.
    #[serde(rename = "capture.list_windows")]
    CaptureListWindows(CaptureListWindows),
    /// The hub asks the user for a decision.
    #[serde(rename = "approval.request")]
    ApprovalRequest(ApprovalRequest),
    /// The hub sends the decision to the agent.
    #[serde(rename = "approval.decision")]
    ApprovalDecision(ApprovalDecision),
    /// List the MCP servers on the machine.
    #[serde(rename = "mcp.list")]
    McpList(McpList),
    /// Call a tool on an MCP server.
    #[serde(rename = "mcp.call")]
    McpCall(McpCall),
    /// Update the agent to a signed release.
    #[serde(rename = "agent.update")]
    AgentUpdate(AgentUpdate),
    /// Restart the agent.
    #[serde(rename = "agent.restart")]
    AgentRestart(AgentRestart),
    /// The agent asks for a renewed client certificate.
    #[serde(rename = "cert.renew")]
    CertRenew(CertRenew),
    /// The hub issues a renewed client certificate.
    #[serde(rename = "cert.issued")]
    CertIssued(CertIssued),
    /// The agent reports the protected files whose content differs from the baseline.
    #[serde(rename = "persist.status")]
    PersistStatus(PersistStatus),
    /// The hub sends the persistence approvals it holds for this machine.
    #[serde(rename = "persist.grants")]
    PersistGrants(PersistGrants),
    /// The agent asks the hub for a secret that one job needs.
    #[serde(rename = "secret.request")]
    SecretRequest(SecretRequest),
    /// The hub answers a secret request: allowed, refused, or still waiting for the owner.
    #[serde(rename = "secret.answer")]
    SecretAnswer(SecretAnswer),
    /// The agent reports that the value behind a lease was injected into the child.
    #[serde(rename = "secret.used")]
    SecretUsed(SecretUsed),
    /// The agent reports that a capture is running on the machine, or that one ended.
    #[serde(rename = "capture.state")]
    CaptureState(CaptureState),
}

/// First message from an agent.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    /// The agent build version.
    pub agent_version: String,
    /// The machine identifier after enrolment. Absent before enrolment.
    pub machine_id: Option<MachineId>,
    /// The host name. The hub shows it; the UI never assumes it is unique.
    pub hostname: String,
    /// The operating system family.
    pub os: String,
    /// The CPU architecture.
    pub arch: String,
    /// The capability names that the agent enforces without the hub.
    ///
    /// This is the agent's floor and not the whole set. The hub is the authority
    /// that adds to it: its welcome frame carries the baseline plus the grants
    /// that the owner recorded for this machine, and it builds that set from its
    /// own store. The hub does not read this field, so it is a claim about the
    /// agent and not an input to a decision. A reader must not treat it as the
    /// set that a job will be allowed to use.
    pub capabilities: Vec<String>,
}

/// The hub accepts the agent.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Welcome {
    /// The hub build version.
    pub hub_version: String,
    /// The protocol version of the hub.
    pub protocol: Version,
    /// The machine identifier that the hub assigned.
    pub machine_id: MachineId,
    /// How often the agent must send a heartbeat, in seconds.
    pub heartbeat_interval_secs: u32,
    /// The Ed25519 approval public key, in hex.
    ///
    /// This is the key that verifies a grant. The agent pins it on first
    /// contact and refuses a later welcome that offers a different one, so a
    /// hub that is replaced cannot sign for the machines an old hub enrolled.
    pub approval_public_key: String,
    /// The identifier of that key.
    ///
    /// A grant names the key that signed it, so an agent reports which key it
    /// used and refuses a grant from a key it has not pinned.
    pub approval_key_id: String,
    /// The effective capability names for this machine.
    pub capabilities: Vec<String>,
}

/// Why the hub refused the agent.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    /// The protocol version is not compatible.
    VersionIncompatible,
    /// The enrolment token is not valid.
    BadEnrolmentToken,
    /// The machine is not enrolled.
    UnknownMachine,
    /// The machine is revoked.
    RevokedMachine,
    /// The machine is quarantined after an integrity mismatch.
    Quarantined,
}

/// The hub refuses the agent.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rejected {
    /// The machine-readable reason.
    pub reason: RejectReason,
    /// A short explanation for the log.
    pub message: String,
}

/// A keep-alive with the agent integrity hash.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Heartbeat {
    /// When the agent sent the message, in Unix seconds.
    pub sent_at: i64,
    /// The SHA-256 of the agent binary, in hex.
    pub integrity_hash: String,
    /// The one-minute load average.
    pub load1: f32,
}

/// Machine metrics for the fleet view.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Stats {
    /// CPU use in percent.
    pub cpu_percent: f32,
    /// Used memory in bytes.
    pub mem_used_bytes: u64,
    /// Total memory in bytes.
    pub mem_total_bytes: u64,
    /// Free disk in bytes on the data volume.
    pub disk_free_bytes: u64,
    /// Total disk in bytes on the data volume.
    pub disk_total_bytes: u64,
    /// Host uptime in seconds.
    pub uptime_secs: u64,
}

/// Start a job on the machine.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobStart {
    /// The job identifier.
    pub job_id: JobId,
    /// The argument vector. The agent never passes this through a shell.
    pub argv: Vec<String>,
    /// The working directory.
    pub cwd: String,
    /// The environment. The agent strips its own secrets before it runs.
    pub env: BTreeMap<String, String>,
    /// The wall-clock limit in seconds.
    pub timeout_secs: u32,
    /// The network policy for the job.
    pub network_policy: NetworkPolicy,
    /// The risk class that the hub assigned.
    pub risk_class: RiskClass,
    /// The signed approval for an R2 or R3 action.
    ///
    /// The hub signs the grant for this machine and this exact argument
    /// vector. The field is absent for R0 and R1. The agent checks the
    /// signature against the public key it pinned at enrolment, then compares
    /// the machine identifier and the action hash that the body carries with
    /// the ones it is about to use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<ApprovalGrant>,
    /// The secrets the job needs, in the order it needs them.
    ///
    /// A declaration and not a value: the agent asks the hub for each one, the owner decides,
    /// and the value arrives on its own answer. The declared list is what makes a request
    /// expected, so a value that nobody declared is not something the agent will inject.
    #[serde(default)]
    pub secrets: Vec<JobSecret>,
    /// The subtask this job is the process of, when it is one.
    ///
    /// The identifier travels to the secret request, so the lease and the card name the subtask
    /// that asked. Depth and budget are the subtask's own caps: the store enforces them when it
    /// starts the subtask, and the agent refuses an impossible value rather than running it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtask: Option<SubtaskJob>,
    /// Run the job in a container, when the hub asked for one.
    ///
    /// The agent decides whether it can: it owns the runtime and the image
    /// allowlist, and it refuses a job whose image it has not allowed. The field
    /// is absent for a job that runs as a process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<ContainerJob>,
}

/// A request to run one job in a container.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerJob {
    /// The image to run, or `None` for the image the agent is configured with.
    ///
    /// The agent refuses an image that its own allowlist does not name, so this
    /// value is a request and not an instruction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

/// The job started.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobStarted {
    /// The job identifier.
    pub job_id: JobId,
    /// The process identifier of the job leader.
    pub pid: u32,
    /// When the job started, in Unix seconds.
    pub started_at: i64,
}

/// Which output stream a chunk came from.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stream {
    /// Standard output.
    Stdout,
    /// Standard error.
    Stderr,
}

/// One output chunk.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobOutput {
    /// The job identifier.
    pub job_id: JobId,
    /// The sequence number. A gap stops the job.
    pub seq: u64,
    /// The stream.
    pub stream: Stream,
    /// The chunk in hex. Hex is larger than base64 but needs no dependency.
    pub data_hex: String,
    /// True when the agent redacted at least one secret in this chunk.
    pub redacted: bool,
}

/// The job ended.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobExit {
    /// The job identifier.
    pub job_id: JobId,
    /// The exit code when the process exited on its own.
    pub exit_code: Option<i32>,
    /// The signal number when the process was killed.
    pub signal: Option<i32>,
    /// The duration in milliseconds.
    pub duration_ms: u64,
    /// True when the output limit cut the capture.
    pub truncated: bool,
    /// Why the machine ended the job this way, when it never started or the
    /// machine refused it.
    ///
    /// A refused job and a crashed one both carry no exit code, so without this
    /// the hub reported "failed" for both and the reason stayed in the agent's
    /// log. One short line, and nothing that a refusal did not already say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Cancel a running job.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobCancel {
    /// The job identifier.
    pub job_id: JobId,
    /// Why the hub cancelled the job.
    ///
    /// This field is a code from a closed set and not prose. The set is
    /// `owner`, `fleet`, and `unclassified`. The agent reads the code to choose
    /// the stop path, so a sender never puts free text here.
    pub reason: String,
}

/// Open an interactive terminal.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PtyOpen {
    /// The terminal identifier.
    pub terminal_id: String,
    /// The argument vector. The first element is the program to run.
    pub argv: Vec<String>,
    /// The working directory.
    pub cwd: String,
    /// Columns.
    pub cols: u16,
    /// Rows.
    pub rows: u16,
    /// True when the session cannot write.
    pub read_only: bool,
    /// The signed grant for a command that needs an approval.
    ///
    /// The agent refuses an R2 command that carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<ApprovalGrant>,
}

/// The terminal is ready.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PtyOpened {
    /// The terminal identifier.
    pub terminal_id: String,
}

/// Terminal input from the user.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PtyInput {
    /// The terminal identifier.
    pub terminal_id: String,
    /// The input in hex.
    pub data_hex: String,
}

/// Terminal output to the user.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PtyOutput {
    /// The terminal identifier.
    pub terminal_id: String,
    /// The sequence number.
    pub seq: u64,
    /// The output in hex.
    pub data_hex: String,
}

/// Resize the terminal window.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PtyResize {
    /// The terminal identifier.
    pub terminal_id: String,
    /// Columns.
    pub cols: u16,
    /// Rows.
    pub rows: u16,
}

/// Close the terminal.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PtyClose {
    /// The terminal identifier.
    pub terminal_id: String,
}

/// The terminal ended.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PtyClosed {
    /// The terminal identifier.
    pub terminal_id: String,
    /// The exit code when the process exited on its own.
    pub exit_code: Option<i32>,
    /// The signal number when the process was killed.
    pub signal: Option<i32>,
    /// The duration in milliseconds.
    pub duration_ms: u64,
}

/// The terminal was refused, or it failed.
///
/// A refusal is a message, not a silent close, so the caller knows why the
/// terminal did not open. The message never holds terminal output.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PtyError {
    /// The terminal identifier.
    pub terminal_id: String,
    /// The reason, in text for the user.
    pub message: String,
}

/// Open a remote desktop session.
///
/// The hub asks the machine for a desktop surface. The machine reports the
/// result with [`DesktopOpened`] or [`PtyError`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopOpen {
    /// The session identifier. The other desktop messages repeat it.
    pub session_id: String,
    /// The image format that the hub expects, for example `png`.
    pub image: String,
    /// The display to capture. An empty value means the main display.
    pub display: String,
    /// True when the session can send input to the machine.
    pub input: bool,
    /// Columns of the logical desktop.
    pub cols: u16,
    /// Rows of the logical desktop.
    pub rows: u16,
}

/// The desktop session is ready.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopOpened {
    /// The session identifier.
    pub session_id: String,
    /// The identifier of the surface that the machine opened.
    pub terminal_id: String,
    /// The container image the machine started.
    ///
    /// The machine owns the image and the display, because its configuration
    /// names them and its lock file claims the display. The hub records what the
    /// machine reports here rather than what the caller asked for: a display the
    /// caller guessed can be in use, and an image the hub guessed answers no
    /// question an operator asks.
    pub container_image: String,
    /// The display the machine claimed, as `:N`.
    pub display: String,
}

/// One desktop image frame.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopFrame {
    /// The session identifier.
    pub session_id: String,
    /// The frame bytes in hex.
    pub data_hex: String,
}

/// Desktop input from the user.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopInput {
    /// The session identifier.
    pub session_id: String,
    /// The input event bytes in hex.
    pub data_hex: String,
}

/// A clipboard transfer for the desktop session.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopClipboard {
    /// The session identifier.
    pub session_id: String,
    /// The transfer direction. The value is `in` or `out`.
    pub direction: String,
    /// The clipboard text.
    pub text: String,
    /// The shape that made the text look like a secret.
    ///
    /// An empty value means that the text looks ordinary. The machine records
    /// the reason and does not refuse the paste. The hub shows the reason to
    /// the user.
    pub sensitive_reason: String,
}

/// The desktop session ended.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopClosed {
    /// The session identifier.
    pub session_id: String,
    /// The exit code when the session ended on its own.
    pub exit_code: Option<i32>,
    /// The reason, in text for the user.
    pub message: Option<String>,
}

/// Read one file on the machine.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FileRead {
    /// The request identifier. The result repeats it.
    pub request: RequestId,
    /// The path. The agent resolves it against the allowed roots.
    pub path: String,
}

/// Write one file on the machine.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FileWrite {
    /// The request identifier. The result repeats it.
    pub request: RequestId,
    /// The path. The agent resolves it against the allowed roots.
    pub path: String,
    /// The new contents in hex.
    pub data_hex: String,
}

/// The result of a file read or write.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FileResult {
    /// The request identifier of the read or the write.
    pub request: RequestId,
    /// The path that the agent handled.
    pub path: String,
    /// The contents in hex. Empty when `error` is set.
    pub data_hex: String,
    /// The refusal text. Absent on success.
    pub error: Option<String>,
}

/// Spool a bot's computer up on a machine.
///
/// The container is the bot's own (ADR 0045), and it stays running until a stop: this is not a job,
/// so it has no timeout and no exit to wait for. The machine decides whether it may run one — it owns
/// the runtime and the image allowlist — and answers with the container's identifier.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerStart {
    /// The request identifier. The result repeats it.
    pub request: RequestId,
    /// The bot whose computer this is, used to name the identifier file on the machine.
    pub bot: String,
    /// The image to run, or `None` for the image the agent is configured with.
    pub image: Option<String>,
    /// The bot's workspace on the machine. It is the only host path the container sees.
    pub workspace: String,
    /// What the container may reach: `none`, or `full` for the machine's own egress.
    ///
    /// `hub` and `allowlist` are refused by the agent rather than widened, because a container cannot
    /// express either.
    pub network: NetworkPolicy,
}

/// Stop a running computer by the identifier its start answered with.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerStop {
    /// The request identifier. The result repeats it.
    pub request: RequestId,
    /// The container identifier, as the start reported it.
    pub container: String,
}

/// Ask whether the container of a bot's computer is still running.
///
/// This is the reconciliation question: a row that says `awake` while the machine that ran it has
/// rebooted is a window claiming a computer that is gone.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerCheck {
    /// The request identifier. The result repeats it.
    pub request: RequestId,
    /// The container identifier, as the start reported it.
    pub container: String,
}

/// The answer to a container start, stop, or check.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerResult {
    /// The request identifier of the start, stop, or check.
    pub request: RequestId,
    /// The container identifier. Empty when there is none.
    pub container_id: String,
    /// True when the container is running.
    pub running: bool,
    /// The refusal text. Absent on success.
    pub error: Option<String>,
}

/// Read a file.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FsRead {
    /// The path. The agent resolves it against the allowed roots.
    pub path: String,
    /// The maximum number of bytes to read.
    pub max_bytes: u64,
}

/// The contents of a file.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FsReadResult {
    /// The path that the agent read.
    pub path: String,
    /// The SHA-256 of the contents, in hex.
    pub sha256: String,
    /// The file size in bytes.
    pub size: u64,
    /// True when `max_bytes` cut the read.
    pub truncated: bool,
    /// The contents in hex.
    pub data_hex: String,
}

/// Write a file.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FsWrite {
    /// The path.
    pub path: String,
    /// The new contents in hex.
    pub data_hex: String,
    /// The SHA-256 of the file that the caller expects to replace.
    pub expected_sha256: Option<String>,
    /// The approval for the write.
    pub approval: Option<ApprovalGrant>,
}

/// Apply a patch to a file.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FsPatch {
    /// The path.
    pub path: String,
    /// The unified diff.
    pub diff: String,
    /// The SHA-256 of the file that the caller expects to patch.
    pub expected_sha256: Option<String>,
    /// The approval for the patch.
    pub approval: Option<ApprovalGrant>,
}

/// List a directory.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FsList {
    /// The directory.
    pub path: String,
}

/// One directory entry.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FsEntry {
    /// The path of the entry.
    pub path: String,
    /// True for a directory.
    pub is_dir: bool,
    /// The size in bytes.
    pub size: u64,
    /// The modification time in Unix seconds.
    pub modified_at: i64,
}

/// Stat a path.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FsStat {
    /// The path.
    pub path: String,
}

/// Metadata for a path.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FsStatResult {
    /// The path.
    pub path: String,
    /// True for a directory.
    pub is_dir: bool,
    /// True for a symbolic link.
    pub is_symlink: bool,
    /// The size in bytes.
    pub size: u64,
    /// The modification time in Unix seconds.
    pub modified_at: i64,
    /// The permission bits.
    pub mode: u32,
}

/// Search inside a root.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FsSearch {
    /// The root to search.
    pub path: String,
    /// The literal text to find.
    pub query: String,
    /// The maximum number of matches.
    pub max_matches: u32,
}

/// Plan a persistence change.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FsPersistPlan {
    /// The persistence path, for example a unit file or a cron file.
    pub path: String,
    /// The new contents in hex.
    pub data_hex: String,
    /// Why the change is needed. The user sees this text.
    pub reason: String,
}

/// Apply a planned persistence change.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FsPersistApply {
    /// The plan identifier from the plan step.
    pub plan_id: String,
    /// The SHA-256 of the plan body, so the user approves the exact change.
    pub plan_sha256: String,
    /// The approval for the change.
    pub approval: ApprovalGrant,
}

/// Revert a persistence change.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FsPersistRevert {
    /// The change identifier.
    pub change_id: String,
    /// The approval for the revert.
    pub approval: ApprovalGrant,
}

/// Which surface to capture.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureScope {
    /// The whole screen.
    Screen,
    /// One window.
    Window,
}

/// Start a screen capture session.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureStart {
    /// The capture identifier.
    pub capture_id: String,
    /// The surface.
    pub scope: CaptureScope,
    /// The window title when `scope` is `window`.
    pub window_title: Option<String>,
    /// The maximum number of frames.
    pub max_frames: u32,
    /// When the session expires, in Unix seconds.
    pub expires_at: i64,
}

/// One captured frame.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureFrame {
    /// The capture identifier.
    pub capture_id: String,
    /// The frame sequence number.
    pub seq: u64,
    /// The image format, for example `png`.
    pub format: String,
    /// The image SHA-256, in hex.
    pub sha256: String,
    /// The image in hex.
    pub data_hex: String,
    /// True when the local sensitive-content check flagged the frame.
    pub sensitive: bool,
}

/// Stop a capture session.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureStop {
    /// The capture identifier.
    pub capture_id: String,
}

/// List the windows that the agent can capture.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureListWindows {
    /// The request identifier that the reply must echo.
    pub reply_to: RequestId,
}

/// The hub asks the user for a decision.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRequest {
    /// The approval identifier.
    pub approval_id: String,
    /// The exact action.
    pub action: ActionDescriptor,
    /// The SHA-256 of the canonical action, in hex.
    pub action_hash: String,
    /// The risk class.
    pub risk_class: RiskClass,
    /// When the request expires, in Unix seconds.
    pub expires_at: i64,
}

/// The decision value.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalOutcome {
    /// The user allowed this one action.
    AllowOnce,
    /// The user denied the action.
    Deny,
}

/// The hub sends the decision to the agent.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalDecision {
    /// The approval identifier.
    pub approval_id: String,
    /// The decision.
    pub outcome: ApprovalOutcome,
    /// The signed grant. Present only for `allow_once`.
    pub grant: Option<ApprovalGrant>,
}

/// List the MCP servers on the machine.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpList {
    /// The request identifier that the reply must echo.
    pub reply_to: RequestId,
}

/// Call a tool on an MCP server.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpCall {
    /// The server name.
    pub server: String,
    /// The tool name without the server prefix.
    pub tool: String,
    /// The arguments. The server validates them.
    pub arguments: serde_json::Value,
}

/// Update the agent to a signed release.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentUpdate {
    /// The target version.
    pub target_version: String,
    /// The SHA-256 of the artifact, in hex.
    pub artifact_sha256: String,
    /// The detached signature of the manifest, in hex.
    pub signature: String,
    /// The key identifier that signed the manifest.
    pub key_id: String,
}

/// Restart the agent.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentRestart {
    /// Why the hub asked for a restart.
    pub reason: String,
}

/// A request for a renewed client certificate.
///
/// The hub binds the new certificate to the machine that the authenticated
/// session names. A refused renewal arrives as [`Payload::Rejected`] with the
/// request identifier of this request.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CertRenew {
    /// The request identifier that the reply must echo.
    pub reply_to: RequestId,
}

/// A renewed client certificate.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CertIssued {
    /// The request identifier from the request.
    pub reply_to: RequestId,
    /// The certificate chain, in PEM form.
    pub cert_pem: String,
    /// The private key, in PEM form.
    pub key_pem: String,
    /// The certificate expiry, in Unix seconds.
    pub not_after: i64,
}

/// One subtask a job carries, as the wire names it.
///
/// A subtask that needs a secret runs as a job. The identifier is the attribution on the job, and
/// the agent copies it into every secret request for that job; the depth and budget are the
/// subtask's caps, carried so the agent can refuse a value the store should never have written.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SubtaskJob {
    /// The subtask identifier.
    pub id: String,
    /// The subtask's depth, zero for work a person asked for.
    pub depth: i64,
    /// The subtask's model budget in millionths of a dollar, zero for no ceiling.
    pub budget_micros: i64,
}

/// One secret that a job declared it needs.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobSecret {
    /// The `secret://` reference, or an empty string when the job names only a purpose and the
    /// owner types the value.
    pub reference: String,
    /// How the value is handed to the child: `stdin` or `file`.
    pub scope: String,
    /// The variable the child reads the file path from, for a `file` scope.
    pub field: String,
    /// Why the job needs it, in one line, shown to the owner.
    pub purpose: String,
}

/// A request for one secret that a running job needs.
///
/// The request carries no value and no credential: it names what the job needs and why, and the
/// owner decides in the interface. The agent waits for the answer with the job held, so nothing
/// runs with a value the owner has not allowed.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SecretRequest {
    /// The request identifier that the answer must echo.
    pub reply_to: RequestId,
    /// The job that needs the value.
    pub job_id: JobId,
    /// The subtask whose process needs the value, when the job carries one.
    ///
    /// The hub checks it against the job before a person is asked, so a lease names the subtask
    /// only when the job does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtask_id: Option<String>,
    /// The `secret://` reference, or an empty string when the job names only a purpose.
    pub reference: String,
    /// How the value is handed to the child: `stdin` or `file`.
    pub scope: String,
    /// The environment variable name the child reads, for a `file` scope.
    pub field: String,
    /// Why the job needs it, in one line.
    pub purpose: String,
}

/// The answer to one secret request.
///
/// A `pending` answer means the owner has not decided yet; the hub sends the decision later on
/// the same session, with the same lease identifier. A `granted` answer carries the value, and
/// the agent must inject it and report [`SecretUsed`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SecretAnswer {
    /// The request identifier from the request.
    pub reply_to: RequestId,
    /// The lease identifier.
    pub lease_id: String,
    /// `pending`, `granted`, `denied`, or `expired`.
    pub state: String,
    /// The value, when the owner allowed it. Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// When the lease stops being usable, in Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    /// The owner's reason, for a refusal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The agent used one lease.
///
/// The hub marks the lease used and drops its sealed copy, so the value exists in one place
/// until the moment it is injected and in none afterwards.
/// A capture that is running on a machine, as the machine reports it.
///
/// The frame carries what the terminal indicator already prints and nothing else: the kind, the
/// account the consent names, when it started, and when the consent expires. It never carries a
/// frame, a file name, a window title, or anything a capture read — the banner says that the
/// machine is capturing, which is the whole of what an owner needs from it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureState {
    /// One of `screen`, `audio`, `video`, `clipboard`, or `input`.
    pub kind: String,
    /// The account whose consent allows the capture.
    pub account: String,
    /// True while the capture runs, false when it has ended.
    pub active: bool,
    /// The second the capture started, in unix time.
    pub started: i64,
    /// The second the consent expires, in unix time.
    pub ends: i64,
}

/// The agent reports that the value behind a lease was injected into the child.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SecretUsed {
    /// The lease that was spent.
    pub lease_id: String,
}

/// A report of the protected files that no longer match the baseline.
///
/// The agent sends this when it connects, so an operator can see a pending change without
/// logging into the machine, and the hub answers with [`PersistGrants`]. The report carries
/// hashes and not content: a diff of `authorized_keys` is a list of keys, and the hub does not
/// need the keys to ask the owner whether the change was meant. Since protocol 2.4 each entry
/// also carries a [`aerie_core::persist::Summary`], which is line counts and line classes and
/// never a line of the file.
///
/// Since protocol 2.5 the report also names the baselines this machine replaced, so an owner can
/// choose one to roll back to. A kept version is a hash and the approval that replaced it: the
/// copies stay on the machine (ADR 0035's note of 2026-11-10).
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PersistStatus {
    /// One entry for each protected file whose live content differs. Empty when
    /// every file matches.
    #[serde(default)]
    pub pending: Vec<PersistPending>,
    /// The baselines this machine kept when it replaced them, newest last per path.
    #[serde(default)]
    pub history: Vec<PersistVersion>,
}

/// One baseline a machine replaced and still holds a copy of.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PersistVersion {
    /// The absolute path on the machine.
    pub path: String,
    /// The SHA-256 of the bytes the kept copy holds, in hex.
    pub version_hash: String,
    /// When the baseline was replaced, in Unix seconds.
    pub replaced_at: i64,
    /// The approval that replaced it, or `baseline` when the command did.
    pub replaced_by: String,
}

/// One protected file that differs from its baseline.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PersistPending {
    /// The absolute path on the machine.
    pub path: String,
    /// The SHA-256 of the content the baseline holds, in hex. Absent when the
    /// baseline has no entry for the path, which is the first report after a path
    /// is added.
    #[serde(default)]
    pub baseline_hash: Option<String>,
    /// The SHA-256 of the live content, in hex. Absent when the file is gone.
    #[serde(default)]
    pub live_hash: Option<String>,
    /// A bounded description of the change that holds no content. Absent from a report that an
    /// agent older than protocol 2.4 sent, or when the agent could not read either side.
    #[serde(default)]
    pub summary: Option<aerie_core::persist::Summary>,
}

/// The persistence approvals that the hub holds for this machine.
///
/// A grant binds a path and a live hash, so the agent matches one by computing the action hash
/// of each pending change. The hub cannot tell which grant the agent will spend: an approval
/// for a file that changed again does not match, and is refused as an action mismatch.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PersistGrants {
    /// Every unspent grant for this machine. Empty when there is none, which is
    /// the ordinary case.
    #[serde(default)]
    pub grants: Vec<ApprovalGrant>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Envelope;

    fn round_trip(payload: Payload) {
        let bytes = Envelope::new(payload.clone()).to_bytes().unwrap();
        let back = Envelope::from_bytes(&bytes).unwrap();
        assert_eq!(back.message, payload);
    }

    #[test]
    fn all_families_round_trip() {
        let signed = ApprovalGrant::unsigned_for_test("hash", 10);
        let job_id = JobId::new();
        round_trip(Payload::Stats(Stats {
            cpu_percent: 1.0,
            mem_used_bytes: 1,
            mem_total_bytes: 2,
            disk_free_bytes: 3,
            disk_total_bytes: 4,
            uptime_secs: 5,
        }));
        round_trip(Payload::JobStart(JobStart {
            job_id,
            argv: vec!["uname".to_owned(), "-a".to_owned()],
            cwd: "/tmp".to_owned(),
            env: BTreeMap::new(),
            timeout_secs: 30,
            network_policy: NetworkPolicy::None,
            risk_class: RiskClass::R0,
            grant: Some(signed),
            container: None,
            secrets: Vec::new(),
            subtask: None,
        }));
        round_trip(Payload::JobOutput(JobOutput {
            job_id,
            seq: 1,
            stream: Stream::Stdout,
            data_hex: "00".to_owned(),
            redacted: false,
        }));
        round_trip(Payload::JobExit(JobExit {
            job_id,
            exit_code: Some(0),
            signal: None,
            duration_ms: 5,
            truncated: false,
            reason: Some("the machine refused it".to_owned()),
        }));
        round_trip(Payload::JobCancel(JobCancel {
            job_id,
            reason: "user".to_owned(),
        }));
        round_trip(Payload::PtyOpen(PtyOpen {
            terminal_id: "t1".to_owned(),
            argv: vec!["/bin/bash".to_owned(), "-l".to_owned()],
            cwd: "/tmp".to_owned(),
            cols: 80,
            rows: 24,
            read_only: true,
            grant: Some(ApprovalGrant::unsigned_for_test("hash", 1_700_000_000)),
        }));
        round_trip(Payload::PtyOpened(PtyOpened {
            terminal_id: "t1".to_owned(),
        }));
        round_trip(Payload::PtyInput(PtyInput {
            terminal_id: "t1".to_owned(),
            data_hex: "00".to_owned(),
        }));
        round_trip(Payload::PtyOutput(PtyOutput {
            terminal_id: "t1".to_owned(),
            seq: 2,
            data_hex: "00".to_owned(),
        }));
        round_trip(Payload::PtyResize(PtyResize {
            terminal_id: "t1".to_owned(),
            cols: 100,
            rows: 40,
        }));
        round_trip(Payload::PtyClose(PtyClose {
            terminal_id: "t1".to_owned(),
        }));
        round_trip(Payload::PtyClosed(PtyClosed {
            terminal_id: "t1".to_owned(),
            exit_code: Some(0),
            signal: None,
            duration_ms: 12,
        }));
        round_trip(Payload::PtyError(PtyError {
            terminal_id: "t1".to_owned(),
            message: "the terminal client is off on this machine".to_owned(),
        }));
        round_trip(Payload::DesktopOpen(DesktopOpen {
            session_id: "s1".to_owned(),
            image: "png".to_owned(),
            display: "main".to_owned(),
            input: true,
            cols: 1920,
            rows: 1080,
        }));
        round_trip(Payload::DesktopOpened(DesktopOpened {
            session_id: "s1".to_owned(),
            terminal_id: "t1".to_owned(),
            container_image: "registry/xfce:1".to_owned(),
            display: ":101".to_owned(),
        }));
        round_trip(Payload::DesktopFrame(DesktopFrame {
            session_id: "s1".to_owned(),
            data_hex: "89504e47".to_owned(),
        }));
        round_trip(Payload::DesktopInput(DesktopInput {
            session_id: "s1".to_owned(),
            data_hex: "001f".to_owned(),
        }));
        round_trip(Payload::DesktopClipboard(DesktopClipboard {
            session_id: "s1".to_owned(),
            direction: "in".to_owned(),
            text: "hello".to_owned(),
            sensitive_reason: String::new(),
        }));
        round_trip(Payload::DesktopClipboard(DesktopClipboard {
            session_id: "s1".to_owned(),
            direction: "out".to_owned(),
            text: "sk-live-00".to_owned(),
            sensitive_reason: "api_token".to_owned(),
        }));
        round_trip(Payload::DesktopClosed(DesktopClosed {
            session_id: "s1".to_owned(),
            exit_code: Some(0),
            message: None,
        }));
        round_trip(Payload::DesktopClosed(DesktopClosed {
            session_id: "s1".to_owned(),
            exit_code: None,
            message: Some("the machine stopped the session".to_owned()),
        }));
        round_trip(Payload::FileRead(FileRead {
            request: RequestId::new(),
            path: "/tmp/a".to_owned(),
        }));
        round_trip(Payload::FileWrite(FileWrite {
            request: RequestId::new(),
            path: "/tmp/a".to_owned(),
            data_hex: "00ff".to_owned(),
        }));
        round_trip(Payload::FileResult(FileResult {
            request: RequestId::new(),
            path: "/tmp/a".to_owned(),
            data_hex: "00ff".to_owned(),
            error: None,
        }));
        round_trip(Payload::FileResult(FileResult {
            request: RequestId::new(),
            path: "/tmp/a".to_owned(),
            data_hex: String::new(),
            error: Some("the path is outside the allowed roots".to_owned()),
        }));
        round_trip(Payload::FsRead(FsRead {
            path: "/tmp/a".to_owned(),
            max_bytes: 100,
        }));
        round_trip(Payload::FsReadResult(FsReadResult {
            path: "/tmp/a".to_owned(),
            sha256: "00".to_owned(),
            size: 1,
            truncated: false,
            data_hex: "00".to_owned(),
        }));
        round_trip(Payload::FsList(FsList {
            path: "/tmp".to_owned(),
        }));
        round_trip(Payload::FsEntry(FsEntry {
            path: "/tmp/a".to_owned(),
            is_dir: false,
            size: 1,
            modified_at: 1,
        }));
        round_trip(Payload::FsStat(FsStat {
            path: "/tmp".to_owned(),
        }));
        round_trip(Payload::FsStatResult(FsStatResult {
            path: "/tmp".to_owned(),
            is_dir: true,
            is_symlink: false,
            size: 0,
            modified_at: 1,
            mode: 0o755,
        }));
        round_trip(Payload::FsSearch(FsSearch {
            path: "/tmp".to_owned(),
            query: "x".to_owned(),
            max_matches: 10,
        }));
        round_trip(Payload::CaptureStart(CaptureStart {
            capture_id: "c1".to_owned(),
            scope: CaptureScope::Window,
            window_title: Some("Editor".to_owned()),
            max_frames: 4,
            expires_at: 10,
        }));
        round_trip(Payload::CaptureFrame(CaptureFrame {
            capture_id: "c1".to_owned(),
            seq: 1,
            format: "png".to_owned(),
            sha256: "00".to_owned(),
            data_hex: "89504e47".to_owned(),
            sensitive: false,
        }));
        round_trip(Payload::CaptureStop(CaptureStop {
            capture_id: "c1".to_owned(),
        }));
        round_trip(Payload::ApprovalDecision(ApprovalDecision {
            approval_id: "a1".to_owned(),
            outcome: ApprovalOutcome::AllowOnce,
            grant: Some(ApprovalGrant::unsigned_for_test("hash", 1)),
        }));
        round_trip(Payload::AgentRestart(AgentRestart {
            reason: "config".to_owned(),
        }));
        round_trip(Payload::PersistStatus(PersistStatus {
            pending: vec![
                PersistPending {
                    path: "/etc/ssh/sshd_config".to_owned(),
                    baseline_hash: Some("aa".to_owned()),
                    live_hash: Some("bb".to_owned()),
                    summary: Some(aerie_core::persist::Summary {
                        added_lines: 1,
                        removed_lines: 0,
                        added: aerie_core::persist::Classes {
                            code: 1,
                            ..aerie_core::persist::Classes::default()
                        },
                        removed: aerie_core::persist::Classes::default(),
                        baseline_bytes: 10,
                        live_bytes: 42,
                        truncated: false,
                    }),
                },
                PersistPending {
                    path: "/etc/cron.d/x".to_owned(),
                    baseline_hash: None,
                    live_hash: None,
                    summary: None,
                },
            ],
            history: vec![PersistVersion {
                path: "/etc/ssh/sshd_config".to_owned(),
                version_hash: "cc".to_owned(),
                replaced_at: 0,
                replaced_by: "approval-1".to_owned(),
            }],
        }));
        round_trip(Payload::PersistStatus(PersistStatus::default()));
        round_trip(Payload::PersistGrants(PersistGrants::default()));
        let reply_to = RequestId::new();
        round_trip(Payload::SecretRequest(SecretRequest {
            reply_to,
            job_id: JobId::new(),
            subtask_id: Some("sub-1".to_owned()),
            reference: "secret://vault/db#password".to_owned(),
            scope: "stdin".to_owned(),
            field: "DB_PASSWORD".to_owned(),
            purpose: "the migration needs it".to_owned(),
        }));
        round_trip(Payload::SecretAnswer(SecretAnswer {
            reply_to,
            lease_id: "l-1".to_owned(),
            state: "granted".to_owned(),
            value: Some("s3cret".to_owned()),
            expires_at: Some(1),
            reason: None,
        }));
        round_trip(Payload::SecretUsed(SecretUsed {
            lease_id: "l-1".to_owned(),
        }));
        let start = JobStart {
            job_id: JobId::new(),
            argv: vec!["true".to_owned()],
            cwd: "/tmp".to_owned(),
            env: BTreeMap::new(),
            timeout_secs: 5,
            network_policy: NetworkPolicy::None,
            risk_class: RiskClass::R0,
            grant: None,
            container: None,
            secrets: vec![JobSecret {
                reference: "secret://vault/db#password".to_owned(),
                scope: "stdin".to_owned(),
                field: String::new(),
                purpose: "the migration needs it".to_owned(),
            }],
            subtask: Some(SubtaskJob {
                id: "sub-1".to_owned(),
                depth: 1,
                budget_micros: 500,
            }),
        };
        round_trip(Payload::JobStart(start));
        let reply_to = RequestId::new();
        round_trip(Payload::CertRenew(CertRenew { reply_to }));
        round_trip(Payload::CertIssued(CertIssued {
            reply_to,
            cert_pem: "cert".to_owned(),
            key_pem: "key".to_owned(),
            not_after: 1,
        }));
    }

    #[test]
    fn dotted_family_names_are_stable() {
        let bytes = Envelope::new(Payload::JobCancel(JobCancel {
            job_id: JobId::new(),
            reason: "r".to_owned(),
        }))
        .to_bytes()
        .unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains(r#""type":"job.cancel""#));
    }

    #[test]
    fn unknown_stream_is_refused() {
        let text = format!(
            r#"{{"protocol":{{"major":1,"minor":0}},"request_id":"{}","message":{{"type":"job.output","data":{{"job_id":"{}","seq":1,"stream":"sideways","data_hex":"00","redacted":false}}}}}}"#,
            RequestId::new(),
            JobId::new()
        );
        assert!(Envelope::from_bytes(text.as_bytes()).is_err());
    }

    #[test]
    fn desktop_clipboard_unknown_field_is_refused() {
        let text = format!(
            r#"{{"protocol":{{"major":1,"minor":0}},"request_id":"{}","message":{{"type":"desktop.clipboard","data":{{"session_id":"s1","direction":"in","text":"hello","sensitive_reason":"","extra":true}}}}}}"#,
            RequestId::new()
        );
        assert!(Envelope::from_bytes(text.as_bytes()).is_err());
    }

    #[test]
    fn a_desktop_opened_without_the_machine_report_is_refused() {
        // The record now says which image ran and which display it owned. A
        // machine that reports neither leaves the hub with the caller's guess,
        // which is the state this field exists to end.
        let text = format!(
            r#"{{"protocol":{{"major":1,"minor":0}},"request_id":"{}","message":{{"type":"desktop.opened","data":{{"session_id":"s1","terminal_id":"t1"}}}}}}"#,
            RequestId::new()
        );
        assert!(Envelope::from_bytes(text.as_bytes()).is_err());
    }
}
