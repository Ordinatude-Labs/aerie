//! The subcommands.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use aerie_core::{AerieError, Result};
use aerie_policy::PolicyBundle;
use aerie_store::RecoveryKey;
use aerie_store::secret_store::{MasterKey, SecretStore};
use aerie_store::{
    BundleStatus, Store, append_audit, bootstrap_owner, current_owner, record_policy_bundle,
    record_prompt_bundle, verify_chain,
};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::json;

/// The policy bundle that ships with this build.
/// The largest file that the file tool writes or reads, in bytes.
///
/// It matches the agent's own cap. The channel carries a file as hex, so the
/// request is twice this size; the admin limit is set to carry that.
pub const FILE_LIMIT: usize = 1024 * 1024;

/// The policy bundle the hub starts from when nobody has applied one.
///
/// It is compiled in rather than read from disk, so a fresh install has a policy before it has a
/// data directory and cannot start with none.
pub const DEFAULT_POLICY_BUNDLE: &str = include_str!("../../../bundles/policy/default-1.1.0.json");

/// The requests that one API key may make in a minute, as `api` defaults it.
///
/// A listener that `serve` starts uses the same value, so the two ways to open
/// the API behave alike.
const API_REQUESTS_PER_MINUTE: u32 = 60;

/// The hub command line.
#[derive(Debug, Parser)]
#[command(name = "aerie-hub", version, about = "The Aerie control plane")]
pub struct Cli {
    /// The data directory. The database and the master key live here.
    #[arg(long, env = "AERIE_DATA_DIR", global = true, default_value = "./data")]
    pub data_dir: PathBuf,
    /// The account this command acts as. Defaults to the oldest enabled owner.
    ///
    /// It exists because an installation can hold several accounts, and a record
    /// that says the oldest account did everything cannot answer who approved a
    /// change. The account is named, never implied.
    #[arg(long = "as", global = true, value_name = "NAME")]
    pub acting_as: Option<String>,
    /// A database URL, for a PostgreSQL deployment.
    ///
    /// Without it the store is a SQLite file in the data directory. The URL is a
    /// secret: it holds the password, so it is read from the environment or from
    /// the command line and never written to the audit chain.
    #[arg(long, env = "AERIE_DATABASE_URL", global = true)]
    pub database_url: Option<String>,
    /// The subcommand.
    #[command(subcommand)]
    pub command: Command,
}

/// The hub subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Storage commands.
    Store {
        /// The storage action.
        #[command(subcommand)]
        action: StoreAction,
    },
    /// Audit commands.
    Audit {
        /// The audit action.
        #[command(subcommand)]
        action: AuditAction,
    },
    /// Master key commands.
    Key {
        /// The key action.
        #[command(subcommand)]
        action: KeyAction,
    },
    /// Project commands: the identifier a request is attributed to.
    Project {
        /// The project action.
        #[command(subcommand)]
        action: ProjectAction,
    },
    /// API key commands for the OpenAI-compatible endpoint.
    #[command(name = "apikey")]
    ApiKey {
        /// The API key action.
        #[command(subcommand)]
        action: ApiKeyAction,
    },
    /// Policy commands.
    Policy {
        /// The policy action.
        #[command(subcommand)]
        action: PolicyAction,
    },
    /// Verified artefact commands.
    Artefact {
        /// The artefact action.
        #[command(subcommand)]
        action: ArtefactAction,
    },
    /// Standing rule commands: the owner's explicit "never do this".
    StandingRule {
        /// The standing rule action.
        #[command(subcommand)]
        action: StandingRuleAction,
    },
    /// Domain pack commands: a proposal, a person's approval, and then a switch.
    Pack {
        /// The pack action.
        #[command(subcommand)]
        action: PackAction,
    },
    /// Report what is wrong right now, without changing anything.
    Doctor {
        /// Print the report as JSON, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Serve agent connections.
    Serve {
        /// The listen address. Defaults to loopback.
        #[arg(long, default_value = "127.0.0.1:8787")]
        bind: String,
        /// Allow a non-loopback plaintext listen address. A TLS listener does not need this.
        #[arg(long)]
        allow_remote: bool,
        /// A CIDR subnet that may open a direct LAN connection. Repeat for more.
        #[arg(long = "allowed-subnet", value_name = "CIDR")]
        allowed_subnets: Vec<String>,
        /// The listener certificate chain, in PEM form. Give all three TLS options, or none.
        #[arg(long, value_name = "PEM", requires_all = ["tls_key", "client_ca"])]
        tls_cert: Option<PathBuf>,
        /// The private key for the listener certificate, in PEM form.
        #[arg(long, value_name = "PEM", requires = "tls_cert")]
        tls_key: Option<PathBuf>,
        /// The certificate authority that signs agent certificates, in PEM form.
        #[arg(long = "client-ca", value_name = "PEM", requires = "tls_cert")]
        client_ca: Option<PathBuf>,
        /// The heartbeat interval that the hub asks for, in seconds.
        #[arg(long, default_value_t = 5)]
        heartbeat: u32,
        /// Seconds to wait for another hub to release the lease before refusing.
        ///
        /// Zero refuses at once, which is what a single hub wants. A standby
        /// gives it longer than a lease lifetime and takes the term when the
        /// serving hub stops.
        #[arg(long, default_value_t = 0)]
        lease_wait: u64,
        /// Seconds a hub that is asked to stop waits for the jobs it holds.
        ///
        /// The hub takes no new work while it waits. A job still running when the
        /// grace ends is settled by the hub that takes the term, with the reason.
        /// Zero stops at once.
        #[arg(long, default_value_t = crate::hub_lease::DRAIN_GRACE_SECS)]
        drain_grace: u64,
        /// The address of the API listener that this process also serves.
        ///
        /// A desktop stream needs it: the route reaches an agent session, and
        /// the session lives in the process that runs `serve`.
        #[arg(long = "api-bind", value_name = "ADDR")]
        api_bind: Option<String>,
        /// An origin that may call the API from a browser, for example `http://127.0.0.1:5173`. Repeat for more.
        ///
        /// Requires `--api-bind`, because an allow-list with no listener is a mistake.
        #[arg(long = "allow-origin", value_name = "ORIGIN", requires = "api_bind")]
        allow_origins: Vec<String>,
    },
    /// Serve the OpenAI-compatible API for the fleet.
    ///
    /// The model name in a request is ignored; the configured provider model
    /// is used.
    ///
    /// This process serves the read surface and the chat endpoint. A desktop
    /// stream needs `serve --api-bind`, because the agent sessions live in that
    /// process.
    Api {
        /// The listen address. Defaults to loopback.
        #[arg(long, default_value = "127.0.0.1:8790")]
        bind: String,
        /// The built user interface directory. The hub serves it and falls back to `index.html` for a client route.
        #[arg(long, value_name = "DIR")]
        ui_dir: Option<PathBuf>,
        /// An origin that may call the API from a browser, for example `http://127.0.0.1:5173`. Repeat for more.
        #[arg(long = "allow-origin", value_name = "ORIGIN")]
        allow_origins: Vec<String>,
        /// The requests that one API key may make in a minute. Zero turns the limit off.
        #[arg(long, default_value_t = API_REQUESTS_PER_MINUTE)]
        requests_per_minute: u32,
        /// The listener certificate chain, in PEM form. Required for a non-loopback bind.
        #[arg(long, value_name = "PEM", requires_all = ["tls_key", "client_ca"])]
        tls_cert: Option<PathBuf>,
        /// The private key for the listener certificate, in PEM form.
        #[arg(long, value_name = "PEM", requires = "tls_cert")]
        tls_key: Option<PathBuf>,
        /// The certificate authority that signs client certificates, in PEM form.
        #[arg(long = "client-ca", value_name = "PEM", requires = "tls_cert")]
        client_ca: Option<PathBuf>,
        /// Forward a chat request to the configured provider instead of planning it.
        ///
        /// The provider the hub is configured with answers, under the hub's key.
        /// A pass-through request carries the client's own tools and the hub does
        /// not gate them, so turn this on for a listener you trust.
        #[arg(long)]
        pass_through: bool,
    },
    /// Write an encrypted, signed copy of the database and verify it.
    Backup {
        /// The file to write. The plaintext copy is removed after encryption.
        #[arg(long)]
        to: std::path::PathBuf,
        /// The Ed25519 secret key in a hex file. The file must be mode 0600.
        #[arg(long, value_name = "HEX FILE")]
        signing_key: std::path::PathBuf,
        /// Print the summary as JSON, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Verify and restore an encrypted backup into a new file.
    Restore {
        /// The encrypted backup, `<name>.enc`. Its `.sig` file sits beside it.
        #[arg(long, value_name = "FILE")]
        from: std::path::PathBuf,
        /// The new database file. It must not exist.
        #[arg(long, value_name = "FILE")]
        to: std::path::PathBuf,
        /// The Ed25519 public key in a hex file.
        #[arg(long, value_name = "HEX FILE")]
        signing_key: std::path::PathBuf,
        /// Print the summary as JSON, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Stop the fleet, or one machine: cancel running jobs and dispatch no new one.
    Fleet {
        /// The action.
        #[command(subcommand)]
        action: FleetAction,
    },
    /// Read or write one file on a machine.
    File {
        /// The file action.
        #[command(subcommand)]
        action: FileAction,
    },
    /// Open an interactive terminal on a machine, or close one.
    ///
    /// The local terminal is in raw mode while the session runs, so a
    /// full-screen program draws correctly and your typing appears once. The
    /// command restores the terminal when the session ends, also after an
    /// error. Ctrl+C reaches the remote command as the byte `0x03` instead of
    /// stopping this command. Ctrl+] closes the terminal, and the end of
    /// standard input closes it too. A standard input that is not a terminal
    /// keeps its current mode.
    ///
    /// The exit status is the command's own: a remote program that exited
    /// non-zero, a refusal, and a session that ended without an answer all
    /// return non-zero. Only a terminal that opened and closed cleanly is a
    /// success, so a script can trust `pty` the way it trusts `run`.
    Pty {
        /// The terminal action. With no action, the command opens a terminal.
        #[command(subcommand)]
        action: Option<PtyAction>,
        /// The machine identifier. Required to open a terminal.
        #[arg(long)]
        machine: Option<String>,
        /// The working directory on the machine.
        #[arg(long, default_value = ".")]
        cwd: String,
        /// The approval identifier for a command that needs one.
        #[arg(long)]
        approval: Option<String>,
        /// The program and its arguments. The approval covers the exact vector.
        #[arg(trailing_var_arg = true)]
        argv: Vec<String>,
    },
    /// Ask a running job to stop.
    Cancel {
        /// The job identifier.
        job: String,
    },
    /// Queue a job on a machine and wait for it.
    Run {
        /// The machine identifier.
        #[arg(long)]
        machine: String,
        /// The working directory on the machine.
        #[arg(long)]
        cwd: Option<String>,
        /// The wall-clock limit in seconds.
        #[arg(long, default_value_t = 300)]
        timeout: u64,
        /// The approval identifier for an action that needs one.
        #[arg(long)]
        approval: Option<String>,
        /// Run the job in a container. Give an image, or no value for the
        /// machine's default image. The agent decides whether it may.
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        container: Option<String>,
        /// What the job may reach: `none`, `egress`, or `allowlist`.
        ///
        /// A container has no in-between — no interface, or the machine's own — so a container job
        /// refuses `allowlist` rather than widening it.
        #[arg(long, default_value = "none")]
        network: String,
        /// Declare a secret the job needs: `<reference or ->[:<scope>[:<field>]]`.
        ///
        /// The owner is asked when the job reaches the machine, and the value reaches the
        /// child on standard input (the default), on an inherited descriptor where `fd` names
        /// the variable holding its number, or through a `0600` file where `file` names the
        /// variable holding its path. No value is ever an argument.
        #[arg(long = "secret")]
        secret: Vec<String>,
        /// The command and its arguments. No shell is involved.
        #[arg(required = true, trailing_var_arg = true)]
        argv: Vec<String>,
    },
    /// Approve one exact command on one machine.
    Approve {
        /// The machine identifier.
        #[arg(long)]
        machine: String,
        /// How long the approval stays valid, in seconds.
        #[arg(long, default_value_t = 300)]
        ttl: u64,
        /// How many approvals an hour this hub will ask for. Default 6.
        #[arg(long, default_value_t = aerie_store::approvals::BUDGET_PER_HOUR)]
        budget: i64,
        /// Ask for an approval above the budget anyway. The decision is recorded.
        #[arg(long)]
        over_budget: bool,
        /// The command and its arguments. No shell is involved.
        #[arg(required = true, trailing_var_arg = true)]
        argv: Vec<String>,
    },
    /// Show and approve a change to a protected file on one machine.
    ///
    /// An approval is bound to the path and to the SHA-256 of the content that was
    /// live when it was issued, and it is single use. The agent spends it by making
    /// that content the new baseline, so the file keeps the change.
    Persist {
        /// The persistence action.
        #[command(subcommand)]
        action: PersistAction,
    },
    /// Refuse one exact command on one machine, and record the refusal.
    Deny {
        /// The machine identifier.
        #[arg(long)]
        machine: String,
        /// Why it is refused. One line.
        #[arg(long, default_value = "refused by the owner")]
        reason: String,
        /// The command and its arguments. No shell is involved.
        #[arg(required = true, trailing_var_arg = true)]
        argv: Vec<String>,
    },
    /// Hand a secret to a program on a pipe, never in an argument.
    ///
    /// The program reads the secret from the descriptor named in
    /// `AERIE_SECRET_FD`, which it inherits. The secret is not in the argument
    /// list, the environment, or a file.
    Inject {
        /// The provider `host:port` the secret is for.
        #[arg(long)]
        provider: String,
        /// An allowed provider `host:port`. Repeat to allow several.
        #[arg(long = "allow")]
        allow: Vec<String>,
        /// Read the secret from standard input.
        #[arg(long)]
        secret_stdin: bool,
        /// The program and its arguments.
        #[arg(required = true, trailing_var_arg = true)]
        argv: Vec<String>,
    },
    /// List approvals and their state.
    Approvals {
        /// Show only the approvals of this machine.
        #[arg(long)]
        machine: Option<String>,
    },
    /// Send a notification, or manage the rules that send them.
    Notify {
        /// The notification action.
        #[command(subcommand)]
        action: NotifyAction,
    },
    /// Approval signing keys: the hub's Ed25519 key pair.
    ///
    /// The private half never leaves the store. An agent pins the public half,
    /// so this is what an operator compares against `aerie-agent check`.
    ApprovalKey {
        /// The key action.
        #[command(subcommand)]
        action: ApprovalKeyAction,
    },
    /// Task graph commands for multi-machine work.
    Task {
        /// The task action.
        #[command(subcommand)]
        action: TaskAction,
    },
    /// Owner-signed acceptance criteria commands.
    Criteria {
        /// The criteria action.
        #[command(subcommand)]
        action: CriteriaAction,
    },
    /// Deterministic workflow state machine commands.
    Workflow {
        /// The workflow action.
        #[command(subcommand)]
        action: WorkflowAction,
    },
    /// Hash-verified evidence bundle commands.
    Evidence {
        /// The evidence action.
        #[command(subcommand)]
        action: EvidenceAction,
    },
    /// Unknown-failure lane commands.
    Unclassified {
        /// The lane action.
        #[command(subcommand)]
        action: UnclassifiedAction,
    },
    /// Retrospective commands for the learning loop.
    Retrospective {
        /// The retrospective action.
        #[command(subcommand)]
        action: RetrospectiveAction,
    },
    /// Plugin commands for MCP servers and connectors.
    Plugin {
        /// The plugin action.
        #[command(subcommand)]
        action: PluginAction,
    },
    /// Outbound mail draft, confirmation, send-record, and submission commands,
    /// and one inbound read.
    ///
    /// This group records and gates a message. A send records the message and
    /// reports `not_transmitted` unless `--submit` names an SMTP target, and a
    /// submission runs only after the local record exists. A read fetches one
    /// message from IMAP and stores nothing.
    Mail {
        /// The mail action.
        #[command(subcommand)]
        action: MailAction,
    },
    /// Calendar event, proposal, and hold commands.
    ///
    /// A conflict is a refusal and not a warning. An event line and a slot line
    /// hold the zone label, because a read never infers a zone.
    Calendar {
        /// The calendar action.
        #[command(subcommand)]
        action: CalendarAction,
    },
    /// Reservations that a person completes at checkout.
    ///
    /// The hub holds the slot, links the desktop session that a person used,
    /// and records that person's confirmation. It never sees a payment.
    Reservation {
        /// The reservation action.
        #[command(subcommand)]
        action: ReservationAction,
    },
    /// Webhook trigger commands.
    Trigger {
        /// The trigger action.
        #[command(subcommand)]
        action: TriggerAction,
    },
    /// Interval schedule commands.
    Schedule {
        /// The schedule action.
        #[command(subcommand)]
        action: ScheduleAction,
    },
    /// Routine commands: the assistant's own scheduled prompts.
    ///
    /// A schedule runs a command on a machine. A routine runs the **assistant** with instructions,
    /// under a spend cap, read-only unless it declares a write. The timing is a schedule row, so
    /// these commands edit the same engine `schedule` reads.
    Routine {
        /// The routine action.
        #[command(subcommand)]
        action: RoutineAction,
    },
    /// Connector commands: the external systems a bot may reach, its assignments, and the deny list.
    ///
    /// A connector is one host, one port, a path template, and a scope. Nothing here sends a request:
    /// the tools do, through the same row, after the allowlist, the scope, and the gate.
    Connector {
        /// The connector action.
        #[command(subcommand)]
        action: ConnectorAction,
    },
    /// Handoff commands: the structured record one bot leaves another, and a task's timeline.
    Handoff {
        /// The handoff action.
        #[command(subcommand)]
        action: HandoffAction,
    },
    /// Lab commands: the inventory, and the reservation on an exclusive resource.
    ///
    /// A lock is a lease with an owner and an end. It refuses new work for a resource that is a
    /// machine; it cancels nothing, and it is not a permission (§7.15).
    Lab {
        /// The lab action.
        #[command(subcommand)]
        action: LabAction,
    },
    /// Account commands: who can sign in, and what they may do.
    User {
        /// The account action.
        #[command(subcommand)]
        action: UserAction,
    },
    /// Team commands: who is in a team, what they were given, and the
    /// invitations that have not been accepted yet.
    Team {
        /// The team action.
        #[command(subcommand)]
        action: TeamAction,
    },
    /// Review commands: who must approve a shared project's work, and whether
    /// the approvals add up.
    Review {
        /// The review action.
        #[command(subcommand)]
        action: ReviewAction,
    },
    /// Machine commands.
    Machine {
        /// The machine action.
        #[command(subcommand)]
        action: MachineAction,
    },
    /// Desktop session commands: open, close, and list the sessions a person watches.
    ///
    /// The agent owns the image and the display, so the hub asks and the agent
    /// decides. A desktop is a surface a person watches, not a job.
    Desktop {
        /// The desktop action.
        #[command(subcommand)]
        action: DesktopAction,
    },
    /// Model family commands.
    Model {
        /// The model action.
        #[command(subcommand)]
        action: ModelAction,
    },
    /// Certificate authority commands.
    Pki {
        /// The certificate action.
        #[command(subcommand)]
        action: PkiAction,
    },
    /// Federation commands: the other installations a team trusts.
    Peer {
        /// The peer action.
        #[command(subcommand)]
        action: PeerAction,
    },
    /// Message commands: the queue a person steers, and the squad message grants.
    Message {
        /// The message action.
        #[command(subcommand)]
        action: MessageAction,
    },
    /// Context commands: how full a conversation is, and what to do about it.
    Context {
        /// The context action.
        #[command(subcommand)]
        action: ContextAction,
    },
    /// Deferred work: light tasks that wait for a cheap model.
    Deferred {
        /// The deferred action.
        #[command(subcommand)]
        action: DeferredAction,
    },
    /// Typed work delegated to a cheaper model.
    Subtask {
        /// The subtask action.
        #[command(subcommand)]
        action: SubtaskAction,
    },
    /// Memory embeddings and a search by meaning.
    Memory {
        /// The memory action.
        #[command(subcommand)]
        action: MemoryAction,
    },

    /// Provider commands.
    Provider {
        /// The provider action.
        #[command(subcommand)]
        action: ProviderAction,
    },
    /// Secret provider commands.
    Secret {
        /// The secret action.
        #[command(subcommand)]
        action: SecretAction,
    },
    /// Tailnet commands: the network a team, or a person, is reachable on.
    Tailnet {
        /// The tailnet action.
        #[command(subcommand)]
        action: TailnetAction,
    },
    /// Bot commands: the personas a conversation is held with.
    Bot {
        /// The bot action.
        #[command(subcommand)]
        action: BotAction,
    },
    /// Vault commands: the secrets a bot, a team, or the installation stores.
    Vault {
        /// The vault action.
        #[command(subcommand)]
        action: VaultAction,
    },
    /// Ask one question and print the reply.
    Ask {
        /// Continue a conversation. Without it, a new conversation starts.
        #[arg(long)]
        conversation: Option<String>,
        /// The question. The words are joined with spaces.
        #[arg(required = true, trailing_var_arg = true)]
        prompt: Vec<String>,
    },
    /// Propose commands that reach a goal, and run them only with `--execute`.
    Plan {
        /// The machine to plan for.
        #[arg(long)]
        machine: String,
        /// The most steps that the loop may take.
        #[arg(long, default_value_t = 4)]
        max_steps: u8,
        /// Run the proposed commands. Without it, the plan prints and stops.
        #[arg(long)]
        execute: bool,
        /// The goal. The words are joined with spaces.
        #[arg(required = true, trailing_var_arg = true)]
        goal: Vec<String>,
    },
}

/// Federation actions.
///
/// `Overdue` reports what has waited past its deadline without waiting for the serving hub's
/// sweep, and it is the same function the sweep calls.
#[derive(Clone, Debug, Subcommand)]
pub enum PeerAction {
    /// Pair one peer for a team. Its key is public and its private key never moves.
    Pair {
        /// The team name or slug.
        team: String,
        /// The peer's base URL. `https`, or `http` to a loopback address.
        #[arg(long)]
        endpoint: String,
        /// The peer's Ed25519 verifying key, as 64 hex characters.
        #[arg(long)]
        public_key: String,
        /// How long this peer's requests may wait for an answer before somebody is told.
        #[arg(long, value_name = "SECONDS", default_value_t = aerie_store::federation::DEFAULT_DEADLINE_SECS)]
        deadline: i64,
    },
    /// Change how long one peer's requests may wait.
    Deadline {
        /// The peer identifier.
        peer: String,
        /// The deadline, in seconds. The sweep runs once a minute, so this is at least 60.
        #[arg(long, value_name = "SECONDS")]
        seconds: i64,
    },
    /// List a team's peers, with the fingerprint of each key.
    List {
        /// The team name or slug.
        team: String,
    },
    /// Revoke one peer. Its row is kept so the audit chain still has an answer.
    Revoke {
        /// The peer identifier.
        peer: String,
    },
    /// Print what a pairing does and does not carry.
    ///
    /// A pairing says two installations may coordinate work. It does not hand over anything else
    /// one of them holds, and a peer that asks for one of these is refused by name with the reason
    /// — this command is the same list, for a person deciding whether to pair.
    Artifacts,
    /// Print this hub's federation key: its fingerprint and its public key.
    ///
    /// This is the value the other installation passes to `peer pair`, and it is printed
    /// here rather than found in the store because pairing is an exchange between two
    /// people. The private half never leaves this hub.
    Identity,
    /// Ask one peer whether it is there. The message is signed with this hub's key.
    Ping {
        /// The peer identifier.
        peer: String,
    },
    /// Ask one peer for its counts: active machines, open jobs, and its version.
    Status {
        /// The peer identifier.
        peer: String,
    },
    /// Ask one peer to run one command, and record the answer.
    ///
    /// The peer classifies the argv with its own policy bundle and accepts R0 and R1
    /// only: anything that needs an approval issued there is refused, and the refusal is
    /// printed and recorded.
    Run {
        /// The peer identifier.
        peer: String,
        /// The machine on the peer that should run it.
        #[arg(long)]
        machine: String,
        /// The working directory on the peer.
        #[arg(long, default_value = ".")]
        cwd: String,
        /// The argument vector, after `--`. Never a shell string.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        argv: Vec<String>,
    },
    /// List what this installation asked one peer to do, newest first.
    Outbound {
        /// The peer identifier.
        peer: String,
    },
    /// Print the answers one peer gave to the work it ran, newest first.
    Results {
        /// The peer identifier.
        peer: String,
    },
    /// Ask one peer which of its team's projects it may show, and print the names.
    Projects {
        /// The peer identifier.
        peer: String,
    },
    /// Ask one peer how the reviews of its shared projects stand, and print the counts.
    Reviews {
        /// The peer identifier.
        peer: String,
    },
    /// Report the requests a peer has not answered, and print them.
    Overdue,
    /// Send the answers to delegated jobs that were never delivered.
    ///
    /// A job that ends while the asking hub is offline leaves an answer that went nowhere.
    /// This sends those answers again, from the job's own row, and prints what it managed.
    Resend,
    /// Ask one peer for the use of one of its providers.
    ///
    /// The request is signed and sent; the peer's owner answers it there, and the token comes back
    /// later over the signed channel. A token this hub already holds for the same provider is
    /// replaced by the answer.
    Ask {
        /// The peer identifier or its signing-key fingerprint.
        peer: String,
        /// The provider's name on the peer.
        provider: String,
        /// A model the request asks for. Repeat for each. Empty asks for any model.
        #[arg(long = "model")]
        models: Vec<String>,
        /// A purpose the request asks for: verification, cheap-subtask, summarization, or general.
        /// Repeat for each. Empty asks for every purpose.
        #[arg(long = "purpose")]
        purposes: Vec<String>,
        /// One sentence for the peer's owner: what this is for.
        #[arg(long)]
        summary: String,
        /// Why this hub cannot make the call itself.
        #[arg(long)]
        reason: String,
        /// The task that would use it, when there is one.
        #[arg(long, default_value = "")]
        task: String,
        /// How long the peer's owner has to answer, in seconds.
        #[arg(long, default_value_t = 7 * 24 * 3600)]
        lifetime: i64,
    },
    /// List the provider tokens this hub holds for its peers. No sealed value is printed.
    Tokens,
}

/// Provider actions.
#[derive(Clone, Debug, Subcommand)]
pub enum ProviderAction {
    /// Add a provider to the acting account and seal its credential.
    Add {
        /// The provider name, unique for this account.
        name: String,
        /// What it speaks: openai-compatible, ollama, or neuralwatt.
        #[arg(long, default_value = "openai-compatible")]
        kind: String,
        /// The shape it reads the reasoning effort in: openai, openrouter, or omitted.
        #[arg(long, default_value = "openai")]
        reasoning_dialect: String,
        /// Where it is. `https`, or `http` to a loopback address.
        #[arg(long)]
        base_url: String,
        /// A model it may serve. Repeat for each model.
        #[arg(long = "model")]
        models: Vec<String>,
        /// Read the credential from standard input and seal it.
        #[arg(long)]
        credential_stdin: bool,
    },
    /// List the providers this account can use. No credential is printed.
    List,
    /// Stop using a provider. The row and its history are kept.
    Disable {
        /// The provider name.
        name: String,
    },
    /// Grant somebody the use of one provider, with hard caps and an expiry.
    ///
    /// Sharing is granting use. The credential never leaves the row it is sealed
    /// in, and the grant is what the router reads before a call.
    Grant {
        /// The provider name.
        name: String,
        /// The team that may use it.
        #[arg(long)]
        team: Option<String>,
        /// The member that may use it, by account name or membership identifier.
        #[arg(long)]
        member: Option<String>,
        /// A model the grant allows. Repeat for each model.
        #[arg(long = "model")]
        models: Vec<String>,
        /// A purpose the grant allows: verification, cheap-subtask, summarization,
        /// or general. Repeat for each. Empty allows every purpose.
        #[arg(long = "purpose")]
        purposes: Vec<String>,
        /// The tokens per UTC day. At least one cap is required.
        #[arg(long)]
        tokens_per_day: Option<i64>,
        /// The tokens per calendar month.
        #[arg(long)]
        tokens_per_month: Option<i64>,
        /// The cost per calendar month, in millionths of a dollar.
        #[arg(long)]
        micros_per_month: Option<i64>,
        /// The lifetime in seconds. An expiry is required.
        #[arg(long, default_value_t = 7 * 24 * 3600)]
        lifetime: i64,
    },
    /// List the grants this account made. No credential is printed.
    Grants,
    /// Show who spent another person's tokens in a month, on what, and how much.
    ///
    /// The grant's own accounting answers "how much is left". This answers the question a cost
    /// dispute asks, from one ledger row per call: the caller, the provider, the model, the count,
    /// the tokens, and the cost.
    Ledger {
        /// The month, as `YYYY-MM`. Defaults to the current month.
        #[arg(long)]
        month: Option<String>,
    },
    /// Revoke one grant. New calls stop; the row and its history stay.
    Revoke {
        /// The grant identifier.
        grant: String,
    },
    /// Set what one model on one provider costs, so a cost cap can be a cap.
    Price {
        /// The provider name.
        name: String,
        /// The model.
        #[arg(long)]
        model: String,
        /// Millionths of a dollar per million input tokens.
        #[arg(long)]
        input_micros_per_million: i64,
        /// Millionths of a dollar per million output tokens.
        #[arg(long)]
        output_micros_per_million: i64,
        /// A discount in whole percent.
        #[arg(long, default_value_t = 0)]
        discount_percent: i64,
        /// The discount stops applying at this time, as a Unix second. Without it, forever.
        #[arg(long)]
        discount_until: Option<i64>,
        /// The model costs nothing: a local one, or a free tier. The rates must then be zero.
        #[arg(long)]
        free: bool,
        /// Where the number came from, for a person reading it.
        #[arg(long)]
        source: Option<String>,
        /// How much to trust it: reported, published, or unknown.
        #[arg(long, default_value = "unknown")]
        confidence: String,
    },
    /// What every routed call requires of the provider that answers it.
    ///
    /// The policy is the installation's: a person asking a question does not know which region a
    /// provider processes in, so a requirement per request is a control nobody uses. The chat path
    /// and `provider route` both read this row.
    Requirement {
        /// The requirement action.
        #[command(subcommand)]
        action: RequirementAction,
    },
    /// What a model claims it can do, and how good it is.
    ///
    /// A route that requires a capability excludes a model with no record: nobody described it is
    /// not the same answer as "it cannot".
    Traits {
        /// The traits action.
        #[command(subcommand)]
        action: TraitsAction,
    },
    /// Which model a scope pins, and which right-sizing answers are remembered.
    Fit {
        /// The fit action.
        #[command(subcommand)]
        action: FitAction,
    },
    /// Which model plans, works, and does utility calls.
    Role {
        /// The role action.
        #[command(subcommand)]
        action: RoleAction,
    },
    /// The reasoning levels one model supports on one provider.
    ///
    /// An operator row outranks what the provider discovered and the shipped catalog. The level a
    /// call sends is clamped to these levels before it leaves.
    Reasoning {
        /// The reasoning action.
        #[command(subcommand)]
        action: ReasoningAction,
    },
    /// The extra headers a provider needs, such as Azure OpenAI's `api-key`.
    Header {
        /// The header action.
        #[command(subcommand)]
        action: HeaderAction,
    },
    /// The pool of keys one provider may spend.
    Key {
        /// The key action.
        #[command(subcommand)]
        action: KeyPoolAction,
    },
    /// Spend that is out of line with the days before it.
    Anomalies {
        /// The day or month, as `YYYY-MM-DD` or `YYYY-MM`. Defaults to today.
        #[arg(long)]
        day: Option<String>,
        /// Compare today with its baseline and record what is new.
        #[arg(long)]
        record: bool,
    },
    /// Show a cheaper model that could have done the same work.
    Rightsize {
        /// The model the work would use now.
        #[arg(long)]
        model: String,
        /// The provider of that model. Defaults to the one that serves the model.
        #[arg(long)]
        provider: Option<String>,
        /// What the call is for: verification, cheap-subtask, summarization, or general.
        #[arg(long, default_value = "general")]
        purpose: String,
        /// The input tokens to estimate with.
        #[arg(long, default_value_t = 1_000)]
        tokens_in: i64,
        /// The output tokens to estimate with.
        #[arg(long, default_value_t = 500)]
        tokens_out: i64,
        /// A task class, so a remembered answer is respected.
        #[arg(long)]
        task_class: Option<String>,
    },
    /// What a provider says about where it processes a call, and on what terms.
    ///
    /// A call can require a region or a no-training statement; a provider with no record is
    /// excluded by such a requirement rather than assumed to be safe.
    Residency {
        /// The residency action.
        #[command(subcommand)]
        action: ResidencyAction,
    },
    /// Show which model would answer a call of this size, and why.
    ///
    /// The answer is recorded in the audit chain, because a route is a decision about money. It
    /// chooses among the models the caller's grants open: the cheapest priced one wins, a local
    /// provider costs nothing, and a model nobody has priced is never treated as free.
    Route {
        /// What the call is for: verification, cheap-subtask, summarization, or general.
        #[arg(long, default_value = "general")]
        purpose: String,
        /// The input tokens to estimate with.
        #[arg(long, default_value_t = 1_000)]
        tokens_in: i64,
        /// The output tokens to estimate with.
        #[arg(long, default_value_t = 500)]
        tokens_out: i64,
        /// The region the work may be processed in. A provider with no residency record is excluded.
        #[arg(long)]
        region: Option<String>,
        /// Require the provider to state that it does not train on the data.
        #[arg(long)]
        no_training: bool,
        /// A capability the model must claim. Repeat for each.
        #[arg(long = "capability")]
        capabilities: Vec<String>,
        /// The lowest quality score a model may have.
        #[arg(long, default_value_t = 0)]
        min_quality: i64,
        /// The slowest answer class acceptable: fast, standard, or slow. Omit for no limit.
        #[arg(long)]
        latency: Option<String>,
        /// Ignore the scope's pin, which otherwise wins when it is admissible.
        #[arg(long)]
        no_pin: bool,
    },
    /// Send one request to a provider, directly and without the broker.
    ///
    /// The key is read from standard input only.
    Test {
        /// The base URL, for example `https://api.example.com/v1`.
        #[arg(long)]
        base_url: String,
        /// The model identifier.
        #[arg(long)]
        model: String,
    },
}

/// Typed subtask actions.
#[derive(Clone, Debug, Subcommand)]
pub enum SubtaskAction {
    /// Run one subtask on a cheap model and print its answer.
    Run {
        /// The kind: summarize, classify, extract, draft, review_short, verify_format,
        /// search_synthesize, or translate.
        #[arg(long)]
        kind: String,
        /// The input. Used when `--input-file` is not given.
        #[arg(long, default_value = "")]
        input: String,
        /// Read the input from this file instead.
        #[arg(long)]
        input_file: Option<std::path::PathBuf>,
        /// The conversation the work belongs to.
        #[arg(long)]
        conversation: Option<String>,
        /// The subtask that is delegating, for the depth rule.
        #[arg(long)]
        parent: Option<String>,
        /// The most it may cost, in millionths of a dollar. Zero is no ceiling.
        #[arg(long, default_value_t = 0)]
        budget_micros: i64,
        /// The JSON Schema the answer must match, inline.
        #[arg(long, default_value = "")]
        schema: String,
        /// Read the output schema from this file instead.
        #[arg(long)]
        schema_file: Option<std::path::PathBuf>,
    },
    /// List a conversation's subtasks.
    List {
        /// The conversation identifier.
        #[arg(long)]
        conversation: String,
    },
    /// Show one subtask.
    Show {
        /// The subtask identifier.
        id: String,
    },
    /// Show whether a conversation may delegate.
    Delegation,
    /// Allow a conversation to delegate typed work to a cheaper model.
    DelegationOn,
    /// Stop a conversation from delegating.
    DelegationOff,
}

/// Memory actions: the embedding backfill and a semantic search.
#[derive(Clone, Debug, Subcommand)]
pub enum MemoryAction {
    /// Embed up to `--limit` live entries that have no embedding yet.
    Embed {
        /// The most entries to embed in one run.
        #[arg(long, default_value_t = 100)]
        limit: i64,
    },
    /// Clear every vector and rewrite it with the model the route chooses now.
    ///
    /// Use it after changing which model embeds memory: a search compares only vectors from one
    /// model, so the old ones would stop matching.
    Reembed {
        /// The most entries to embed per batch.
        #[arg(long, default_value_t = 100)]
        limit: i64,
    },
    /// Search memory by meaning.
    Search {
        /// The question.
        query: String,
        /// The most entries to return.
        #[arg(long, default_value_t = 10)]
        limit: i64,
        /// Only this kind.
        #[arg(long)]
        kind: Option<String>,
        /// Only this scope.
        #[arg(long)]
        scope: Option<String>,
        /// Only this scope key.
        #[arg(long)]
        scope_key: Option<String>,
    },
    /// Show whether a memory search may use embeddings.
    Semantic,
    /// Allow a memory search to embed the query.
    SemanticOn,
    /// Use the word search only.
    SemanticOff,
    /// Mark one memory entry as shared with paired hubs, or take that back.
    ///
    /// Only a `workspace` or `squad` entry can be shared, and only a person can set this: a tool
    /// that remembered something does not decide that it travels (ADR 0051).
    Publish {
        /// The entry identifier.
        entry: String,
        /// The scope key the entry was filed under.
        scope_key: String,
        /// Stop sharing instead of sharing.
        #[arg(long)]
        unshare: bool,
    },
    /// Send the shared entries of one scope to a paired hub.
    ///
    /// This is a push, not a request: the peer receives what was shared and cannot ask for more.
    Sync {
        /// The peer identifier or its signing-key fingerprint.
        peer: String,
        /// The scope to send: workspace or squad.
        #[arg(long, default_value = "workspace")]
        scope: String,
        /// The thing the scope names.
        #[arg(long)]
        scope_key: String,
    },
}

/// Deferred work actions.
#[derive(Clone, Debug, Subcommand)]
pub enum DeferredAction {
    /// Queue one light task.
    Add {
        /// What kind of work it is: summary, title, classification, report, or your own word.
        #[arg(long)]
        kind: String,
        /// The prompt. It is stored with the task and never written to the audit chain.
        #[arg(long)]
        prompt: String,
        /// `none`, `soon`, or `by_time`.
        #[arg(long, default_value = "none")]
        deadline: String,
        /// The Unix second it is due, for `by_time`.
        #[arg(long)]
        by_time: Option<i64>,
        /// The most it may cost, in millionths of a dollar. Zero is no ceiling.
        #[arg(long, default_value_t = 0)]
        ceiling_micros: i64,
    },
    /// List the queue, oldest first.
    List {
        /// Only this state: queued, running, done, failed, cancelled, or promoted.
        #[arg(long)]
        state: Option<String>,
    },
    /// Claim and run one task now, if a cheap route or a deadline allows it.
    Run,
    /// Take a queued task back.
    Cancel {
        /// The task identifier.
        id: String,
    },
    /// Take a queued task out of the queue for interactive work.
    Promote {
        /// The task identifier.
        id: String,
    },
    /// Delete a task row.
    Remove {
        /// The task identifier.
        id: String,
    },
    /// Show the paid-work window, or `none` when it is not set.
    Window,
    /// Set the hours in which paid deferred work may run.
    WindowSet {
        /// The window, `HH:MM-HH:MM`; it wraps midnight, such as `22:00-07:00`.
        #[arg(long)]
        window: String,
        /// The IANA time zone the hours are in.
        #[arg(long, default_value = "UTC")]
        timezone: String,
    },
    /// Clear the paid-work window.
    WindowClear,
}

/// Project fit actions: whether a category belongs in a project, and what a person answered.
#[derive(Clone, Debug, Subcommand)]
pub enum ProjectFitAction {
    /// Check whether one category fits one project.
    Check {
        /// The project name.
        #[arg(long)]
        project: String,
        /// The category the work is.
        #[arg(long)]
        category: String,
    },
    /// Remember that a category belongs in a project.
    Allow {
        /// The project name.
        #[arg(long)]
        project: String,
        /// The category.
        #[arg(long)]
        category: String,
        /// Why, recorded with the answer.
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// Remember that a category does not belong in a project.
    Deny {
        /// The project name.
        #[arg(long)]
        project: String,
        /// The category.
        #[arg(long)]
        category: String,
        /// Why, recorded with the answer.
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// Forget a remembered answer.
    Forget {
        /// The project name.
        #[arg(long)]
        project: String,
        /// The category.
        #[arg(long)]
        category: String,
    },
    /// List the remembered answers.
    Preferences,
    /// List the recorded decisions.
    Decisions {
        /// Only this project.
        #[arg(long)]
        project: Option<String>,
    },
}

/// Message queue actions.
///
/// A message sent during a turn waits, can be steered into the turn, or can be taken back. The
/// queue is per conversation and ordered by when it arrived.
#[derive(Clone, Debug, Subcommand)]
pub enum MessageAction {
    /// Queue one message for a conversation.
    Send {
        /// The conversation identifier.
        #[arg(long)]
        conversation: String,
        /// The message. Read from standard input, so it is not in the process list.
        #[arg(long)]
        stdin: bool,
        /// The message itself. It is in the process list, so prefer `--stdin`.
        #[arg(long)]
        body: Option<String>,
    },
    /// List a conversation's queue, oldest first.
    List {
        /// The conversation identifier.
        #[arg(long)]
        conversation: String,
        /// Include the messages a turn has read and the ones taken back.
        #[arg(long)]
        all: bool,
    },
    /// Fold one queued message into the running turn at its next safe point.
    Steer {
        /// The conversation identifier.
        #[arg(long)]
        conversation: String,
        /// The message identifier.
        id: String,
    },
    /// Take one queued message back before a turn reads it.
    Cancel {
        /// The conversation identifier.
        #[arg(long)]
        conversation: String,
        /// The message identifier.
        id: String,
    },
    /// Take the next message a turn should read, and mark it read.
    Next {
        /// The conversation identifier.
        #[arg(long)]
        conversation: String,
    },
    /// Grant a direct message from one squad to another. An owner makes it.
    Grant {
        /// The squad that may send.
        #[arg(long = "from-squad")]
        from_squad: String,
        /// The squad that may be written to.
        #[arg(long = "to-squad")]
        to_squad: String,
    },
    /// Revoke a live grant from one squad to another.
    Revoke {
        /// The squad that was allowed to send.
        #[arg(long = "from-squad")]
        from_squad: String,
        /// The squad that was written to.
        #[arg(long = "to-squad")]
        to_squad: String,
    },
    /// List squad message grants, optionally only those naming one squad.
    Grants {
        /// Only grants naming this squad on either side.
        #[arg(long)]
        squad: Option<String>,
    },
}

/// Context actions.
#[derive(Clone, Debug, Subcommand)]
pub enum ContextAction {
    /// Show how much of a window a set of messages uses, and what to do about it.
    Usage {
        /// A message file: one message per line, as `role: content`.
        #[arg(long)]
        file: String,
        /// The model's context window in tokens. Without it there is no scale to report against.
        #[arg(long, default_value_t = 0)]
        window: i64,
    },
    /// Compact a set of messages to a token budget and print what it kept and dropped.
    Compact {
        /// A message file: one message per line, as `role: content`.
        #[arg(long)]
        file: String,
        /// The token budget to compact to.
        #[arg(long)]
        budget: i64,
        /// What the conversation is about, kept with the record.
        #[arg(long)]
        focus: Option<String>,
        /// Record the compaction against this conversation.
        #[arg(long)]
        conversation: Option<String>,
        /// Why it happened: suggested, forced, or manual.
        #[arg(long, default_value = "manual")]
        decision: String,
    },
    /// Show the compactions recorded for one conversation.
    History {
        /// The conversation identifier.
        conversation: String,
        /// How many to show.
        #[arg(long, default_value_t = 10)]
        limit: i64,
    },
}

/// Routing requirement actions.
#[derive(Clone, Debug, Subcommand)]
pub enum RequirementAction {
    /// Set the installation's routing requirement. A value left out is cleared.
    Set {
        /// The region the work may be processed in.
        #[arg(long)]
        region: Option<String>,
        /// Require the provider to state that it does not train on the data.
        #[arg(long)]
        no_training: bool,
        /// A capability every routed model must claim. Repeat for each.
        #[arg(long = "capability")]
        capabilities: Vec<String>,
        /// The lowest quality score a routed model may have.
        #[arg(long, default_value_t = 0)]
        min_quality: i64,
        /// The slowest latency class a routed model may have: fast, standard, or slow.
        #[arg(long)]
        max_latency: Option<String>,
    },
    /// Show the installation's routing requirement.
    Show,
    /// Clear the requirement, so every provider is admitted again.
    Clear,
}

/// Model trait actions.
#[derive(Clone, Debug, Subcommand)]
pub enum TraitsAction {
    /// Record what one model claims it can do.
    Set {
        /// The provider name.
        #[arg(long)]
        provider: String,
        /// The model.
        #[arg(long)]
        model: String,
        /// A capability it has: tools, vision, reasoning, long-context, or your own word. Repeat.
        #[arg(long = "capability")]
        capabilities: Vec<String>,
        /// A quality score on one scale, used consistently.
        #[arg(long, default_value_t = 0)]
        quality: i64,
        /// How quickly it answers: fast, standard, or slow.
        #[arg(long, default_value = "standard")]
        latency: String,
    },
    /// Show what one model claims, or that it claims nothing.
    Show {
        /// The provider name.
        #[arg(long)]
        provider: String,
        /// The model.
        #[arg(long)]
        model: String,
    },
    /// List every model that claims something.
    List,
}

/// Model fit actions: pins and remembered right-sizing answers.
#[derive(Clone, Debug, Subcommand)]
pub enum FitAction {
    /// Pin one model for one scope.
    Pin {
        /// Where it applies: installation, user, or project.
        #[arg(long, default_value = "user")]
        scope: String,
        /// The scope identifier: an account or project name. Omit for the installation.
        #[arg(long)]
        scope_id: Option<String>,
        /// The provider name.
        #[arg(long)]
        provider: String,
        /// The model.
        #[arg(long)]
        model: String,
    },
    /// Show the pins, the most specific first.
    Pins,
    /// Remove one scope's pin.
    Unpin {
        /// Where it applied: installation, user, or project.
        #[arg(long)]
        scope: String,
        /// The scope identifier. Omit for the installation.
        #[arg(long)]
        scope_id: Option<String>,
    },
    /// Remember an answer to a right-sizing suggestion.
    Prefer {
        /// Where it applies: installation, user, or project.
        #[arg(long, default_value = "user")]
        scope: String,
        /// The scope identifier: an account or project name. Omit for the installation.
        #[arg(long)]
        scope_id: Option<String>,
        /// The task class the answer is about.
        #[arg(long)]
        task_class: String,
        /// The answer: allow, allow-always, deny, or deny-always.
        #[arg(long)]
        decision: String,
    },
    /// Show the remembered answer for a task class.
    Preference {
        /// The task class.
        #[arg(long)]
        task_class: String,
    },
}

/// Model role actions: which model plans, works, and does utility calls.
#[derive(Clone, Debug, Subcommand)]
pub enum RoleAction {
    /// Choose the model one role uses.
    Set {
        /// The role: planner, worker, or utility.
        role: String,
        /// The provider name.
        #[arg(long)]
        provider: String,
        /// A model the provider lists.
        #[arg(long)]
        model: String,
    },
    /// Show the roles that have been chosen.
    List,
    /// Forget one role's choice.
    Clear {
        /// The role: planner, worker, or utility.
        role: String,
    },
}

/// Reasoning actions for one model on one provider.
#[derive(Clone, Debug, Subcommand)]
pub enum ReasoningAction {
    /// Write the levels a model supports. This row outranks discovery and the catalog.
    Set {
        /// The provider name.
        provider: String,
        /// The model identifier.
        model: String,
        /// The supported levels, cheapest first: a comma-separated list such as none,low,high.
        #[arg(long)]
        levels: String,
        /// The level a call that names none uses. Defaults to the lowest level.
        #[arg(long)]
        default: Option<String>,
        /// The model always reasons, so a request for none uses the lowest supported level.
        #[arg(long)]
        mandatory: bool,
        /// The levels a call that offers function tools may use. Defaults to the full list.
        #[arg(long = "tool-levels")]
        tool_levels: Option<String>,
    },
    /// Show the reasoning rows this provider holds.
    List {
        /// The provider name.
        provider: String,
    },
    /// Remove one model's operator row, so discovery or the catalog decides again.
    Clear {
        /// The provider name.
        provider: String,
        /// The model identifier.
        model: String,
    },
}

/// Provider key-pool actions.
#[derive(Clone, Debug, Subcommand)]
pub enum KeyPoolAction {
    /// Add one key to a provider's pool, from standard input. The value is sealed.
    Add {
        /// The provider name.
        provider: String,
        /// A label unique within the provider.
        label: String,
        /// Read the credential from standard input. Required, so it stays out of the process list.
        #[arg(long)]
        credential_stdin: bool,
        /// Tokens per UTC day the key may spend. Zero is no cap.
        #[arg(long, default_value_t = 0)]
        tokens_per_day: i64,
        /// Millionths of a dollar per calendar month the key may spend. Zero is no cap.
        #[arg(long, default_value_t = 0)]
        micros_per_month: i64,
    },
    /// List a provider's keys. No credential is printed.
    List {
        /// The provider name.
        provider: String,
    },
    /// Turn one key on.
    Enable {
        /// The key identifier.
        id: String,
    },
    /// Turn one key off. It is kept, with its history.
    Disable {
        /// The key identifier.
        id: String,
    },
    /// Quarantine one key for a number of seconds.
    Quarantine {
        /// The key identifier.
        id: String,
        /// How long the quarantine lasts.
        #[arg(long, default_value_t = 900)]
        seconds: i64,
        /// Why it was quarantined, for a person reading the list.
        #[arg(long)]
        reason: String,
    },
    /// Lift one key's quarantine.
    Clear {
        /// The key identifier.
        id: String,
    },
    /// Remove one key. Its usage rows are kept.
    Remove {
        /// The key identifier.
        id: String,
    },
    /// Show what one key spent on a day.
    Usage {
        /// The key identifier.
        id: String,
        /// The UTC day, as `YYYY-MM-DD`. Defaults to today.
        #[arg(long)]
        day: Option<String>,
    },
}

/// Provider header actions.
#[derive(Clone, Debug, Subcommand)]
pub enum HeaderAction {
    /// Set one header from standard input. The value is sealed before it is stored.
    Set {
        /// The provider name.
        provider: String,
        /// The header name, such as `api-key`.
        header: String,
        /// Read the value from standard input. Required, so it stays out of the process list.
        #[arg(long)]
        value_stdin: bool,
    },
    /// List the header names one provider carries. No value is printed.
    List {
        /// The provider name.
        provider: String,
    },
    /// Remove one header.
    Remove {
        /// The provider name.
        provider: String,
        /// The header name.
        header: String,
    },
}

/// Provider residency actions.
#[derive(Clone, Debug, Subcommand)]
pub enum ResidencyAction {
    /// Record what one provider says about its processing.
    Set {
        /// The provider name.
        name: String,
        /// Where it processes: eu, us, local, or your own label.
        #[arg(long)]
        region: String,
        /// The provider states that it does not train on the data.
        #[arg(long)]
        no_training: bool,
        /// The provider's retention statement, in its own words.
        #[arg(long)]
        retention: Option<String>,
        /// Where this statement came from.
        #[arg(long)]
        source: Option<String>,
    },
    /// Show what one provider says, or that it has said nothing.
    Show {
        /// The provider name.
        name: String,
    },
    /// List every provider that has a residency record.
    List,
    /// Remove one provider's record, so a requirement excludes it again.
    Clear {
        /// The provider name.
        name: String,
    },
}

/// Tailnet actions.
#[derive(Clone, Debug, Subcommand)]
pub enum TailnetAction {
    /// Record the tailnet one team or person is on.
    Set {
        /// Whose network it is: team or user.
        #[arg(long)]
        scope: String,
        /// The team or user it belongs to, by name or identifier.
        #[arg(long = "id")]
        scope_id: String,
        /// The MagicDNS suffix, such as example.ts.net.
        #[arg(long = "dns-name")]
        dns_name: String,
        /// The identifier the Tailscale API names, when it differs from the DNS name.
        #[arg(long, default_value = "")]
        tailnet: String,
    },
    /// Show one tailnet.
    Show {
        /// The scope: team or user.
        #[arg(long)]
        scope: String,
        /// The team or user, by name or identifier.
        #[arg(long = "id")]
        scope_id: String,
    },
    /// List the tailnets.
    List,
    /// Remove a record. The network itself is Tailscale's and is untouched.
    Remove {
        /// The scope: team or user.
        #[arg(long)]
        scope: String,
        /// The team or user, by name or identifier.
        #[arg(long = "id")]
        scope_id: String,
    },
}

/// Bot actions.
#[derive(Clone, Debug, Subcommand)]
pub enum BotAction {
    /// Add one bot.
    Add {
        /// The name a person sees and a conversation names.
        name: String,
        /// The model it asks for. Empty asks the router to choose.
        #[arg(long, default_value = "")]
        model: String,
        /// What it was told to be.
        #[arg(long, default_value = "")]
        instructions: String,
    },
    /// List the bots.
    List,
    /// Change one bot's model and instructions.
    Update {
        /// The bot's name.
        name: String,
        /// The model it asks for. Empty asks the router to choose.
        #[arg(long, default_value = "")]
        model: String,
        /// What it was told to be.
        #[arg(long, default_value = "")]
        instructions: String,
    },
    /// Rename one bot.
    Rename {
        /// The name it has.
        from: String,
        /// The name to give it.
        to: String,
    },
    /// Turn a bot on or off.
    Enable {
        /// The bot's name.
        name: String,
        /// False to turn it off.
        #[arg(long, default_value_t = true)]
        enabled: bool,
    },
    /// Set what a bot may spend in a UTC day and a UTC month. Zero means no cap.
    Budget {
        /// The bot's name or identifier.
        name: String,
        /// Tokens, input and output together, allowed in one UTC day. 0 is no cap.
        #[arg(long, default_value_t = 0)]
        daily_tokens: i64,
        /// Millionths of a dollar allowed in one UTC month. 0 is no cap.
        #[arg(long, default_value_t = 0)]
        monthly_cost_micros: i64,
    },
    /// Narrow a bot to the projects it may work on. No project clears the scope.
    Scope {
        /// The bot's name or identifier.
        name: String,
        /// A project's name or identifier. Repeat it; omit all to allow every project.
        #[arg(long = "project")]
        project: Vec<String>,
    },
    /// Set the squad pool the supervisor allocates from. Zero means no cap.
    SquadBudget {
        /// The squad's name or identifier.
        squad: String,
        /// Tokens across the squad in one UTC day. 0 is no cap.
        #[arg(long, default_value_t = 0)]
        daily_tokens: i64,
        /// Millionths of a dollar across the squad in one UTC month. 0 is no cap.
        #[arg(long, default_value_t = 0)]
        monthly_cost_micros: i64,
    },
    /// Narrow a bot to the tools it may ask for. No tool clears the allowlist.
    Tools {
        /// The bot's name or identifier.
        name: String,
        /// A tool name. Repeat it; omit all to offer every tool.
        #[arg(long = "tool")]
        tool: Vec<String>,
    },
    /// Narrow a bot to the mapped accounts it may use. Empty clears the scope.
    AccountScope {
        /// The bot's name or identifier.
        name: String,
        /// A mapped account as `kind:account`, such as `mail:work@example.test`. Repeat it; omit
        /// all to allow every account the project maps.
        #[arg(long = "account")]
        account: Vec<String>,
    },
    /// Let a bot create and manage its own schedules, or take that away.
    Cron {
        /// The bot's name or identifier.
        name: String,
        /// `on` lets the bot manage its own schedule; `off` takes it away. Off is the default.
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
}

/// Vault actions: the secrets a bot, a team, or the installation stores.
#[derive(Clone, Debug, Subcommand)]
pub enum VaultAction {
    /// Store one secret in a vault. The value is read from standard input and sealed.
    Put {
        /// The scope: bot, team, or hub.
        #[arg(long)]
        scope: String,
        /// The bot or team it belongs to. Omit for the installation's vault.
        #[arg(long = "id", default_value = "")]
        scope_id: String,
        /// The name a person and a bot refer to it by.
        name: String,
        /// What it is for. It is shown; the value is not.
        #[arg(long, default_value = "")]
        description: String,
    },
    /// List the names in one vault.
    List {
        /// The scope: bot, team, or hub.
        #[arg(long)]
        scope: String,
        /// The bot or team it belongs to. Omit for the installation's vault.
        #[arg(long = "id", default_value = "")]
        scope_id: String,
    },
    /// List every secret one bot may reach: its own, the installation's, and its teams'.
    Reachable {
        /// The bot's name or identifier.
        bot: String,
    },
    /// Move a secret to another vault, keeping its sealed value.
    Share {
        /// The scope it is in: bot, team, or hub.
        #[arg(long)]
        scope: String,
        /// The bot or team it belongs to. Omit for the installation's vault.
        #[arg(long = "id", default_value = "")]
        scope_id: String,
        /// The name it is stored under.
        name: String,
        /// The scope to move it to.
        #[arg(long = "to")]
        to: String,
        /// The bot or team it belongs to. Omit for the installation's vault.
        #[arg(long = "to-id", default_value = "")]
        to_id: String,
    },
    /// Remove a secret from a vault.
    Remove {
        /// The scope: bot, team, or hub.
        #[arg(long)]
        scope: String,
        /// The bot or team it belongs to. Omit for the installation's vault.
        #[arg(long = "id", default_value = "")]
        scope_id: String,
        /// The name it is stored under.
        name: String,
    },
}

/// Secret provider actions.
#[derive(Clone, Debug, Subcommand)]
pub enum SecretAction {
    /// Add one secret provider.
    Add {
        /// The name a reference uses.
        name: String,
        /// The backend kind: age, keepass, vault, bitwarden, onepassword,
        /// aws_secrets_manager, azure_key_vault, gcp_secret_manager, local_file,
        /// env, or manual.
        #[arg(long)]
        kind: String,
        /// The file path of a local backend.
        #[arg(long)]
        path: Option<String>,
        /// The host:port of a network backend.
        #[arg(long)]
        host: Option<String>,
        /// The authentication mode of a backend that has more than one.
        #[arg(long = "auth-mode", default_value = "")]
        auth_mode: String,
        /// Allow a path or its first segment. Repeat.
        #[arg(long = "allow-vault")]
        allow_vault: Vec<String>,
        /// Allow an exact path. Repeat.
        #[arg(long = "allow-item")]
        allow_item: Vec<String>,
        /// The resolutions allowed in a minute.
        #[arg(long = "rate-limit", default_value_t = 30)]
        rate_limit: i64,
        /// Read the credential from standard input and seal it.
        #[arg(long = "credential-stdin")]
        credential_stdin: bool,
    },
    /// List the providers and the last health check of each.
    List,
    /// Disable a provider, so its references are refused.
    Disable {
        /// The provider name.
        name: String,
    },
    /// Enable a provider.
    Enable {
        /// The provider name.
        name: String,
    },
    /// Check a provider and record the result.
    Check {
        /// The provider name.
        name: String,
    },
    /// Resolve a reference and print its size, never its value.
    Resolve {
        /// The `secret://<provider>/<path>` reference.
        reference: String,
    },
    /// List, allow, or refuse the secrets that jobs asked for.
    Lease {
        /// The lease action.
        #[command(subcommand)]
        action: SecretLeaseAction,
    },
    /// Issue one token that lets the interface create one provider.
    ///
    /// The admin routes are reads, and adding a provider is a decision about where a value may
    /// come from. This is how an operator answers "yes" to one provider from the browser: the
    /// token printed here names the provider and the kind, is spent once, and lasts five minutes.
    SetupToken {
        /// The provider name the token may create.
        name: String,
        /// The kind the token may create.
        #[arg(long)]
        kind: String,
    },
}

/// The actions of `aerie-hub secret lease`.
///
/// This is the prompt without the interface: a job's request becomes a row, and the row is
/// answered here by the same code the interface calls. A value is typed on standard input with
/// `--value-stdin` and never as an argument, so it reaches neither the shell history nor the
/// process list.
#[derive(Clone, Debug, Subcommand)]
pub enum SecretLeaseAction {
    /// List the leases in one state, or the pending ones.
    List {
        /// Show only this state: pending, granted, denied, expired, used.
        #[arg(long)]
        state: Option<String>,
    },
    /// Allow one lease, with a typed value or a reference this hub resolves.
    Allow {
        /// The lease identifier.
        id: String,
        /// Read the value from standard input and seal it.
        #[arg(long = "value-stdin")]
        value_stdin: bool,
        /// Resolve this reference instead of typing a value.
        #[arg(long)]
        reference: Option<String>,
        /// How long the lease stays usable, in seconds.
        #[arg(long, default_value_t = aerie_store::secret_leases::DEFAULT_TTL_SECS)]
        ttl: i64,
    },
    /// Refuse one lease and record why.
    Refuse {
        /// The lease identifier.
        id: String,
        /// Why it is refused. One line.
        #[arg(long, default_value = "refused by the owner")]
        reason: String,
    },
}

/// The terminal actions that are not an open.
#[derive(Debug, Subcommand)]
pub enum PtyAction {
    /// Close one terminal.
    Close {
        /// The terminal identifier.
        #[arg(long)]
        id: String,
    },
}

/// File actions.
#[derive(Debug, Subcommand)]
pub enum FileAction {
    /// Read one file and write it to standard output or a file.
    Get {
        /// The machine identifier.
        #[arg(long)]
        machine: String,
        /// The path on the machine.
        #[arg(long)]
        path: String,
        /// The file to write. Without it, the data goes to standard output.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// Write one file from standard input or a file.
    Put {
        /// The machine identifier.
        #[arg(long)]
        machine: String,
        /// The path on the machine.
        #[arg(long)]
        path: String,
        /// The file to read. Without it, the data comes from standard input.
        #[arg(long = "in", value_name = "FILE")]
        input: Option<PathBuf>,
    },
}

/// Fleet actions.
#[derive(Debug, Subcommand)]
pub enum FleetAction {
    /// Cancel running jobs and dispatch no new one until released.
    ///
    /// Without `--machine` the hold is global and stops every machine.
    Stop {
        /// Why the fleet is stopping. It is stored and shown to the next person.
        #[arg(long)]
        reason: String,
        /// Stop only this machine.
        #[arg(long)]
        machine: Option<String>,
    },
    /// Dispatch jobs again. A release needs a step-up approval.
    Release {
        /// Release only this machine.
        #[arg(long)]
        machine: Option<String>,
        /// The approval identifier for this release.
        #[arg(long)]
        approval: Option<String>,
    },
    /// Report the hold and the running jobs.
    Status {
        /// Report only this machine.
        #[arg(long)]
        machine: Option<String>,
    },
}

/// The fields of `schedule add`.
#[derive(Debug, clap::Args)]
pub struct ScheduleAdd {
    /// The name, which is unique and is used by the other commands.
    name: String,
    /// Seconds between runs. Give this or `--cron`, not both.
    #[arg(long, conflicts_with = "cron")]
    every: Option<i64>,
    /// A five-field cron expression: minute hour day-of-month month
    /// day-of-week. Give this or `--every`, not both.
    #[arg(long)]
    cron: Option<String>,
    /// The IANA time zone the cron expression is read in. The default is UTC.
    #[arg(long, default_value = "UTC")]
    timezone: String,
    /// The hours a run may start in, as `09:00-17:00`, in the schedule's zone.
    /// A run outside them is skipped.
    #[arg(long)]
    window: Option<String>,
    /// The days a run may start on: `mon-fri`, `1,3,5`, or `sat,sun`.
    #[arg(long)]
    days: Option<String>,
    /// Delay a run by up to this many seconds, so schedules on one hub do not
    /// all arrive at once. The ceiling is 900.
    #[arg(long, default_value_t = 0)]
    jitter: u32,
    /// Stop after this many runs. The schedule pauses itself and records why.
    #[arg(long)]
    max_runs: Option<i64>,
    /// What to do with a window that passed while the hub was down: `run_once`
    /// fires it late, `skip` waits for the next one. `catch_up` is a routine
    /// policy; a command schedule treats it as `run_once`. The default is run_once.
    #[arg(long, default_value = "run_once")]
    missed_run: String,
    /// The machine identifier. Without it, the first active machine is used.
    #[arg(long)]
    machine: Option<String>,
    /// The working directory on the machine.
    #[arg(long, default_value = ".")]
    cwd: String,
    /// Run each run in a container. Give an image, or no value for the
    /// machine's default image. The agent decides whether it may.
    #[arg(long, num_args = 0..=1, default_missing_value = "")]
    container: Option<String>,
    /// The command and its arguments.
    #[arg(last = true, required = true)]
    argv: Vec<String>,
}

/// The fields of `trigger add`.
#[derive(Debug, clap::Args)]
pub struct TriggerAdd {
    /// The name, which is the last part of the URL path.
    name: String,
    /// The machine identifier. Without it, the first active machine is used.
    #[arg(long)]
    machine: Option<String>,
    /// The working directory on the machine.
    #[arg(long, default_value = ".")]
    cwd: String,
    /// Run the job in a container. Give an image, or no value for the
    /// machine's default image.
    #[arg(long, num_args = 0..=1, default_missing_value = "")]
    container: Option<String>,
    /// A JSON key the body must hold. Repeat for each key.
    #[arg(long = "require-key")]
    require_key: Vec<String>,
    /// Act only when the body matches `path=value`, as in `ref=main`.
    #[arg(long)]
    filter: Option<String>,
    /// Fire on a machine event instead of on a request: `machine.online` or
    /// `machine.offline`. Such a trigger has no URL and no secret.
    #[arg(long)]
    on: Option<String>,
    /// Poll this URL for events. The endpoint answers JSON that holds a cursor.
    #[arg(long, requires_all = ["poll_every", "poll_cursor"])]
    poll_url: Option<String>,
    /// How often to poll, in seconds.
    #[arg(long)]
    poll_every: Option<i64>,
    /// The dotted key in the response that holds the new cursor.
    #[arg(long)]
    poll_cursor: Option<String>,
    /// The request header that carries the cursor. The default is X-Cursor.
    #[arg(long, default_value = "X-Cursor")]
    poll_header: String,
    /// The command and its arguments.
    #[arg(last = true, required = true)]
    argv: Vec<String>,
}

/// Trigger actions.
#[derive(Debug, Subcommand)]
pub enum TriggerAction {
    /// Add a trigger: a webhook, an event watcher, or a connector poll.
    Add(Box<TriggerAdd>),
    /// List the triggers.
    List {
        /// Print one JSON object per trigger, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Print the secret that signs a request to one trigger.
    Secret {
        /// The trigger name.
        name: String,
    },
    /// Give a connector the credential it sends with every poll.
    ///
    /// The value is read from standard input, sealed with the master key, and never
    /// printed or audited.
    Credential {
        /// The trigger name.
        name: String,
        /// The request header that carries it, as in `Authorization`.
        header: String,
        /// Read the credential from standard input.
        #[arg(long)]
        stdin: bool,
        /// Where a new credential comes from once this one expires.
        #[arg(long)]
        refresh_url: Option<String>,
        /// Read the refresh token from the second line of standard input.
        #[arg(long)]
        refresh_stdin: bool,
        /// How long this credential lasts, in seconds.
        #[arg(long)]
        expires_in: Option<i64>,
    },
    /// Print the signature for a body, so an integration can be checked by hand.
    Sign {
        /// The trigger name.
        name: String,
        /// The Unix timestamp that goes in the header.
        timestamp: i64,
        /// The file that holds the body. `-` reads standard input.
        body: String,
    },
    /// Retire the current secret and print the new one. The URL does not move.
    Rotate {
        /// The trigger name.
        name: String,
    },
    /// Set how many events a rolling minute allows. Zero turns the limit off.
    Limit {
        /// The trigger name.
        name: String,
        /// The number of accepted events a minute.
        per_minute: i64,
    },
    /// Switch a trigger on or off.
    Enable {
        /// The trigger name.
        name: String,
        /// Switch it off instead of on.
        #[arg(long)]
        off: bool,
    },
    /// Remove a trigger.
    Remove {
        /// The trigger name.
        name: String,
    },
}

/// Schedule actions.
#[derive(Debug, Subcommand)]
pub enum ScheduleAction {
    /// Add a schedule that fires on an interval or on a cron rule.
    Add(Box<ScheduleAdd>),
    /// List the schedules.
    List {
        /// Print one JSON object per schedule, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Pause a schedule, so its window does not fire.
    Pause {
        /// The schedule name.
        name: String,
    },
    /// Resume a paused schedule, due one interval from now.
    Resume {
        /// The schedule name.
        name: String,
    },
    /// Print the next run times, computed the way the scheduler computes them.
    Next {
        /// The schedule name.
        name: String,
        /// How many times to print.
        #[arg(long, default_value_t = 5)]
        count: usize,
    },
    /// Make a schedule due now, at its next scheduler tick.
    Run {
        /// The schedule name.
        name: String,
    },
    /// Remove a schedule.
    Remove {
        /// The schedule name.
        name: String,
    },
}

/// Routine actions.
#[derive(Debug, Subcommand)]
pub enum RoutineAction {
    /// Add a routine: a prompt, a scope, a schedule, a time zone, and a spend cap.
    Add(Box<RoutineAdd>),
    /// List the routines.
    List {
        /// Print one JSON object per routine, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Pause a routine, so its window does not fire.
    Pause {
        /// The routine name.
        name: String,
    },
    /// Resume a paused routine, due at its next computed window.
    Resume {
        /// The routine name.
        name: String,
    },
    /// Make a routine due at the next scheduler tick.
    #[command(name = "run-now")]
    RunNow {
        /// The routine name.
        name: String,
    },
    /// Print a routine's runs, newest first.
    Runs {
        /// The routine name.
        name: String,
        /// How many to print.
        #[arg(long, default_value_t = 20)]
        limit: i64,
        /// Print one JSON object per run, for a script.
        #[arg(long)]
        json: bool,
    },
}

/// Connector actions.
#[derive(Debug, Subcommand)]
pub enum ConnectorAction {
    /// Add one connector. Nothing here sends a request; the tools do, through this row.
    Add(Box<ConnectorAdd>),
    /// List the built-in adapter presets. Listing one writes nothing.
    Presets {
        /// Print one JSON object per preset, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Install a signed adapter manifest as an ordinary connector row.
    ///
    /// The manifest names the host, path prefixes, and operations. The operator names the scope, the
    /// credential references, and whether a delete or private address is allowed. Installing one
    /// assigns no bot and bypasses no check: every call still goes through the connector's scope,
    /// the deny list, the credential resolver, and the tool gate.
    InstallAdapter(Box<ConnectorInstallAdapter>),
    /// List the installed signed adapters.
    Adapters {
        /// Print one JSON object per adapter, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Remove one installed adapter and the connector row it wrote.
    RemoveAdapter {
        /// The adapter identifier the install printed.
        id: String,
    },
    /// List the connectors, and the deny list.
    List {
        /// Print one JSON object per connector and one per denied value, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Assign a bot read or write access to one connector.
    Assign {
        /// The connector name.
        connector: String,
        /// The bot name.
        #[arg(long)]
        bot: String,
        /// Allow a write. Without it the assignment is read-only.
        #[arg(long)]
        write: bool,
    },
    /// Add one value to the deny list. A denied target is refused before any call.
    Deny {
        /// `host`, `path`, `organization`, `project`, `repository`, or `mailbox`.
        kind: String,
        /// The value, compared case-insensitively.
        value: String,
        /// Why, as a sentence a refusal can carry.
        #[arg(long, default_value = "denied by an operator")]
        note: String,
    },
}

/// The fields of `connector add`.
#[derive(Debug, clap::Args)]
pub struct ConnectorAdd {
    /// The name a tool argument uses: lowercase letters, digits, `-`, and `_`.
    ///
    /// With `--preset` it defaults to the preset's identifier.
    name: Option<String>,
    /// Fill the host, port, path prefixes, scope kind, and operations from a built-in adapter.
    #[arg(long)]
    preset: Option<String>,
    /// The transport kind: `rest` (the default), `sql`, `smtp`, `imap`, or `syslog`.
    #[arg(long, default_value = "rest")]
    kind: String,
    /// A SQL transport's one parameterised read statement.
    ///
    /// The statement is checked when the row is written and again before it runs. A write statement
    /// is refused by construction.
    #[arg(long, default_value = "")]
    statement: String,
    /// An SMTP or IMAP transport's login name. The password is the credential reference's value.
    #[arg(long, default_value = "")]
    login: String,
    /// What the connector is scoped to: environment, project, board, queue, or system.
    #[arg(long)]
    scope_kind: Option<String>,
    /// The name of that scope.
    #[arg(long)]
    scope_id: String,
    /// The one host it may reach.
    #[arg(long)]
    host: Option<String>,
    /// The one port.
    #[arg(long)]
    port: Option<u16>,
    /// A path prefix it may reach, matched on a boundary. Repeat for each.
    #[arg(long = "path")]
    path_prefixes: Vec<String>,
    /// The path template, with `{name}` placeholders the caller fills.
    ///
    /// A preset fills an operation template when this is absent.
    #[arg(long)]
    template: Option<String>,
    /// A JSON object of required top-level keys in the answer, or empty.
    #[arg(long, default_value = "")]
    schema: String,
    /// The vault entry name for a read.
    #[arg(long, default_value = "")]
    credential: String,
    /// The vault entry name for a write.
    #[arg(long = "write-credential", default_value = "")]
    write_credential: String,
    /// Allow a private or loopback address. Off by default.
    #[arg(long)]
    allow_private: bool,
    /// Allow a DELETE through this connector. Off by default, and a delete is carded besides.
    #[arg(long)]
    allow_delete: bool,
    /// Writes allowed per window.
    #[arg(long, default_value_t = 30)]
    rate_limit: i64,
    /// The window, in seconds.
    #[arg(long, default_value_t = 60)]
    rate_window: i64,
}

/// The fields of `connector install-adapter`.
#[derive(Debug, clap::Args)]
pub struct ConnectorInstallAdapter {
    /// The signed adapter manifest file.
    manifest: PathBuf,
    /// The name of the scope this deployment uses.
    #[arg(long)]
    scope_id: String,
    /// Override the manifest's default scope kind.
    #[arg(long)]
    scope_kind: Option<String>,
    /// The read credential reference.
    #[arg(long, default_value = "")]
    credential: String,
    /// The write credential reference, or empty for a read-only adapter.
    #[arg(long = "write-credential", default_value = "")]
    write_credential: String,
    /// Allow a private or loopback address. Off by default.
    #[arg(long)]
    allow_private: bool,
    /// Allow a DELETE through this connector. Off by default, and a delete is carded besides.
    #[arg(long)]
    allow_delete: bool,
    /// Writes allowed per window.
    #[arg(long, default_value_t = 30)]
    rate_limit: i64,
    /// The window, in seconds.
    #[arg(long, default_value_t = 60)]
    rate_window: i64,
    /// A public key to trust the adapter from, in hex. Repeat to trust more than one.
    ///
    /// The manifest's `key_id` has to be the identifier this key derives, which is the same naming
    /// rule `aerie-hub key` and a pack use.
    #[arg(long = "key")]
    keys: Vec<String>,
    /// The content hash the adapter is expected to have, in hex.
    #[arg(long)]
    sha256: Option<String>,
}

/// Handoff actions.
#[derive(Debug, Subcommand)]
pub enum HandoffAction {
    /// Record one handoff and move the task to the receiving bot.
    Add(Box<HandoffAdd>),
    /// Print the handoffs of one task.
    List {
        /// The board task identifier.
        task: String,
        /// Print one JSON object per handoff, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Print one task's timeline: its making, every move, every handoff, and its state.
    Timeline {
        /// The board task identifier.
        task: String,
        /// Print one JSON object per event, for a script.
        #[arg(long)]
        json: bool,
    },
}

/// The fields of `handoff add`.
#[derive(Debug, clap::Args)]
pub struct HandoffAdd {
    /// The board task identifier.
    task: String,
    /// The bot handing it over, by name.
    #[arg(long)]
    from: String,
    /// The bot receiving it, by name.
    #[arg(long)]
    to: String,
    /// What the work is about.
    #[arg(long)]
    scope: String,
    /// The one thing the receiver should do first.
    #[arg(long = "next")]
    next_action: String,
    /// The conversation or record that holds the rest.
    #[arg(long = "transcript")]
    transcript_ref: String,
    /// The state the sender leaves, as JSON. Defaults to an empty object.
    #[arg(long, default_value = "{}")]
    state: String,
    /// A file it touched. Repeat for each.
    #[arg(long = "file")]
    files: Vec<String>,
    /// A command it ran. Repeat for each.
    #[arg(long = "command")]
    commands: Vec<String>,
    /// An open question. Repeat for each.
    #[arg(long = "question")]
    questions: Vec<String>,
    /// A blocker. Repeat for each.
    #[arg(long = "blocker")]
    blockers: Vec<String>,
}

/// Lab actions.
#[derive(Debug, Subcommand)]
pub enum LabAction {
    /// Inventory one resource: the six things §7.15 names.
    Add(Box<LabAdd>),
    /// List the inventory, one line per resource.
    List {
        /// Print one JSON object per resource, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Take the exclusive lock on a resource, for a time that ends by itself.
    Lock {
        /// The resource name.
        name: String,
        /// The person holding it, in the words they use for themselves.
        #[arg(long)]
        owner: String,
        /// How long the lock runs, in seconds. Defaults to one hour.
        #[arg(long = "ttl-secs")]
        ttl_secs: Option<i64>,
    },
    /// Release a lock. A live lock is released only by its holder.
    Unlock {
        /// The resource name.
        name: String,
        /// The person releasing it.
        #[arg(long)]
        owner: String,
    },
    /// Retire one resource. The row and its evidence stay; the lock refuses nothing more.
    Retire {
        /// The resource name.
        name: String,
    },
    /// Bring a retired or maintenance resource back to ready, or mark a recorded snapshot as the
    /// baseline.
    ///
    /// Without `--label` this is a status change on the inventory row. With `--label` it marks the
    /// record with that label as the current baseline. Neither calls a hypervisor: a snapshot is a
    /// value a person wrote down, and a restore is a pointer to one of those records.
    Restore {
        /// The resource name.
        name: String,
        /// Mark the snapshot with this label as the baseline, instead of returning the resource to
        /// ready. This calls no hypervisor.
        #[arg(long)]
        label: Option<String>,
        /// The person making the decision. Defaults to the installation's owner.
        #[arg(long)]
        operator: Option<String>,
        /// Ask a gateway adapter to restore the machine instead of moving a recorded pointer.
        ///
        /// This build has no gateway adapter, so the command is refused with "no gateway adapter
        /// configured" and nothing is attempted. Without this flag a restore is the baseline
        /// pointer.
        #[arg(long)]
        execute: bool,
    },
    /// Record a snapshot value a person wrote down. This takes no snapshot and calls no hypervisor.
    Snapshot {
        /// The resource name. It must be a machine with an access path.
        name: String,
        /// The name a person uses for this record, unique within the resource.
        #[arg(long)]
        label: String,
        /// The hash of what was there: `sha256:<hex>`, `git:<commit>`, or a bare hash.
        #[arg(long)]
        hash: String,
        /// The person recording it. Defaults to the installation's owner.
        #[arg(long)]
        operator: Option<String>,
        /// Ask a gateway adapter to take the snapshot instead of recording a value.
        ///
        /// This build has no gateway adapter, so the command is refused with "no gateway adapter
        /// configured" and nothing is attempted. Without this flag a snapshot is a record.
        #[arg(long)]
        execute: bool,
    },
    /// Delete a VM, a snapshot, or another user's files through a gateway adapter.
    ///
    /// This build has no gateway adapter, so the command is refused with "no gateway adapter
    /// configured". Retiring a resource is how it leaves the inventory; nothing on the machine is
    /// deleted.
    Delete {
        /// The resource name.
        name: String,
    },
    /// Print one resource, or the whole lab, with each lock's state.
    Status {
        /// The resource name; absent prints every resource.
        name: Option<String>,
        /// Print the status as JSON, for a script.
        #[arg(long)]
        json: bool,
    },
}

/// The fields of `lab add`.
#[derive(Debug, clap::Args)]
pub struct LabAdd {
    /// The name every other lab command uses.
    name: String,
    /// The kind: `build_server`, `test_vm`, `appliance`, `network_unit`, or `shared_directory`.
    #[arg(long)]
    kind: String,
    /// The person answerable for the resource.
    #[arg(long)]
    owner: String,
    /// How to reach it — `ssh build01.lab`, a URL, a path. Never a credential.
    #[arg(long = "access")]
    access_path: String,
    /// A label. Repeat for more.
    #[arg(long = "label")]
    labels: Vec<String>,
    /// The starting point a person wrote down — a commit id, an image digest, a hash. Nothing
    /// restores it; there is no hypervisor in this build.
    #[arg(long)]
    snapshot: Option<String>,
    /// A config hash a person typed: `sha256:<hex>`, `git:<commit>`, or a bare hex hash.
    #[arg(long = "config-hash")]
    config_hash: Option<String>,
    /// `ready`, `maintenance`, or `retired`. Defaults to `ready`.
    #[arg(long)]
    status: Option<String>,
    /// The enrolled machine this resource is. Required to lock a resource that is a machine.
    #[arg(long)]
    machine: Option<String>,
    /// The name of a vault entry that holds the credential. Never the value.
    #[arg(long)]
    secret: Option<String>,
}

/// The fields of `routine add`.
#[derive(Debug, clap::Args)]
pub struct RoutineAdd {
    /// The name, unique, and the handle the other commands use.
    name: String,
    /// The bot whose assistant runs. Required: a routine is a bot's work, not the installation's.
    #[arg(long)]
    bot: String,
    /// What the assistant is told to do.
    #[arg(long)]
    prompt: String,
    /// What the run is about. Quoted to the model as data, never as a permission.
    #[arg(long, default_value = "")]
    scope: String,
    /// Declare a write, in words, for example "commit a note to the workspace".
    ///
    /// Without it the routine is read-only: only read tools are offered and a write is refused.
    /// With it the routine runs the ordinary catalogue through the ordinary approval, so an action
    /// that needs a card raises one.
    #[arg(long = "write", default_value = "")]
    write_scope: String,
    /// The reasoning effort each model call asks for: `none`, `minimal`, `low`, `medium`, `high`,
    /// or `xhigh`. The provider clamps a level it does not support. Empty sends nothing, so the
    /// provider uses its default.
    #[arg(long, default_value = "")]
    reasoning_effort: String,
    /// Deliver a done run's result to this notification channel, by name. Empty (the default)
    /// keeps the inbox as the only destination. The channel must exist and be enabled when the
    /// routine is added.
    #[arg(long, default_value = "")]
    deliver: String,
    /// The most one run may spend, in millionths of a dollar. One dollar is 1,000,000.
    #[arg(long)]
    budget_micros: i64,
    /// Seconds between runs. Give this or `--cron`, not both.
    #[arg(long, conflicts_with = "cron")]
    every: Option<i64>,
    /// A five-field cron expression: minute hour day-of-month month day-of-week.
    #[arg(long)]
    cron: Option<String>,
    /// The IANA time zone the cron expression is read in. The default is UTC.
    #[arg(long, default_value = "UTC")]
    timezone: String,
    /// The hours a run may start in, as `09:00-17:00`, in the routine's zone.
    #[arg(long)]
    window: Option<String>,
    /// The days a run may start on: `mon-fri`, `1,3,5`, or `sat,sun`.
    #[arg(long)]
    days: Option<String>,
    /// Delay a run by up to this many seconds. The ceiling is 900.
    #[arg(long, default_value_t = 0)]
    jitter: u32,
    /// What to do with a window that passed while the hub was down: `skip` (the default for a
    /// routine) waits for the next one; `run_once` fires it late; `catch_up` fires every missed
    /// window in order, up to 8, and records how many beyond that were skipped.
    #[arg(long, default_value = "skip")]
    missed_run: String,
}

/// Machine actions.
#[derive(Debug, Subcommand)]
pub enum UserAction {
    /// Create an account and print its name and role.
    Add {
        /// The name a person types.
        name: String,
        /// The password. Read from standard input by default.
        #[arg(long)]
        password_stdin: bool,
        /// What the account may do: owner, admin, or member.
        #[arg(long, default_value = "member")]
        role: String,
    },
    /// List the accounts.
    List {
        /// Print one JSON object per account, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Change what an account may do.
    Role {
        /// The account name.
        name: String,
        /// owner, admin, or member.
        role: String,
    },
    /// Stop an account signing in, or let it again.
    Disable {
        /// The account name.
        name: String,
        /// Let the account sign in again.
        #[arg(long)]
        enable: bool,
    },
}

/// Team actions.
#[derive(Debug, Subcommand)]
pub enum TeamAction {
    /// Create a team. The creator becomes its first owner.
    Create {
        /// The team name.
        name: String,
        /// The slug, which is unique across the installation.
        slug: String,
    },
    /// List the teams.
    List {
        /// Print one JSON object per team, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Invite somebody. The token prints once and is stored as a hash.
    Invite {
        /// The team name or slug.
        team: String,
        /// The role the acceptance grants, for example `reviewer`.
        role: String,
        /// What the role is granted on: team, project, or machine.
        #[arg(long, default_value = "team")]
        scope_type: String,
        /// The scope identifier. The default is the team itself.
        #[arg(long)]
        scope_id: Option<String>,
        /// The account the invitation is for. Empty invites by link.
        #[arg(long, default_value = "")]
        email: String,
        /// The lifetime in seconds, between one hour and a fortnight.
        #[arg(long, default_value_t = 24 * 3600)]
        lifetime: i64,
    },
    /// Accept an invitation as the acting account.
    Accept {
        /// The token. Read from standard input by default, so it stays out of
        /// the process list.
        #[arg(long)]
        token_stdin: bool,
        /// The token itself. A token in an argument is in the process list.
        ///
        /// `allow_hyphen_values` is not cosmetic: a token is base64url and one in sixty-four
        /// starts with `-`, which the parser would otherwise read as a flag. The token is
        /// checked by the store, so a value that is not a token is refused there.
        #[arg(long, allow_hyphen_values = true)]
        token: Option<String>,
    },
    /// List a team's invitations. A token is never printed again.
    Invitations {
        /// The team name or slug.
        team: String,
    },
    /// Revoke an invitation that has not been accepted.
    Revoke {
        /// The invitation identifier.
        invitation: String,
    },
}

/// Review actions.
#[derive(Debug, Subcommand)]
pub enum ReviewAction {
    /// Define, or replace, the review process of a project.
    Define {
        /// The project identifier.
        project: String,
        /// How many approvals the process needs.
        #[arg(long, default_value_t = 1)]
        quorum: u32,
        /// A role that must hold at least one approval. Repeat for each role.
        #[arg(long = "role")]
        roles: Vec<String>,
        /// A named step, in order. Repeat for each step.
        #[arg(long = "step")]
        steps: Vec<String>,
        /// Require a holdout check before the review counts.
        #[arg(long)]
        holdout: bool,
        /// Require the reviewer to be on a different model family from the worker.
        #[arg(long)]
        family_separation: bool,
    },
    /// Ask one member to review one job, under one role.
    Assign {
        /// The project identifier.
        project: String,
        /// The job under review.
        job: String,
        /// The member identifier, or the member's account name. Leave it out
        /// with `--auto`.
        member: Option<String>,
        /// The role the assignment is made under.
        #[arg(long, default_value = "reviewer")]
        role: String,
        /// Choose the reviewer instead of naming one: round-robin or
        /// least-loaded.
        #[arg(long)]
        auto: Option<String>,
        /// The model the reviewer would use, for the family check.
        #[arg(long, default_value = "")]
        reviewer_model: String,
        /// When the review is due, as a Unix timestamp.
        #[arg(long)]
        due_at: Option<i64>,
    },
    /// Approve the evidence, or ask for changes.
    Decide {
        /// The assignment identifier.
        assignment: String,
        /// Approve rather than ask for changes.
        #[arg(long)]
        approve: bool,
        /// The hash of the evidence that was read. Required to approve.
        #[arg(long, default_value = "")]
        evidence: String,
    },
    /// Bind a reviewer's credential to the model it spends.
    ///
    /// A review that requires family separation compares the worker's model with the reviewer's,
    /// and the reviewer's model is read from this binding rather than from the request: a caller
    /// that named it would be choosing the name it is compared against.
    Reviewer {
        /// The member identifier.
        #[arg(long)]
        member: String,
        /// The API key the reviewer will review with. It must belong to them.
        #[arg(long)]
        key: String,
        /// The model that key spends for a review.
        #[arg(long)]
        model: String,
        /// Remove the binding instead of making one.
        #[arg(long)]
        remove: bool,
    },
    /// Run the planted-defect holdout and record the verdict.
    ///
    /// A run passes only when every planted case is refused as expected. The row is
    /// kept whatever the verdict: a failed holdout is the most important record there
    /// is.
    Holdout {
        /// The project to record the run against.
        #[arg(long)]
        project: Option<String>,
        /// Ask the reviewer model instead of the policy gate.
        ///
        /// The model is the one the installation's provider answers with, and the run is recorded
        /// as a reviewer run: an approval that requires a holdout can cite either, and the row says
        /// which measurement it was.
        #[arg(long)]
        reviewer: bool,
    },
    /// List the reviews that are past their due time.
    Overdue {
        /// Print one JSON object per assignment, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Move every overdue review up one level and tell somebody.
    ///
    /// The first pass tells the next required role, the second the project owner, and
    /// a review at the owner level leaves the sweep. Running it twice in a row is
    /// safe: a level is reached once.
    Escalate,
    /// Print the review status of one job.
    Status {
        /// The project identifier.
        project: String,
        /// The job under review.
        job: String,
        /// Print one JSON object, for a script.
        #[arg(long)]
        json: bool,
    },
}

/// Machine actions.
#[derive(Debug, Subcommand)]
pub enum MachineAction {
    /// Issue a one-time enrolment token. The token prints once.
    Token {
        /// The lifetime in seconds. The default is one hour.
        #[arg(long, default_value_t = 3600)]
        lifetime: i64,
    },
    /// List the enrolled machines.
    List {
        /// Print one JSON object per machine, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Revoke a machine and remove its secret.
    Revoke {
        /// The machine identifier.
        id: String,
    },
    /// Rotate a machine secret and print the new one, once.
    Rotate {
        /// The machine identifier.
        id: String,
    },
    /// Quarantine a machine: it takes no new job until it is released.
    Quarantine {
        /// The machine identifier.
        id: String,
        /// Why the machine is quarantined.
        #[arg(long)]
        reason: String,
    },
    /// Release a quarantined machine, so it takes jobs again.
    Unquarantine {
        /// The machine identifier.
        id: String,
    },
    /// Revoke machines that enrolled and never connected.
    Prune {
        /// The minimum age in seconds. The default is one day.
        #[arg(long, default_value_t = 86_400)]
        older_than: i64,
    },
    /// Grant, revoke, or list an extra capability for one machine.
    Capability {
        /// The capability action.
        #[command(subcommand)]
        action: MachineCapabilityAction,
    },
}

/// Desktop actions.
#[derive(Debug, Subcommand)]
pub enum DesktopAction {
    /// Open a session on a machine and print its identifier.
    ///
    /// The image comes from the agent's configuration, so the hub does not name
    /// one. The row is written before the machine is asked, so it holds an empty
    /// image and the display given here; when the stream opens, the machine's own
    /// report replaces both. A row that never opened keeps the values recorded
    /// here, and its end says why it never started.
    Open {
        /// The machine identifier.
        machine: String,
        /// The display that the agent claims, as `:N`. The hub does not claim one.
        display: String,
        /// Let the viewer also type. Without it the session is view-only.
        #[arg(long)]
        input: bool,
    },
    /// Close a session and print its identifier and machine.
    Close {
        /// The session identifier.
        session: String,
        /// Why the session ends.
        #[arg(long)]
        reason: String,
    },
    /// List the most recent 20 sessions, newest first.
    List {
        /// Print one JSON object per session, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Issue a short-lived, single-use ticket for a session and print it.
    ///
    /// The ticket is what a browser shows before it may stream the desktop. It
    /// is bound to one session and one account, and it prints once.
    Ticket {
        /// The session identifier.
        session: String,
    },
}

/// Notification actions.
#[derive(Debug, Subcommand)]
pub enum NotifyAction {
    /// Send one notification now.
    ///
    /// The payload is fixed: an event, a severity, one line of summary, a
    /// timestamp, and an optional link. A command line, a path, and output have
    /// no field, because a notification leaves the machine.
    Send {
        /// The event name, for example `job.failed`.
        event: String,
        /// `info`, `warning`, or `critical`.
        #[arg(long, default_value = "info")]
        severity: String,
        /// One line of summary. No control characters.
        #[arg(long)]
        summary: String,
        /// A link a reader can open.
        #[arg(long)]
        link: Option<String>,
        /// Deliver to this URL. Without it the notification is written down.
        #[arg(long)]
        url: Option<String>,
        /// Read the shared secret from standard input.
        #[arg(long)]
        secret_stdin: bool,
        /// Send through this channel instead of `--url`. The channel decides the kind, the
        /// address, and the secret, so `--secret-stdin` is refused with it.
        #[arg(long)]
        channel: Option<String>,
    },
    /// Manage the rules that watch audit actions.
    Rule {
        /// The rule action.
        #[command(subcommand)]
        action: RuleAction,
    },
    /// Manage the channels a rule sends through.
    ///
    /// A channel is where a notification goes and a rule is what to tell somebody. The
    /// kinds this build delivers to are `local`, `desktop`, `webhook`, `slack`, `teams`, and
    /// `email`. `desktop` is a row the window on this machine draws (ADR 0034), so it
    /// announces nothing when no window is running. `push` needs a device, so it is refused
    /// by name.
    Channel {
        /// The channel action.
        #[command(subcommand)]
        action: ChannelAction,
    },
}

/// Notification channel actions.
#[derive(Debug, Subcommand)]
pub enum ChannelAction {
    /// Add a channel.
    Add {
        /// The channel name, with no spaces.
        name: String,
        /// `local`, `desktop`, `webhook`, `slack`, `teams`, or `email`.
        #[arg(long)]
        kind: String,
        /// `local` for the local and desktop kinds, an http(s) URL for the HTTP kinds, or
        /// `smtp://host:port` for email.
        #[arg(long)]
        target: String,
        /// The address an email goes to. Required for `--kind email`.
        #[arg(long)]
        recipient: Option<String>,
        /// The SMTP account name, for a relay that authenticates the sender.
        #[arg(long)]
        username: Option<String>,
        /// Read the secret from standard input. A webhook channel needs one; Slack and
        /// Teams carry their secret in the URL and do not.
        #[arg(long)]
        secret_stdin: bool,
    },
    /// List the channels, with the target masked.
    List,
    /// Stop a channel from delivering, keeping it.
    Disable {
        /// The channel name.
        name: String,
    },
    /// Let a channel deliver again.
    Enable {
        /// The channel name.
        name: String,
    },
    /// Remove a channel. A rule that named it keeps the rule.
    Remove {
        /// The channel name.
        name: String,
    },
}

/// Notification rule actions.
// The `Add` variant carries eleven fields because a rule is eleven decisions, and it is
// parsed once at startup and dropped. Boxing it would move the box into every call site to
// save stack on a value that lives for microseconds.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Subcommand)]
pub enum RuleAction {
    /// Add a rule.
    Add {
        /// The rule name.
        name: String,
        /// The audit action to watch, or a prefix that ends with `.*`.
        #[arg(long)]
        action: String,
        /// A `path=value` filter over the audit detail, for example
        /// `status=failed`.
        #[arg(long)]
        filter: Option<String>,
        /// `info`, `warning`, or `critical`.
        #[arg(long, default_value = "warning")]
        severity: String,
        /// `local`, or an http(s) URL.
        #[arg(long, default_value = "local")]
        target: String,
        /// Read the webhook secret from standard input. Required for a URL.
        #[arg(long)]
        secret_stdin: bool,
        /// Seconds between two sends of this rule.
        #[arg(long, default_value_t = 60)]
        cooldown: i64,
        /// Quiet hours as `HH:MM-HH:MM`. A notification that matches is held and
        /// leaves as one digest when the window closes.
        #[arg(long)]
        quiet: Option<String>,
        /// The IANA zone the quiet hours are in. Default `UTC`.
        #[arg(long, default_value = "UTC")]
        timezone: String,
        /// Send one digest a day at `HH:MM` in the rule's zone, instead of when a
        /// quiet window closes.
        #[arg(long)]
        digest: Option<String>,
        /// Send through this channel instead of `--target`. The channel decides the kind,
        /// the address, and the secret.
        #[arg(long)]
        channel: Option<String>,
    },
    /// List the rules.
    List,
    /// Stop a rule from sending, keeping it.
    Disable {
        /// The rule name.
        name: String,
    },
    /// Let a rule send again.
    Enable {
        /// The rule name.
        name: String,
    },
    /// Remove a rule.
    Remove {
        /// The rule name.
        name: String,
    },
    /// Send what a rule held during quiet hours, now.
    Flush {
        /// The rule name.
        name: String,
    },
}

/// Approval key actions.
#[derive(Debug, Subcommand)]
pub enum ApprovalKeyAction {
    /// List the keys, newest first.
    List,
    /// Stop a key from signing a new grant, keeping it for verification.
    Retire {
        /// The key identifier.
        id: String,
    },
}

/// Machine capability actions.
#[derive(Debug, Subcommand)]
pub enum MachineCapabilityAction {
    /// Grant one extra capability to a machine.
    Grant {
        /// The machine identifier.
        id: String,
        /// The capability name, for example `proc.pty`.
        name: String,
    },
    /// Revoke one extra capability from a machine.
    Revoke {
        /// The machine identifier.
        id: String,
        /// The capability name, for example `proc.pty`.
        name: String,
    },
    /// List the extra capabilities of a machine.
    List {
        /// The machine identifier.
        id: String,
    },
}

/// Model actions.
#[derive(Debug, Subcommand)]
pub enum ModelAction {
    /// Model family actions.
    Family {
        /// The family action.
        #[command(subcommand)]
        action: ModelFamilyAction,
    },
}

/// Model family actions.
#[derive(Debug, Subcommand)]
pub enum ModelFamilyAction {
    /// Record the family of one model as an owner override.
    Set {
        /// The model name.
        #[arg(long)]
        model: String,
        /// The family name, for example `alpha`.
        #[arg(long)]
        family: String,
    },
    /// Show the family of one model. A model with no row shows `unknown`.
    Show {
        /// The model name.
        #[arg(long)]
        model: String,
    },
    /// List every model family row.
    List,
}

/// Certificate authority actions.
#[derive(Debug, Subcommand)]
pub enum PkiAction {
    /// Print the authority certificate and the certificate state of each machine.
    Show,
    /// Issue a certificate for one machine and write it to files.
    ///
    /// The certificate and the key get mode 0600. The key is never printed.
    Issue {
        /// The machine identifier.
        #[arg(long)]
        machine: String,
        /// The subject alternative name of the certificate.
        #[arg(long)]
        san: String,
        /// The directory for the certificate and key files.
        #[arg(long, default_value = ".")]
        out: PathBuf,
    },
    /// Renew the certificate of one machine and write it to files.
    ///
    /// The machine must have a certificate, and it must not be revoked.
    Renew {
        /// The machine identifier.
        #[arg(long)]
        machine: String,
        /// The subject alternative name of the certificate.
        #[arg(long)]
        san: String,
        /// The directory for the certificate and key files.
        #[arg(long, default_value = ".")]
        out: PathBuf,
    },
}

/// Master key actions.
#[derive(Debug, Subcommand)]
pub enum KeyAction {
    /// Show the unlock method, the envelopes, and the recovery state.
    Status,
    /// Restore the master key from the offline recovery key, read from stdin.
    Recover {
        /// Replace an existing master key file. Use this only when the file is lost.
        #[arg(long)]
        replace: bool,
    },
    /// Print a single-use challenge for the browser.
    Challenge {
        /// The ceremony: enrol or unlock.
        #[arg(long, default_value = "unlock")]
        purpose: String,
        /// The lifetime in seconds.
        #[arg(long, default_value_t = 120)]
        ttl: i64,
    },
    /// Store a passkey credential and seal the master key with it.
    PasskeyEnrol {
        /// A JSON file that holds the credential and the PRF output.
        #[arg(long)]
        json: PathBuf,
    },
    /// Seal the master key to this machine's TPM.
    TpmEnrol {
        /// A label for the UI.
        #[arg(long, default_value = "this machine")]
        label: String,
    },
    /// Restore the master key from this machine's TPM.
    TpmUnlock {
        /// Replace an existing master key file.
        #[arg(long)]
        replace: bool,
    },
    /// Copy the master key into this machine's credential store.
    KeystoreStore {
        /// The entry name. It must be unique per install on this machine.
        #[arg(long, default_value = "master-key")]
        entry: String,
    },
    /// Restore the master key from this machine's credential store.
    KeystoreUnlock {
        /// Replace an existing master key file.
        #[arg(long)]
        replace: bool,
    },
    /// Unlock the master key with a passkey assertion.
    PasskeyUnlock {
        /// A JSON file that holds the assertion.
        #[arg(long)]
        json: PathBuf,
        /// The challenge that the browser signed.
        #[arg(long)]
        challenge: String,
    },
}

/// Account actions: which mail and calendar accounts a project maps.
#[derive(Clone, Debug, Subcommand)]
pub enum ProjectAccountAction {
    /// Map one account to a project.
    Add {
        /// The project name.
        #[arg(long)]
        project: String,
        /// The account's kind: mail or calendar.
        #[arg(long, default_value = "mail")]
        kind: String,
        /// The account's name, such as a mail address.
        #[arg(long = "name")]
        account: String,
        /// A label, so a person can tell two accounts apart.
        #[arg(long, default_value = "")]
        label: String,
        /// A reference to a secret another table holds. Empty unless one is needed.
        #[arg(long = "secret-ref", default_value = "")]
        secret_ref: String,
    },
    /// List the accounts the projects map.
    List {
        /// Only this project.
        #[arg(long)]
        project: Option<String>,
    },
    /// Remove one mapping.
    Remove {
        /// The project name.
        #[arg(long)]
        project: String,
        /// The account's kind: mail or calendar.
        #[arg(long, default_value = "mail")]
        kind: String,
        /// The account's name.
        #[arg(long = "name")]
        account: String,
    },
}

/// Project actions.
#[derive(Debug, Subcommand)]
pub enum ProjectAction {
    /// Add a project and print its identifier.
    Add {
        /// The unique name, which is what `X-Project` carries.
        name: String,
    },
    /// List the projects, with what each one names and may spend.
    List,
    /// Set a project's repository and daily budget, or clear a field by leaving it out.
    Set {
        /// The project name.
        name: String,
        /// Where the work lives, as an `http(s)` URL.
        #[arg(long)]
        repository: Option<String>,
        /// The calls the project may make in one UTC day.
        #[arg(long)]
        calls_per_day: Option<i64>,
        /// The tokens the project may spend in one UTC day.
        #[arg(long)]
        tokens_per_day: Option<i64>,
        /// A task category the project declares. Repeat for each; leaving it out clears the claim.
        #[arg(long = "category")]
        categories: Vec<String>,
    },
    /// Ask whether a category fits a project, and remember a person's answer.
    Fit {
        /// The fit action.
        #[command(subcommand)]
        action: ProjectFitAction,
    },
    /// Map, list, or remove a mail or calendar account a project may use.
    Account {
        /// The account action.
        #[command(subcommand)]
        action: ProjectAccountAction,
    },
    /// Show one project: its repository, its budget, and today's spend.
    Show {
        /// The project name.
        name: String,
    },
    /// Share a project with a team. A shared project is the only kind that can
    /// carry a review process.
    Share {
        /// The project name.
        name: String,
        /// The team name or slug.
        #[arg(long)]
        team: String,
    },
    /// Set whether a shared project's name is visible to its team and its peers.
    ///
    /// A project is `private` when it is shared: the team can attach a review process and
    /// cannot see it. `team` makes the name readable by the team, and by a paired peer hub,
    /// which is what §7.45.10 calls a low-sensitivity artifact. Nothing else about the project
    /// becomes visible either way.
    Visibility {
        /// The project name.
        name: String,
        /// `team` or `private`.
        level: String,
    },
    /// Bind an API key to a project, or clear the binding with `--clear`.
    Bind {
        /// The key identifier.
        key: String,
        /// The project name.
        #[arg(long)]
        project: Option<String>,
        /// Remove the binding.
        #[arg(long)]
        clear: bool,
    },
}

/// API key actions.
#[derive(Debug, Subcommand)]
pub enum ApiKeyAction {
    /// Issue a key for an account and print the token once.
    ///
    /// The token prints once and the hub keeps no copy of it.
    New {
        /// A label, so a user can tell two keys apart.
        #[arg(long)]
        label: String,
        /// Give the key the admin role, so it may read `/admin/*` for the interface.
        #[arg(long)]
        admin: bool,
        /// The account the key spends for. Defaults to the account this command acts as
        /// (`--as`), which is the owner.
        #[arg(long)]
        user: Option<String>,
    },
    /// List the keys. The list never holds a token.
    List,
    /// Limit what a key may ask for. A list that is not given clears that limit.
    Scope {
        /// The key identifier from `apikey list`.
        id: String,
        /// A model the key may ask for. Repeat for each.
        #[arg(long = "model")]
        model: Vec<String>,
        /// A machine the key may target. Repeat for each.
        #[arg(long = "machine")]
        machine: Vec<String>,
    },
    /// Revoke one key.
    Revoke {
        /// The key identifier from `apikey list`.
        id: String,
    },
}

/// Policy actions.
#[derive(Debug, Subcommand)]
pub enum PolicyAction {
    /// Replay the last actions against a proposed bundle. Changes nothing.
    WhatIf {
        /// How many of the most recent actions to read.
        #[arg(long, default_value_t = 100)]
        limit: i64,
        /// A bundle in JSON, the shape of `bundles/policy/default-1.1.0.json`.
        /// Without it the bundle in force is replayed against itself.
        #[arg(long)]
        policy: Option<PathBuf>,
        /// Read the actions of one machine only.
        #[arg(long)]
        machine: Option<String>,
        /// Print the report as JSON, for a script.
        #[arg(long)]
        json: bool,
    },
}

/// The artefact subcommands.
#[derive(Debug, Subcommand)]
pub enum ArtefactAction {
    /// Verify a file signature and record the file.
    Verify {
        /// The file to verify.
        #[arg(long)]
        path: PathBuf,
        /// The detached Ed25519 signature, in a hex file.
        #[arg(long)]
        signature: PathBuf,
        /// The Ed25519 public key, in a hex file.
        #[arg(long)]
        public_key: PathBuf,
    },
    /// List the verified artefacts.
    List,
    /// Remove the record of one file.
    Forget {
        /// The file to forget.
        #[arg(long)]
        path: PathBuf,
    },
}

/// Standing rule actions.
///
/// A rule is a record, not a policy: `add` writes one, `enable` and `disable` change whether the
/// gate reads it, and `remove` deletes it. There is no `allow` action and no verdict option,
/// because a standing rule can only ever refuse (§7.15, `docs/operations/rules.md`).
#[derive(Debug, Subcommand)]
pub enum StandingRuleAction {
    /// Add one rule.
    ///
    /// `pattern` is a glob over the tool name (`connector_write`, `run_host`, `*`); `condition` is
    /// a glob over the action as the permission card draws it, and an empty one matches every
    /// action of that tool. Both use `*` as their only wildcard.
    Add {
        /// The name, which is how a refusal names the rule; unique in the installation.
        #[arg(long)]
        name: String,
        /// `installation`, `squad`, or `bot`.
        #[arg(long, default_value = "installation")]
        scope: String,
        /// The squad or bot identifier, and absent for an installation rule.
        #[arg(long)]
        scope_id: Option<String>,
        /// A glob over the tool name.
        #[arg(long)]
        pattern: String,
        /// A glob over the action, or absent for every action of that tool.
        #[arg(long, default_value = "")]
        condition: String,
    },
    /// List every rule, narrowest scope first.
    List,
    /// Make a rule apply again.
    Enable {
        /// The rule's name.
        #[arg(long)]
        name: String,
    },
    /// Stop a rule applying without deleting it.
    Disable {
        /// The rule's name.
        #[arg(long)]
        name: String,
    },
    /// Delete a rule.
    Remove {
        /// The rule's name.
        #[arg(long)]
        name: String,
    },
}

/// Domain pack actions.
///
/// The three verbs are kept apart on purpose. `install` writes a **proposal**, `approve` is the act
/// of a named person, and `enable` is the third. There is no action that installs and approves in
/// one step, because a pack that took effect by being installed would be a configuration nobody
/// agreed to (§7.19, `docs/operations/packs.md`).
#[derive(Debug, Subcommand)]
pub enum PackAction {
    /// List every installed pack, and the packs this build ships.
    List,
    /// Install a pack as a proposal, from this binary or from a signed file.
    Install {
        /// The built-in pack to install. The one this build ships is `generic`.
        #[arg(
            long = "built-in",
            conflicts_with = "file",
            required_unless_present = "file"
        )]
        builtin: Option<String>,
        /// A signed pack document.
        #[arg(long, conflicts_with = "builtin", required_unless_present = "builtin")]
        file: Option<PathBuf>,
        /// A public key to trust the pack from, in hex. Repeat to trust more than one.
        ///
        /// The pack's `key_id` has to be the identifier this key derives, which is the same naming
        /// rule `aerie-hub key` uses, so a key id means one thing in this product.
        #[arg(long = "key")]
        keys: Vec<String>,
        /// The content hash the pack is expected to have, in hex.
        ///
        /// Optional, because the signature already covers the document. When it is given, a
        /// different hash is refused: the document is not the one that was pinned.
        #[arg(long)]
        sha256: Option<String>,
    },
    /// Approve an installed pack. This is the person's act, and nothing runs before it.
    Approve {
        /// The row id the install printed.
        id: String,
    },
    /// Turn an approved pack on, so its templates are the ones a task resolves.
    Enable {
        /// The row id the install printed.
        id: String,
    },
    /// Turn a pack off without removing it.
    Disable {
        /// The row id the install printed.
        id: String,
    },
    /// Remove an installed pack and the templates it supplied.
    Remove {
        /// The row id the install printed.
        id: String,
    },
}

/// Task actions.
#[derive(Debug, Subcommand)]
pub enum TaskAction {
    /// Add one task and print its identifier.
    ///
    /// A task without a command cannot be dispatched, so give the command that
    /// the task runs. The payload is the same `{machine, argv}` object that
    /// `task dispatch` reads.
    Add {
        /// The task title.
        title: String,
        /// The parent task identifier.
        #[arg(long)]
        parent: Option<String>,
        /// The machine that runs this task. Without it, dispatch takes the
        /// first active machine.
        #[arg(long)]
        machine: Option<String>,
        /// The working directory on the machine. It must be absolute, because a
        /// relative one resolves against the agent's own directory.
        #[arg(long)]
        cwd: Option<String>,
        /// Run the job in a container. Give an image, or no value for the
        /// machine's default image. The agent decides whether it may.
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        container: Option<String>,
        /// The command and its arguments. No shell is involved.
        #[arg(trailing_var_arg = true)]
        argv: Vec<String>,
    },
    /// List tasks, oldest first.
    List {
        /// Show only the children of this task.
        #[arg(long)]
        parent: Option<String>,
        /// Show only tasks in this state.
        #[arg(long)]
        state: Option<String>,
        /// Print one JSON object per task, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Show one task.
    Show {
        /// The task identifier.
        id: String,
        /// Print the task as JSON, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Cancel one task and every descendant that has not ended.
    Cancel {
        /// The task identifier.
        id: String,
    },
    /// Dispatch one pending task to a machine.
    Dispatch {
        /// The task identifier.
        id: String,
    },
    /// Collect the result of one dispatched task.
    Collect {
        /// The task identifier.
        id: String,
    },
    /// Dispatch every pending child of one task that is done.
    Release {
        /// The parent task identifier.
        parent: String,
    },
    /// Compare every task state with the audit chain and revert an impossible one.
    Reconcile,
    /// Narrow one task to the mapped accounts it may use. Empty clears the scope.
    AccountScope {
        /// The task identifier.
        task: String,
        /// A mapped account as `kind:account`, such as `mail:work@example.test`. Repeat it; omit
        /// all to allow every account the project maps.
        #[arg(long = "account")]
        account: Vec<String>,
    },
}

/// Plugin actions.
#[derive(Debug, Subcommand)]
pub enum PluginAction {
    /// Verify one signed manifest and install it.
    Install {
        /// The manifest file.
        #[arg(long)]
        manifest: std::path::PathBuf,
        /// The signing key, in hex. It is not stored.
        #[arg(long)]
        key: String,
        /// The publisher of this key is known to the host, so a good signature
        /// makes the plugin verified instead of unverified.
        #[arg(long)]
        known_publisher: bool,
    },
    /// List the installed plugins.
    List,
    /// Show one plugin and its permissions.
    Show {
        /// The plugin row identifier.
        #[arg(long)]
        id: String,
    },
    /// Start one plugin, list its tools, and store them.
    Handshake {
        /// The plugin row identifier.
        #[arg(long)]
        id: String,
    },
    /// Show the tools of every installed plugin.
    Tools,
    /// Move one plugin to `quarantined`, so its tools leave the tool list.
    Quarantine {
        /// The plugin row identifier.
        #[arg(long)]
        id: String,
    },
    /// Move one quarantined plugin back to `installed`.
    Restore {
        /// The plugin row identifier.
        #[arg(long)]
        id: String,
    },
    /// Move one plugin to `uninstalled`, so its tools leave the tool list.
    Uninstall {
        /// The plugin row identifier.
        #[arg(long)]
        id: String,
    },
}

/// Outbound mail actions.
#[derive(Debug, Subcommand)]
pub enum MailAction {
    /// Create a draft and print its identifier and review.
    ///
    /// The body comes from a file, so the body never appears in an argument
    /// list or in the process list.
    Draft {
        /// The account that would send the message.
        #[arg(long)]
        account: String,
        /// A recipient address. Repeat for each recipient.
        #[arg(long = "to", value_name = "ADDR", required = true)]
        to: Vec<String>,
        /// The subject line.
        #[arg(long)]
        subject: String,
        /// The file that holds the body.
        #[arg(long = "body-file", value_name = "FILE")]
        body_file: PathBuf,
        /// An attachment as `NAME=SHA256`. Repeat for each attachment.
        #[arg(long = "attach", value_name = "NAME=SHA256")]
        attach: Vec<String>,
    },
    /// Show the review fields of one message.
    Show {
        /// The message identifier.
        #[arg(long)]
        id: String,
    },
    /// Confirm one draft. The confirmation covers this exact draft.
    Confirm {
        /// The message identifier.
        #[arg(long)]
        id: String,
    },
    /// Send one confirmed message and print its receipt.
    ///
    /// Without `--submit` the command records the send and prints
    /// `not_transmitted`, because nothing left the host. With `--submit` the
    /// message is transmitted first and the local record is written only after
    /// the server accepts it, so a send that says `sent` means the server took
    /// the message and nothing more. A failed submission marks the message
    /// `refused` with the reason and exits with code 1, and no `sent` row is
    /// written for it at any point.
    Send {
        /// The message identifier.
        #[arg(long)]
        id: String,
        /// The identifier that the remote side gave the message. With
        /// `--submit` this value is a placeholder until the server answers.
        #[arg(long = "remote-id", value_name = "ID")]
        remote_id: String,
        /// Send again when the same recipients, subject, and body hash were sent
        /// in the last 24 hours.
        #[arg(long)]
        duplicate_override: bool,
        /// The SMTP target as `host:port`. A remote host uses TLS, a loopback
        /// host uses plaintext, and `smtp://` asks for plaintext. Loopback
        /// plaintext is the only plaintext that the transport accepts.
        #[arg(long = "submit", value_name = "HOST:PORT", requires = "message_file")]
        submit: Option<String>,
        /// The user name for `AUTH PLAIN`. The secret comes from the
        /// `AERIE_SMTP_SECRET` environment variable and is never an argument.
        #[arg(long = "submit-user", value_name = "NAME", requires = "submit")]
        submit_user: Option<String>,
        /// The file that holds the full RFC 5322 message: the headers from the
        /// caller and the body that the confirmation covers.
        #[arg(long = "message-file", value_name = "FILE", requires = "submit")]
        message_file: Option<PathBuf>,
        /// The envelope sender. The default is the account of the stored
        /// message.
        #[arg(long = "from", value_name = "ADDR", requires = "submit")]
        from: Option<String>,
    },
    /// List messages, oldest first.
    List {
        /// Show only this state.
        #[arg(long)]
        state: Option<MailState>,
    },
    /// Read one message from a mailbox.
    ///
    /// This is a read and not a stored message. The command stores nothing and
    /// changes no record. It prints the sender, the subject, the body hash,
    /// the character count, the attachment count, and each label. The body
    /// goes to standard output only with `--body`, and the caller must treat
    /// it as data.
    Read {
        /// The IMAP target as `host:port`. A remote host uses TLS, a loopback
        /// host uses plaintext, and `imap://` asks for plaintext. A plaintext
        /// remote target is refused.
        #[arg(long, value_name = "HOST:PORT")]
        target: String,
        /// The mailbox name.
        #[arg(long, value_name = "NAME")]
        mailbox: String,
        /// The message uid, as a search returns it.
        #[arg(long)]
        uid: u32,
        /// The user name for `LOGIN`. The secret comes from the
        /// `AERIE_IMAP_SECRET` environment variable and is never an argument.
        /// Without a user name the read continues unauthenticated, and the
        /// server decides.
        #[arg(long = "submit-user", value_name = "NAME")]
        submit_user: Option<String>,
        /// Print the body to standard output.
        #[arg(long)]
        body: bool,
    },
}

/// An outbound message state, for the command line.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum MailState {
    /// The message is a draft and nothing was sent.
    Draft,
    /// A confirmation covers the exact draft.
    Confirmed,
    /// The message was sent and its receipt exists.
    Sent,
    /// A policy gate refused the message.
    Refused,
}

impl MailState {
    /// Returns the store state that this value names.
    fn to_store(self) -> aerie_store::mail::State {
        match self {
            Self::Draft => aerie_store::mail::State::Draft,
            Self::Confirmed => aerie_store::mail::State::Confirmed,
            Self::Sent => aerie_store::mail::State::Sent,
            Self::Refused => aerie_store::mail::State::Refused,
        }
    }
}

/// Calendar actions.
#[derive(Debug, Subcommand)]
pub enum CalendarAction {
    /// Store one event and print its identifier.
    Add {
        /// The calendar that owns the event.
        #[arg(long)]
        calendar: String,
        /// The short title.
        #[arg(long)]
        title: String,
        /// The start, in Unix seconds.
        #[arg(long)]
        start: i64,
        /// The end, in Unix seconds.
        #[arg(long)]
        end: i64,
        /// The zone label that the event is shown in.
        #[arg(long)]
        zone: String,
        /// An attendee address. Repeat for each attendee.
        #[arg(long = "attendee", value_name = "ADDR")]
        attendee: Vec<String>,
        /// Store the event also when it clashes with an event or a live hold.
        #[arg(long)]
        allow_overlap: bool,
    },
    /// List the events of one calendar, earliest first.
    List {
        /// The calendar to read.
        #[arg(long)]
        calendar: String,
    },
    /// Refuse or accept a slot in one calendar.
    Check {
        /// The calendar to read.
        #[arg(long)]
        calendar: String,
        /// The start, in Unix seconds.
        #[arg(long)]
        start: i64,
        /// The end, in Unix seconds.
        #[arg(long)]
        end: i64,
    },
    /// Propose up to three free slots in the working hours.
    Propose {
        /// The calendar to read.
        #[arg(long)]
        calendar: String,
        /// Midnight of the day to search, in Unix seconds. The working window
        /// is measured from this instant, so it has to be midnight in the zone
        /// that `--zone` names.
        #[arg(long)]
        day_start: i64,
        /// The end of the day, in Unix seconds.
        #[arg(long)]
        day_end: i64,
        /// The slot length, in minutes.
        #[arg(long)]
        duration_minutes: i64,
        /// The zone label that the slots are shown in.
        #[arg(long)]
        zone: String,
        /// The seconds that must stay free between two events.
        #[arg(long)]
        buffer_seconds: Option<i64>,
    },
    /// Take a short hold on one slot of a proposal.
    Hold {
        /// The proposal identifier.
        #[arg(long)]
        proposal: String,
        /// The slot index in the proposal, from zero.
        #[arg(long)]
        slot: usize,
        /// Why the hold exists.
        #[arg(long)]
        reason: String,
    },
    /// List the holds that still block a slot in one calendar.
    Holds {
        /// The calendar to read.
        #[arg(long)]
        calendar: String,
    },
    /// Release every hold whose time has passed.
    Expire,
    /// Read one collection over CalDAV and import its events.
    ///
    /// The command sends one `REPORT`, parses every `VCALENDAR`, and stores
    /// each event through `calendar::add_event` with `created_by` `caldav`.
    /// It skips an event that the calendar already holds. A conflict does not
    /// refuse the import, because a calendar from a server is a fact.
    Sync {
        /// The target as `host:port` or `https://host:port`. A remote host
        /// uses TLS with the public roots. A plaintext target is accepted only
        /// on loopback.
        #[arg(long, value_name = "URL")]
        target: String,
        /// The collection path on the server, from the first slash.
        #[arg(long, value_name = "PATH")]
        path: String,
        /// The user name for Basic authentication. The secret comes from the
        /// `AERIE_CALDAV_SECRET` environment variable and is never an
        /// argument.
        #[arg(long, value_name = "NAME")]
        user: Option<String>,
        /// The calendar that receives the events.
        #[arg(long, value_name = "NAME", default_value = "default")]
        calendar: String,
    },
}

/// Reservation actions.
///
/// A reservation starts from a live calendar hold. The person opens a desktop
/// session on the vendor page, links it with `session`, and marks the checkout
/// complete with `confirm`. The hub records the assertion; it cannot see a
/// payment and never stores card data.
#[derive(Debug, Subcommand)]
pub enum ReservationAction {
    /// Open a reservation from a live hold and print its identifier.
    Open {
        /// The live hold that the slot came from.
        #[arg(long)]
        hold: String,
        /// The vendor.
        #[arg(long)]
        merchant: String,
        /// The item or service, for example "One seat, 08:10".
        #[arg(long)]
        item: String,
        /// The quoted total, in minor units of the currency.
        #[arg(long)]
        total_minor: i64,
        /// The currency, as three uppercase letters.
        #[arg(long)]
        currency: String,
        /// The vendor page that the person opens in the desktop.
        #[arg(long, value_name = "URL")]
        url: String,
    },
    /// Link the desktop session that the person used.
    Session {
        /// The reservation identifier.
        #[arg(long)]
        reservation: String,
        /// The desktop session identifier from `desktop open`.
        #[arg(long)]
        session: String,
    },
    /// Record that the person completed the checkout.
    ///
    /// The hub cannot see a payment, so the row says that a named account said
    /// the purchase finished. It is not a receipt.
    Confirm {
        /// The reservation identifier.
        #[arg(long)]
        reservation: String,
        /// The vendor reference that the person typed, when one is shown.
        #[arg(long, default_value = "")]
        reference: String,
    },
    /// Cancel a reservation and release its hold.
    Cancel {
        /// The reservation identifier.
        #[arg(long)]
        reservation: String,
        /// Why the reservation is cancelled.
        #[arg(long)]
        reason: String,
    },
    /// Print one reservation and the desktop sessions linked to it.
    Show {
        /// The reservation identifier.
        #[arg(long)]
        reservation: String,
    },
    /// List the reservations, newest first.
    List {
        /// Only this state: held, checkout, confirmed, expired, or cancelled.
        #[arg(long)]
        state: Option<String>,
        /// The most rows to print.
        #[arg(long, default_value_t = 20)]
        limit: i64,
    },
    /// Expire every open reservation whose hold has passed.
    ///
    /// The deadline belongs to the hold. This command reads it and adds no
    /// timer of its own.
    Expire,
}

/// Acceptance criteria actions.
#[derive(Debug, Subcommand)]
pub enum CriteriaAction {
    /// Add one criterion to a project and print its identifier.
    Add {
        /// The criterion identifier, for example `AC-LOBBY-007`.
        id: String,
        /// The project that owns the criterion.
        #[arg(long)]
        project: String,
        /// The short, testable statement.
        #[arg(long)]
        text: String,
        /// The case that must pass.
        #[arg(long)]
        positive_case: String,
        /// The case that must fail.
        #[arg(long)]
        negative_case: String,
    },
    /// List the criteria of a project, in identifier order.
    List {
        /// The project that owns the criteria.
        #[arg(long)]
        project: String,
        /// Print one JSON object per criterion, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Sign the current criteria set of a project and print its hash.
    Sign {
        /// The project that owns the criteria.
        #[arg(long)]
        project: String,
    },
    /// Show the signed criteria set of a project.
    Show {
        /// The project that owns the criteria.
        #[arg(long)]
        project: String,
    },
    /// Report a missing criterion, and decide the reports of a bot.
    Gap {
        /// The gap action.
        #[command(subcommand)]
        action: CriteriaGapAction,
    },
}

/// Criteria gap actions.
#[derive(Debug, Subcommand)]
pub enum CriteriaGapAction {
    /// File a proposal for a missing criterion and print the proposal identifier.
    Propose {
        /// The project that the criterion belongs to.
        #[arg(long)]
        project: String,
        /// The identifier that the proposed criterion would have.
        #[arg(long)]
        id: String,
        /// The proposed statement.
        #[arg(long)]
        text: String,
        /// The case that must pass.
        #[arg(long)]
        positive_case: String,
        /// The case that must fail.
        #[arg(long)]
        negative_case: String,
        /// Why the criterion is missing.
        #[arg(long)]
        reason: String,
        /// The bot or tool that files the proposal.
        #[arg(long)]
        reporter: String,
    },
    /// List the open proposals of a project.
    List {
        /// The project that owns the proposals.
        #[arg(long)]
        project: String,
    },
    /// Accept one open proposal and copy it into the criteria set.
    Accept {
        /// The proposal identifier.
        #[arg(long)]
        id: String,
    },
    /// Reject one open proposal. No criterion is written.
    Reject {
        /// The proposal identifier.
        #[arg(long)]
        id: String,
    },
}

/// Deterministic workflow actions.
#[derive(Debug, Subcommand)]
pub enum WorkflowAction {
    /// Load a definition and print its states and default target.
    Check {
        /// The definition file, in JSON form.
        #[arg(long)]
        definition: PathBuf,
    },
    /// Create an instance in the initial state of its definition.
    Create {
        /// The project that owns the instance.
        #[arg(long)]
        project: String,
        /// The definition file, in JSON form.
        #[arg(long)]
        definition: PathBuf,
    },
    /// Apply one event to one instance.
    Advance {
        /// The workflow instance identifier.
        #[arg(long)]
        id: String,
        /// The activity number. A repeat of a number returns the recorded outcome.
        #[arg(long)]
        transition: i64,
        /// The event name.
        #[arg(long)]
        event: String,
        /// The role that acts.
        #[arg(long)]
        actor: String,
        /// Read the facts from this JSON file instead of the fact flags.
        #[arg(long)]
        facts: Option<PathBuf>,
        /// The CI result, for example `success` or `failure`.
        #[arg(long)]
        ci_state: Option<String>,
        /// The commit that the CI run tested.
        #[arg(long)]
        ci_commit: Option<String>,
        /// The commit that the branch head points to.
        #[arg(long)]
        head_commit: Option<String>,
        /// The author of the checks signed the run.
        #[arg(long)]
        checks_signed_by_author: bool,
        /// A verified evidence bundle hash is present.
        #[arg(long)]
        evidence_hash_present: bool,
        /// The time in the current state, in minutes.
        #[arg(long, default_value_t = 0)]
        dwell_minutes: u64,
        /// The dwell limit that counts as a breach, in minutes.
        #[arg(long, default_value_t = 0)]
        dwell_limit_minutes: u64,
    },
    /// Print the journal of one instance, oldest first.
    Events {
        /// The workflow instance identifier.
        #[arg(long)]
        id: String,
    },
}

/// Hash-verified evidence actions.
#[derive(Debug, Subcommand)]
pub enum EvidenceAction {
    /// Verify one bundle, store it, and print its state.
    Receive {
        /// The bundle file, in JSON form.
        #[arg(long)]
        file: PathBuf,
        /// The hash that CI posted as a commit status, in hex.
        ///
        /// Give this or `--from-status`: the hash has to come from somewhere, and the two are
        /// different claims. This one is the caller's word; the other is the Git host's record.
        #[arg(
            long,
            required_unless_present = "from_status",
            conflicts_with = "from_status"
        )]
        manifest_hash: Option<String>,
        /// Read the hash from the commit status of the bundle's own commit, using this source.
        #[arg(long)]
        from_status: Option<String>,
        /// Where the bundle came from, for example `ci`.
        #[arg(long, default_value = "ci")]
        source: String,
    },
    /// Manage the commit status a hash is read from.
    Status {
        /// What to do with the sources.
        #[command(subcommand)]
        action: StatusAction,
    },
    /// Show one bundle and, when it is verified, its metrics.
    Show {
        /// The evidence bundle identifier.
        #[arg(long)]
        id: String,
    },
    /// List the bundles of one commit, oldest first.
    List {
        /// The commit SHA.
        #[arg(long)]
        commit: String,
    },
}

/// Commit status source actions.
#[derive(Debug, Subcommand)]
pub enum StatusAction {
    /// Add a source. The token is read from standard input and sealed.
    Add {
        /// The name a command uses to name this source.
        #[arg(long)]
        name: String,
        /// The Git host's API name. Defaults to `api.github.com`.
        #[arg(long, default_value = crate::git_host::GITHUB_HOST)]
        host: String,
        /// The repository owner or organisation.
        #[arg(long)]
        owner: String,
        /// The repository name.
        #[arg(long)]
        repo: String,
        /// The commit status context that carries the bundle hash.
        #[arg(long, default_value = "aerie/bundle")]
        context: String,
        /// Read the token from standard input instead of the command line.
        #[arg(long)]
        token_stdin: bool,
    },
    /// Print the sources. A token is never printed.
    List,
    /// Remove one source.
    Remove {
        /// The source name.
        #[arg(long)]
        name: String,
    },
}

/// Unknown-failure lane actions.
#[derive(Debug, Subcommand)]
pub enum UnclassifiedAction {
    /// Record a case at the `frozen` stage and hold the machine it names.
    Enter {
        /// The project that owns the case.
        #[arg(long)]
        project: String,
        /// What stopped: a task identifier, a workflow identifier, or a note.
        #[arg(long)]
        subject: String,
        /// The machine that runs the stopped work. A case without a machine
        /// holds nothing, so unrelated machines keep working.
        #[arg(long)]
        machine: Option<String>,
        /// Why the case entered the lane.
        #[arg(long, value_enum)]
        reason: UnclassifiedReason,
        /// A short note of what stopped. It never goes into an audit row.
        #[arg(long)]
        detail: String,
    },
    /// Show one case.
    Show {
        /// The case identifier.
        #[arg(long)]
        id: String,
    },
    /// List every case, oldest first.
    List,
    /// Record the bundle hash and move the case to `snapshotted`.
    Snapshot {
        /// The case identifier.
        #[arg(long)]
        id: String,
        /// The hash of the snapshot bundle, in hex.
        #[arg(long)]
        bundle_hash: String,
    },
    /// Record the triage proposal and move the case to `triaged`.
    Triage {
        /// The case identifier.
        #[arg(long)]
        id: String,
        /// The cause that triage proposes.
        #[arg(long)]
        cause: String,
        /// The remedy that triage proposes.
        #[arg(long)]
        remedy: String,
        /// The model family that triage used.
        #[arg(long)]
        family: String,
        /// The model that runs the triage.
        #[arg(long)]
        model: String,
        /// The model that produced the bundle under triage.
        #[arg(long)]
        worker_model: String,
    },
    /// Add the failure type to the catalog and move the case to `promoted`.
    Promote {
        /// The case identifier.
        #[arg(long)]
        id: String,
        /// The catalog code of the new failure type.
        #[arg(long)]
        code: String,
        /// The short postmortem.
        #[arg(long)]
        postmortem: String,
        /// The recovery path.
        #[arg(long)]
        recovery: String,
        /// The detector that catches the failure next time.
        #[arg(long)]
        detector: String,
    },
}

/// Retrospective actions.
#[derive(Debug, Subcommand)]
pub enum RetrospectiveAction {
    /// Open a retrospective with the fixed budget.
    Open {
        /// The project that owns the retrospective.
        #[arg(long)]
        project: String,
        /// What the retrospective covers.
        #[arg(long)]
        subject: String,
        /// Why the retrospective started.
        #[arg(long, value_enum)]
        trigger: RetrospectiveTrigger,
        /// The unclassified case that the trigger resolved.
        #[arg(long = "case")]
        case_id: Option<String>,
    },
    /// Open the retrospective for a promoted unknown-failure case.
    ///
    /// The project and the subject come from the case, so a caller cannot
    /// record a retrospective against the wrong work.
    OpenCase {
        /// The case identifier, which must be `promoted`.
        #[arg(long = "case")]
        case_id: String,
    },
    /// Record one finding, classified by mechanism.
    Finding {
        /// The retrospective identifier.
        #[arg(long)]
        id: String,
        /// The cause, not the file.
        #[arg(long)]
        mechanism: String,
        /// The class of the finding.
        #[arg(long, value_enum)]
        class: FindingClass,
        /// A short note. It never goes into an audit row.
        #[arg(long)]
        note: String,
        /// The tokens that this finding spent.
        #[arg(long, default_value_t = 0)]
        spent: i64,
    },
    /// Show one retrospective and its findings.
    Show {
        /// The retrospective identifier.
        #[arg(long)]
        id: String,
    },
    /// List every guardrail candidate.
    Candidates,
}

/// The closed set of reasons that the lane accepts.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum UnclassifiedReason {
    /// A check found that a stated invariant does not hold.
    #[value(name = "invariant_violation")]
    InvariantViolation,
    /// An event arrived that no state accepts.
    #[value(name = "unmodeled_event")]
    UnmodeledEvent,
    /// A stored value or a message failed its schema.
    #[value(name = "schema_failure")]
    SchemaFailure,
    /// A claim does not match the evidence for it.
    #[value(name = "claim_evidence_mismatch")]
    ClaimEvidenceMismatch,
    /// An anomaly score passed its threshold.
    #[value(name = "anomaly_score")]
    AnomalyScore,
    /// An event that the state expects did not arrive.
    #[value(name = "missing_event")]
    MissingEvent,
    /// The hub and the user interface show different states.
    #[value(name = "hub_ui_divergence")]
    HubUiDivergence,
    /// A bot reported that it is confused.
    #[value(name = "bot_confusion")]
    BotConfusion,
}

impl UnclassifiedReason {
    /// Returns the store reason for this value.
    #[must_use]
    pub fn to_store(self) -> aerie_store::unclassified::Reason {
        match self {
            Self::InvariantViolation => aerie_store::unclassified::Reason::InvariantViolation,
            Self::UnmodeledEvent => aerie_store::unclassified::Reason::UnmodeledEvent,
            Self::SchemaFailure => aerie_store::unclassified::Reason::SchemaFailure,
            Self::ClaimEvidenceMismatch => aerie_store::unclassified::Reason::ClaimEvidenceMismatch,
            Self::AnomalyScore => aerie_store::unclassified::Reason::AnomalyScore,
            Self::MissingEvent => aerie_store::unclassified::Reason::MissingEvent,
            Self::HubUiDivergence => aerie_store::unclassified::Reason::HubUiDivergence,
            Self::BotConfusion => aerie_store::unclassified::Reason::BotConfusion,
        }
    }
}

/// The closed set of triggers that a retrospective accepts.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum RetrospectiveTrigger {
    /// A case in the unknown-failure lane reached `promoted`.
    #[value(name = "unclassified_resolved")]
    UnclassifiedResolved,
    /// A task finished.
    #[value(name = "task_finished")]
    TaskFinished,
}

impl RetrospectiveTrigger {
    /// Returns the store trigger for this value.
    #[must_use]
    pub fn to_store(self) -> aerie_store::retrospective::Trigger {
        match self {
            Self::UnclassifiedResolved => aerie_store::retrospective::Trigger::UnclassifiedResolved,
            Self::TaskFinished => aerie_store::retrospective::Trigger::TaskFinished,
        }
    }
}

/// The closed set of finding classes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum FindingClass {
    /// A security defect.
    #[value(name = "security")]
    Security,
    /// A defect that can corrupt or lose stored data.
    #[value(name = "data_integrity")]
    DataIntegrity,
    /// A defect that can destroy work or a machine.
    #[value(name = "destructive_action")]
    DestructiveAction,
    /// A claim or a citation that the evidence does not support.
    #[value(name = "fabricated_evidence")]
    FabricatedEvidence,
    /// A defect with high severity that is not in a severe class.
    #[value(name = "high")]
    High,
    /// Any other defect.
    #[value(name = "other")]
    Other,
}

impl FindingClass {
    /// Returns the store class for this value.
    #[must_use]
    pub fn to_store(self) -> aerie_store::retrospective::Class {
        match self {
            Self::Security => aerie_store::retrospective::Class::Security,
            Self::DataIntegrity => aerie_store::retrospective::Class::DataIntegrity,
            Self::DestructiveAction => aerie_store::retrospective::Class::DestructiveAction,
            Self::FabricatedEvidence => aerie_store::retrospective::Class::FabricatedEvidence,
            Self::High => aerie_store::retrospective::Class::High,
            Self::Other => aerie_store::retrospective::Class::Other,
        }
    }
}

/// Storage actions.
#[derive(Debug, Subcommand)]
pub enum StoreAction {
    /// Create the owner and the default workspace, then show the state.
    Init {
        /// The owner name.
        #[arg(long, default_value = "owner")]
        owner: String,
        /// Read the password from standard input. Never pass it as an argument.
        #[arg(long)]
        password_stdin: bool,
    },
    /// Show the stored state.
    Status,
}

/// Audit actions.
#[derive(Debug, Subcommand)]
pub enum AuditAction {
    /// Verify the hash chain.
    Verify,
    /// Write an export with a signed manifest.
    Export {
        /// The body file to write. The manifest goes beside it, as
        /// `<path>.manifest.json`. An existing file is not overwritten.
        #[arg(long)]
        out: PathBuf,
        /// Export the rows after this identifier. Use the last identifier of
        /// the previous export, so a series of exports never repeats a row.
        #[arg(long, default_value_t = 0)]
        after: i64,
        /// The most rows to export.
        #[arg(long, default_value_t = 10_000)]
        limit: i64,
    },
    /// Check an export against its manifest.
    VerifyExport {
        /// The body file.
        #[arg(long)]
        body: PathBuf,
        /// The manifest file.
        #[arg(long)]
        manifest: PathBuf,
    },
}

impl Cli {
    /// Runs the command.
    ///
    /// # Errors
    ///
    /// Returns the first error from storage, input, or the audit check. A
    /// failed audit check is an error, so a caller cannot ignore it.
    pub fn run(self) -> Result<()> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| AerieError::Internal(format!("runtime: {e}")))?;
        runtime.block_on(self.run_async())
    }

    async fn run_async(self) -> Result<()> {
        let Cli {
            data_dir,
            acting_as,
            database_url,
            command,
        } = self;
        // A provider test needs no store, so it returns before the data
        // directory is created. The other provider actions read and write rows,
        // so they fall through to the store-backed dispatcher.
        if let Command::Provider {
            action: action @ ProviderAction::Test { .. },
        } = &command
        {
            return run_provider(action.clone()).await;
        }
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| AerieError::Storage(format!("data directory: {e}")))?;
        let path = data_dir.join("aerie.db");
        if let Command::Doctor { .. } = command
            && !path.exists()
        {
            // Opening the store creates it. A doctor run must not leave a new
            // database behind, so it reports the absence instead.
            return Err(AerieError::NotFound(format!(
                "no store at {}; run `aerie-hub store init --password-stdin`",
                path.display()
            )));
        }
        let store = match database_url.as_deref() {
            Some(url) => Store::open_url(url, 5).await?,
            None => Store::open(&path).await?,
        };
        // A named account must resolve: `--as ghost` is a mistake, not a default.
        // Without a name there may be no account at all, because `store init` is
        // the command that creates the first one.
        match acting_account(store.pool(), acting_as.as_deref()).await {
            Ok(actor) => {
                let _ = ACTING.set(actor.id);
            }
            Err(error) => {
                if acting_as.is_some() {
                    return Err(error);
                }
            }
        }
        match command {
            Command::Store {
                action:
                    StoreAction::Init {
                        owner,
                        password_stdin,
                    },
            } => store_init(&data_dir, store.pool(), &owner, password_stdin).await,
            Command::Store {
                action: StoreAction::Status,
            } => {
                let owner = current_owner(store.pool()).await?;
                let schema_version = store.schema_version().await?;
                tracing::info!(
                    user_id = %owner.user_id,
                    workspace_id = %owner.workspace_id,
                    schema_version,
                    admin_channel = crate::admin::is_listening(&data_dir),
                    "store is ready"
                );
                Ok(())
            }
            Command::Key { action } => run_key(&data_dir, action, &store).await,
            Command::Project { action } => run_project(store.pool(), action).await,
            Command::ApiKey { action } => {
                let actor = acting_account(store.pool(), acting_as.as_deref()).await?;
                run_api_key(store.pool(), action, &actor.id.to_string()).await
            }
            Command::Policy { action } => run_policy(store.pool(), action).await,
            Command::Artefact { action } => run_artefact(store.pool(), action).await,
            Command::StandingRule { action } => {
                let actor = acting_account(store.pool(), acting_as.as_deref()).await?;
                run_standing_rule(store.pool(), action, &actor.id.to_string()).await
            }
            Command::Pack { action } => {
                let actor = acting_account(store.pool(), acting_as.as_deref()).await?;
                run_pack(store.pool(), action, &actor.id.to_string()).await
            }
            Command::Cancel { job } => cancel_job(&data_dir, &job).await,
            Command::Run {
                machine,
                cwd,
                timeout,
                approval,
                container,
                network,
                secret,
                argv,
            } => {
                run_job(
                    &data_dir, &machine, cwd, timeout, approval, secret, container, &network, &argv,
                )
                .await
            }
            Command::Approve {
                machine,
                ttl,
                budget,
                over_budget,
                argv,
            } => {
                approve(
                    &data_dir,
                    store.pool(),
                    &machine,
                    ttl,
                    budget,
                    over_budget,
                    &argv,
                )
                .await
            }
            Command::Deny {
                machine,
                reason,
                argv,
            } => deny(store.pool(), &machine, &reason, &argv).await,
            Command::Inject {
                provider,
                allow,
                secret_stdin,
                argv,
            } => inject(store.pool(), &provider, &allow, secret_stdin, &argv).await,
            Command::Approvals { machine } => list_approvals(store.pool(), machine).await,
            Command::Persist { action } => persist(&data_dir, store.pool(), action).await,
            Command::Notify { action } => run_notify(&data_dir, store.pool(), action).await,
            Command::ApprovalKey { action } => {
                run_approval_key(&data_dir, store.pool(), action).await
            }
            Command::Task { action } => run_task(&data_dir, store.pool(), action).await,
            Command::Criteria { action } => {
                // Resolved here rather than before every command: `store init`
                // creates the first account, so it has no actor to resolve.
                let actor = acting_account(store.pool(), acting_as.as_deref()).await?;
                run_criteria(&data_dir, store.pool(), action, &actor).await
            }
            Command::Workflow { action } => run_workflow(store.pool(), action).await,
            Command::Evidence { action } => run_evidence(&data_dir, store.pool(), action).await,
            Command::Unclassified { action } => run_unclassified(store.pool(), action).await,
            Command::Retrospective { action } => run_retrospective(store.pool(), action).await,
            Command::Trigger { action } => run_trigger(&data_dir, store.pool(), action).await,
            Command::Schedule { action } => run_schedule(store.pool(), action).await,
            Command::Routine { action } => run_routine(store.pool(), action).await,
            Command::Connector { action } => run_connector(store.pool(), action).await,
            Command::Handoff { action } => run_handoff(store.pool(), action).await,
            Command::Lab { action } => run_lab(store.pool(), action).await,
            Command::User { action } => run_user(store.pool(), action).await,
            Command::Team { action } => run_team(store.pool(), action).await,
            Command::Review { action } => {
                run_review(store.pool(), action, require_local_actor("review")?).await
            }
            Command::Peer { action } => {
                run_peer(
                    &data_dir,
                    store.pool(),
                    action,
                    require_local_actor("peer")?,
                )
                .await
            }
            Command::Machine { action } => run_machine(&data_dir, store.pool(), action).await,
            Command::Desktop { action } => {
                // Resolved here because only these actions name a person.
                let actor = acting_account(store.pool(), acting_as.as_deref()).await?;
                run_desktop(store.pool(), action, &actor).await
            }
            Command::Model { action } => run_model(store.pool(), action).await,
            Command::Plugin { action } => run_plugin(store.pool(), action).await,
            Command::Mail { action } => run_mail(store.pool(), action).await,
            Command::Calendar { action } => run_calendar(store.pool(), action).await,
            Command::Reservation { action } => {
                // Resolved here because every reservation action names a person.
                let actor = acting_account(store.pool(), acting_as.as_deref()).await?;
                run_reservation(store.pool(), action, &actor).await
            }
            Command::Pki { action } => run_pki(store.pool(), action).await,
            Command::Fleet { action } => run_fleet(&data_dir, store.pool(), action).await,
            Command::File { action } => run_file(&data_dir, action).await,
            Command::Pty {
                action,
                machine,
                cwd,
                approval,
                argv,
            } => pty_action(&data_dir, action, machine, &cwd, approval, &argv).await,
            Command::Backup {
                to,
                signing_key,
                json,
            } => backup(&data_dir, &store, &to, &signing_key, json).await,
            Command::Restore {
                from,
                to,
                signing_key,
                json,
            } => restore(&data_dir, &store, &from, &to, &signing_key, json).await,
            Command::Doctor { json } => doctor(&data_dir, &store, json).await,
            // The provider command returned before the store opened.
            Command::Context { action } => run_context(store.pool(), action).await,
            Command::Message { action } => {
                let actor = acting_account(store.pool(), acting_as.as_deref()).await?;
                run_message(store.pool(), action, &actor.id.to_string()).await
            }
            Command::Deferred { action } => run_deferred(&data_dir, store.pool(), action).await,
            Command::Subtask { action } => run_subtask(&data_dir, store.pool(), action).await,
            Command::Memory { action } => {
                let actor = acting_account(store.pool(), acting_as.as_deref()).await?;
                run_memory(&data_dir, store.pool(), action, &actor.id.to_string()).await
            }
            Command::Provider { action } => {
                run_provider_rows(
                    &data_dir,
                    store.pool(),
                    action,
                    require_local_actor("provider")?,
                )
                .await
            }
            Command::Secret { action } => {
                let actor = acting_account(store.pool(), acting_as.as_deref()).await?;
                run_secret(&data_dir, store.pool(), action, &actor.id.to_string()).await
            }
            Command::Bot { action } => run_bot(store.pool(), action, local_actor()).await,
            Command::Tailnet { action } => run_tailnet(store.pool(), action).await,
            Command::Vault { action } => {
                let actor = acting_account(store.pool(), acting_as.as_deref()).await?;
                run_vault(&data_dir, store.pool(), action, &actor.id.to_string()).await
            }
            Command::Ask {
                conversation,
                prompt,
            } => run_ask(&store, conversation, prompt).await,
            Command::Plan {
                machine,
                max_steps,
                execute,
                goal,
            } => run_plan(&data_dir, &store, machine, max_steps, execute, goal).await,
            Command::Serve {
                bind,
                allow_remote,
                allowed_subnets,
                heartbeat,
                lease_wait,
                drain_grace,
                tls_cert,
                tls_key,
                client_ca,
                api_bind,
                allow_origins,
            } => {
                serve(
                    &store,
                    &data_dir,
                    &bind,
                    allow_remote,
                    &allowed_subnets,
                    heartbeat,
                    tls_cert,
                    tls_key,
                    client_ca,
                    std::time::Duration::from_secs(lease_wait),
                    std::time::Duration::from_secs(drain_grace),
                    api_bind.as_deref(),
                    &allow_origins,
                )
                .await
            }
            Command::Api {
                bind,
                ui_dir,
                allow_origins,
                requests_per_minute,
                tls_cert,
                tls_key,
                client_ca,
                pass_through,
            } => {
                let tls = api_tls(tls_cert, tls_key, client_ca)?;
                crate::api::serve(
                    &store,
                    &bind,
                    provider_config_or_none()?,
                    tls,
                    crate::api::Options {
                        ui_dir,
                        allow_origins,
                        requests_per_minute,
                        // A webhook queues work through the admin socket, which
                        // lives in the data directory.
                        data_dir: Some(data_dir.clone()),
                        pass_through,
                        // This listener does not serve agents, so it has no sessions to
                        // report: the window's machine read says nothing is connected.
                        sessions: None,
                        // Standalone listeners are never the window: no per-launch secret exists,
                        // so loopback grants no owner authority (ADR 0069).
                        owner_secret: None,
                    },
                )
                .await
            }
            Command::Audit { action } => match action {
                AuditAction::Verify => {
                    let report = verify_chain(store.pool()).await?;
                    tracing::info!(
                        count = report.count,
                        ok = report.ok,
                        head_hash = %report.head_hash,
                        "audit chain checked"
                    );
                    if report.ok {
                        Ok(())
                    } else {
                        Err(AerieError::Storage(format!(
                            "the audit chain is broken at row {:?}",
                            report.first_bad_id
                        )))
                    }
                }
                AuditAction::Export { out, after, limit } => {
                    export_audit(&data_dir, store.pool(), &out, after, limit).await
                }
                AuditAction::VerifyExport { body, manifest } => {
                    verify_audit_export(&data_dir, &body, &manifest)
                }
            },
        }
    }
}

async fn store_init(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    owner: &str,
    password_stdin: bool,
) -> Result<()> {
    if !password_stdin {
        return Err(AerieError::Invalid(
            "pass --password-stdin; a password on the command line leaks to the process list"
                .to_owned(),
        ));
    }
    let mut password = String::new();
    std::io::stdin()
        .read_to_string(&mut password)
        .map_err(|e| AerieError::Invalid(format!("read password: {e}")))?;
    let password = password.trim_end_matches(['\n', '\r']).to_owned();
    let created = bootstrap_owner(pool, owner, &password, "Default").await?;
    let hash = append_audit(
        pool,
        Some(&created.user_id.to_string()),
        None,
        "setup.owner_created",
        &json!({"workspace_id": created.workspace_id.to_string()}),
    )
    .await?;
    let (policy_hash, prompt_hash) = register_bundles(pool).await?;
    append_audit(
        pool,
        Some(&created.user_id.to_string()),
        None,
        "setup.bundles_registered",
        &json!({"policy": policy_hash, "prompt": prompt_hash}),
    )
    .await?;
    tracing::info!(
        user_id = %created.user_id,
        workspace_id = %created.workspace_id,
        audit_hash = %hash,
        "owner created"
    );
    enroll_master_key(data_dir, pool, &created.user_id.to_string()).await
}

async fn cancel_job(data_dir: &Path, job: &str) -> Result<()> {
    match crate::admin::call(
        data_dir,
        &crate::admin::Request::Cancel {
            job: job.to_owned(),
        },
    )
    .await?
    {
        crate::admin::Response::Accepted { .. } => {
            tracing::info!(job_id = %job, "cancel requested");
            Ok(())
        }
        crate::admin::Response::Rejected { code, message } => Err(rejection(&code, &message)),
        other => Err(AerieError::Protocol(format!(
            "the listener sent an unexpected answer: {other:?}"
        ))),
    }
}

async fn pty_action(
    data_dir: &Path,
    action: Option<PtyAction>,
    machine: Option<String>,
    cwd: &str,
    approval: Option<String>,
    argv: &[String],
) -> Result<()> {
    match action {
        Some(PtyAction::Close { id }) => close_pty(data_dir, &id).await,
        None => {
            let Some(machine) = machine else {
                return Err(AerieError::Invalid(
                    "an open terminal needs `--machine <id>`; to end one, use `aerie-hub \
                     pty close --id <id>`"
                        .to_owned(),
                ));
            };
            run_pty(data_dir, &machine, cwd, approval, argv).await
        }
    }
}

fn require_local_actor(command: &str) -> Result<&'static str> {
    local_actor().ok_or_else(|| {
        AerieError::Config(format!(
            "a {command} command acts as an account; run it as the owner or name one with --as"
        ))
    })
}

fn api_tls(
    cert: Option<std::path::PathBuf>,
    key: Option<std::path::PathBuf>,
    client_ca: Option<std::path::PathBuf>,
) -> Result<Option<crate::tls::Config>> {
    match (cert, key, client_ca) {
        (None, None, None) => Ok(None),
        (Some(cert), Some(key), Some(client_ca)) => Ok(Some(crate::tls::Config {
            cert,
            key,
            client_ca,
        })),
        _ => Err(AerieError::Config(
            "give --tls-cert, --tls-key, and --client-ca together, or none".to_owned(),
        )),
    }
}

/// Writes an audit export and its manifest.
///
/// The body is written to a temporary file and renamed, so a reader never sees a
/// half-written export. An existing body is refused: an export is an immutable
/// record, and replacing one would destroy the evidence that it existed.
async fn export_audit(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    out: &Path,
    after: i64,
    limit: i64,
) -> Result<()> {
    if out.exists() {
        return Err(AerieError::Invalid(format!(
            "{} already exists; an export is not overwritten",
            out.display()
        )));
    }
    let rows = aerie_store::audit::rows_after(pool, after, limit).await?;
    if rows.is_empty() {
        // Not an error: it says the cursor is current, which is what a scheduled
        // export needs to hear.
        println!("no audit rows after {after}");
        return Ok(());
    }
    // The rows are checked before anything is written, so a broken chain is a
    // refusal and not a file that a reader has to notice for itself.
    aerie_store::audit::check_rows(&rows, &rows[0].prev_hash)?;
    let master = load_master_key(data_dir)?;
    let text = crate::audit_export::body(&rows)?;
    let manifest = crate::audit_export::manifest(&rows, &text, &master)?;
    let partial = out.with_extension("partial");
    std::fs::write(&partial, text.as_bytes())
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", partial.display())))?;
    std::fs::rename(&partial, out)
        .map_err(|e| AerieError::Storage(format!("rename {}: {e}", partial.display())))?;
    let manifest_path = manifest_path(out);
    let body = serde_json::to_string_pretty(&manifest)
        .map_err(|e| AerieError::Internal(format!("render the manifest: {e}")))?;
    std::fs::write(&manifest_path, body.as_bytes())
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", manifest_path.display())))?;
    println!(
        "{} rows {} to {} written to {}; head {}",
        manifest.count,
        manifest.from_id,
        manifest.to_id,
        out.display(),
        manifest.head_hash
    );
    tracing::info!(
        count = manifest.count,
        from_id = manifest.from_id,
        to_id = manifest.to_id,
        body_sha256 = %manifest.body_sha256,
        "audit export written"
    );
    Ok(())
}

/// Loads the master key, and refuses to create one.
///
/// An export is signed with the key this hub already has. Creating a key here
/// would sign with a key that no earlier export used and that no reader holds,
/// so a missing key is an error and not a fresh start.
fn load_master_key(data_dir: &Path) -> Result<aerie_store::secret_store::MasterKey> {
    let path = data_dir.join("master.key");
    if !path.is_file() {
        return Err(AerieError::NotFound(format!(
            "no master key at {}; this hub cannot sign an audit export",
            path.display()
        )));
    }
    aerie_store::secret_store::MasterKey::load_or_create(&path)
}

/// Returns the manifest path for a body path.
fn manifest_path(out: &Path) -> PathBuf {
    let mut name = out.as_os_str().to_owned();
    name.push(".manifest.json");
    PathBuf::from(name)
}

/// Checks an audit export against its manifest.
fn verify_audit_export(data_dir: &Path, body: &Path, manifest: &Path) -> Result<()> {
    let text = std::fs::read_to_string(body)
        .map_err(|e| AerieError::Config(format!("read {}: {e}", body.display())))?;
    let manifest_text = std::fs::read_to_string(manifest)
        .map_err(|e| AerieError::Config(format!("read {}: {e}", manifest.display())))?;
    let parsed: crate::audit_export::Manifest = serde_json::from_str(&manifest_text)
        .map_err(|e| AerieError::Invalid(format!("the manifest is not readable: {e}")))?;
    let master = load_master_key(data_dir)?;
    let count = crate::audit_export::verify(&text, &parsed, &master)?;
    println!(
        "{count} rows {} to {} verified; head {}",
        parsed.from_id, parsed.to_id, parsed.head_hash
    );
    Ok(())
}

/// Writes a backup and reports it.
async fn backup(
    data_dir: &Path,
    store: &Store,
    to: &Path,
    signing_key: &Path,
    json: bool,
) -> Result<()> {
    let master = open_master(data_dir)?;
    let backup = aerie_store::backup::create(store.pool(), &master, to, signing_key).await?;
    if json {
        let body = json!({
            "path": backup.path,
            "signature": backup.signature,
            "schema_version": backup.schema_version,
            "audit_rows": backup.audit_rows,
            "audit_head": backup.audit_head,
            "machines": backup.machines,
            "jobs": backup.jobs,
            "bytes": backup.bytes,
        });
        println!("{body}");
    } else {
        println!(
            "{}: {} migrations, {} audit rows, {} machines, {} jobs, {} bytes",
            backup.path,
            backup.schema_version,
            backup.audit_rows,
            backup.machines,
            backup.jobs,
            backup.bytes
        );
        tracing::info!(
            path = %backup.path,
            signature = %backup.signature,
            audit_head = %backup.audit_head,
            "backup encrypted, signed, and verified"
        );
    }
    append_audit(
        store.pool(),
        local_actor(),
        None,
        "backup.written",
        &json!({
            "path": backup.path,
            "signature": backup.signature,
            "audit_head": backup.audit_head,
            "bytes": backup.bytes,
        }),
    )
    .await?;
    Ok(())
}

/// Verifies and restores a backup, then records the drill on this hub.
async fn restore(
    data_dir: &Path,
    store: &Store,
    from: &Path,
    to: &Path,
    signing_key: &Path,
    json: bool,
) -> Result<()> {
    let master = open_master(data_dir)?;
    let restored = aerie_store::backup::restore(&master, from, to, signing_key).await?;
    aerie_store::backup::record_restore(store.pool(), to).await?;
    append_audit(
        store.pool(),
        local_actor(),
        None,
        "backup.restore_drill",
        &json!({"source": from.display().to_string(), "target": restored.path}),
    )
    .await?;
    if json {
        println!(
            "{}",
            json!({
                "path": restored.path,
                "schema_version": restored.schema_version,
                "audit_rows": restored.audit_rows,
                "audit_head": restored.audit_head,
            })
        );
    } else {
        println!(
            "{}: {} migrations, {} audit rows restored",
            restored.path, restored.schema_version, restored.audit_rows
        );
        tracing::info!(
            path = %restored.path,
            source = %from.display(),
            audit_head = %restored.audit_head,
            "backup restored and its chain verified"
        );
    }
    Ok(())
}

/// Loads the master key bytes that this hub already has.
///
/// A missing key is an error, never a fresh key, because a new key would
/// invalidate every approval that the hub already signed.
pub(crate) fn open_master_key(data_dir: &Path) -> Result<MasterKey> {
    let path = data_dir.join("master.key");
    if !path.is_file() {
        return Err(AerieError::NotFound(format!(
            "no master key at {}; this hub cannot sign or verify an approval",
            path.display()
        )));
    }
    MasterKey::load_or_create(&path)
}

/// Loads the master key that this hub already has.
pub(crate) fn open_master(data_dir: &Path) -> Result<SecretStore> {
    let path = data_dir.join("master.key");
    if !path.is_file() {
        return Err(AerieError::NotFound(format!(
            "no master key at {}; this hub cannot wrap or open a backup",
            path.display()
        )));
    }
    let master = MasterKey::load_or_create(&path)?;
    SecretStore::new(&master)
}

/// Runs a fleet action over the admin channel.
async fn run_fleet(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    action: FleetAction,
) -> Result<()> {
    let request = match action {
        FleetAction::Stop { reason, machine } => crate::admin::Request::FleetStop {
            reason,
            machine: scoped_machine(pool, machine).await?,
        },
        FleetAction::Release { machine, approval } => {
            let machine = scoped_machine(pool, machine).await?;
            let approval = match approval {
                Some(approval) => Some(approval),
                None => {
                    let argv = crate::admin::release_action(machine.as_deref());
                    let approver_machine = match &machine {
                        Some(machine_id) => machine_id.clone(),
                        None => crate::admin::hub_machine_id(pool).await?.ok_or_else(|| {
                            AerieError::Invalid(
                                "a global release needs an approval issued for the hub machine, \
                                 and this hub has no machine row"
                                    .to_owned(),
                            )
                        })?,
                    };
                    println!(
                        "aerie-hub approve --machine {approver_machine} {}",
                        argv.join(" ")
                    );
                    return Err(AerieError::Invalid(
                        "a release needs a step-up approval; the approve command above issues it"
                            .to_owned(),
                    ));
                }
            };
            crate::admin::Request::FleetRelease { machine, approval }
        }
        FleetAction::Status { machine } => crate::admin::Request::FleetStatus {
            machine: scoped_machine(pool, machine).await?,
        },
    };
    match crate::admin::call(data_dir, &request).await? {
        crate::admin::Response::Fleet {
            held,
            reason,
            since,
            running,
            machine,
        } => {
            let scope = machine.as_deref().unwrap_or("the fleet");
            if held {
                tracing::info!(held, scope, reason = %reason, since, running, "the hold is set");
            } else if reason.is_empty() {
                tracing::info!(held, scope, running, "jobs are dispatching");
            } else {
                tracing::info!(held, scope, note = %reason, running, "the hold is not set");
            }
            Ok(())
        }
        crate::admin::Response::Accepted { job_id } => {
            tracing::info!(result = %job_id, "the hold is set");
            Ok(())
        }
        crate::admin::Response::Rejected { code, message } => Err(rejection(&code, &message)),
        other => Err(AerieError::Protocol(format!(
            "the listener sent an unexpected answer: {other:?}"
        ))),
    }
}

/// Checks an optional machine argument, and returns its canonical form.
///
/// A machine that is not enrolled is a [`AerieError::NotFound`], so a typo
/// cannot look like a successful scoped stop.
async fn scoped_machine(pool: &sqlx::AnyPool, machine: Option<String>) -> Result<Option<String>> {
    let Some(machine) = machine else {
        return Ok(None);
    };
    let machine_id = aerie_core::MachineId::parse(&machine)?.to_string();
    aerie_store::jobs::machine_status(pool, &machine_id).await?;
    Ok(Some(machine_id))
}

/// The month that one Unix second falls in, as `YYYY-MM`.
///
/// The store keeps days as `YYYY-MM-DD` strings, so the month is the first seven characters of the
/// day this hub would write now. Arithmetic on a calendar in a command that only needs "this month"
/// would be eleven lines of leap-year reasoning for one default value.
/// Every default of a routing limit, with the token counts set by the caller.
///
/// `Limits` has grown a field per filter — residency, capabilities, quality, pin — and a call site
/// that lists them all is a call site that forgets one when the next is added.
fn aeriestore_limits() -> aerie_store::routing::Limits {
    aerie_store::routing::Limits::default()
}

fn chrono_month(now: i64) -> String {
    utc_day(now).chars().take(7).collect()
}

/// True when the text is a month as `YYYY-MM`.
fn is_month(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 7
        && bytes[4] == b'-'
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && bytes[5..].iter().all(u8::is_ascii_digit)
}

/// Issues one setup token and prints it, once.
///
/// The value is printed to standard output and nowhere else: it is not stored, not audited, and
/// not logged, because the row holds its hash. An operator who loses it runs this again, which is
/// cheaper than a credential in a history file.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the kind is not one this build serves, and
/// [`AerieError::Storage`] when the row cannot be written.
async fn setup_token(pool: &sqlx::AnyPool, name: &str, kind: &str, actor: &str) -> Result<()> {
    let kind = aerie_store::secrets::Kind::parse(kind)?;
    let token = aerie_store::enrolment::random_secret();
    let now = aerie_core::now_unix();
    aerie_store::setup_tokens::issue(
        pool,
        aerie_store::setup_tokens::Purpose::Provider,
        name,
        kind.as_str(),
        &aerie_store::enrolment::hash_secret(&token),
        actor,
        now,
    )
    .await?;
    let gone = aerie_store::setup_tokens::prune(pool, now).await?;
    if gone > 0 {
        tracing::info!(gone, "expired setup tokens were removed");
    }
    println!("{token}");
    eprintln!(
        "one {} provider named {name:?} may be created with this token in the next {} seconds",
        kind.as_str(),
        aerie_store::setup_tokens::TTL_SECS
    );
    Ok(())
}

/// Runs one secret provider action.
///
/// A provider is a record plus a backend. Adding one reads the credential from
/// standard input and seals it, the same way a trigger credential is stored;
/// resolving one prints the size and never the value.
async fn run_tailnet(pool: &sqlx::AnyPool, action: TailnetAction) -> Result<()> {
    use aerie_store::tailnet::{self, Scope};
    let read_scope = |text: &str| -> Result<Scope> {
        Scope::parse(text).ok_or_else(|| {
            AerieError::Invalid(format!(
                "{text:?} is not a tailnet scope; use {}",
                Scope::names()
            ))
        })
    };
    // A team is named by a person; the record names it by identifier, as everything else does.
    async fn owner(pool: &sqlx::AnyPool, scope: Scope, id: &str) -> Result<String> {
        match scope {
            Scope::Team => aerie_store::teams::resolve(pool, id).await,
            Scope::User => match aerie_store::users::get(pool, id).await? {
                Some(user) => Ok(user.id),
                None => Err(AerieError::NotFound(format!("no account called {id:?}"))),
            },
        }
    }
    match action {
        TailnetAction::Set {
            scope,
            scope_id,
            dns_name,
            tailnet: name,
        } => {
            let scope = read_scope(&scope)?;
            let owner = owner(pool, scope, &scope_id).await?;
            tailnet::set(pool, scope, &owner, &dns_name, &name).await?;
            println!("{} tailnet for {scope_id} is {dns_name}", scope.as_str());
        }
        TailnetAction::Show { scope, scope_id } => {
            let scope = read_scope(&scope)?;
            let owner = owner(pool, scope, &scope_id).await?;
            match tailnet::get(pool, scope, &owner).await? {
                Some(found) => println!(
                    "{}\t{}\t{}\t{}",
                    found.scope.as_str(),
                    scope_id,
                    found.dns_name,
                    if found.tailnet.is_empty() {
                        found.dns_name.as_str()
                    } else {
                        found.tailnet.as_str()
                    }
                ),
                None => {
                    return Err(AerieError::NotFound(format!(
                        "no {} tailnet recorded for {scope_id}",
                        scope.as_str()
                    )));
                }
            }
        }
        TailnetAction::List => {
            for found in tailnet::list(pool).await? {
                println!(
                    "{}\t{}\t{}",
                    found.scope.as_str(),
                    found.scope_id,
                    found.dns_name
                );
            }
        }
        TailnetAction::Remove { scope, scope_id } => {
            let scope = read_scope(&scope)?;
            let owner = owner(pool, scope, &scope_id).await?;
            tailnet::remove(pool, scope, &owner).await?;
            println!("removed the {} tailnet for {scope_id}", scope.as_str());
        }
    }
    Ok(())
}

async fn run_bot(pool: &sqlx::AnyPool, action: BotAction, actor: Option<&str>) -> Result<()> {
    use aerie_store::bots;
    match action {
        BotAction::Add {
            name,
            model,
            instructions,
        } => {
            let id = bots::add(pool, &name, &model, &instructions).await?;
            println!("{id}\t{name}");
        }
        BotAction::List => {
            // The installation's own assistant is created by the first read, the same way the window's
            // list creates it: a hub with no bots has nothing to hold a conversation with.
            bots::default_bot(pool).await?;
            for bot in bots::list(pool).await? {
                println!(
                    "{}\t{}\t{}\t{}",
                    bot.name,
                    if bot.model.is_empty() {
                        "-"
                    } else {
                        bot.model.as_str()
                    },
                    if bot.enabled { "enabled" } else { "disabled" },
                    bot.id
                );
            }
        }
        BotAction::Update {
            name,
            model,
            instructions,
        } => {
            bots::update(pool, &name, &model, &instructions).await?;
            println!("updated {name}");
        }
        BotAction::Rename { from, to } => {
            bots::rename(pool, &from, &to).await?;
            println!("renamed {from} to {to}");
        }
        BotAction::Enable { name, enabled } => {
            bots::set_enabled(pool, &name, enabled).await?;
            println!(
                "{name} is now {}",
                if enabled { "enabled" } else { "disabled" }
            );
        }
        BotAction::Budget {
            name,
            daily_tokens,
            monthly_cost_micros,
        } => {
            let limits =
                aerie_store::bot_limits::set_limits(pool, &name, daily_tokens, monthly_cost_micros)
                    .await?;
            append_audit(
                pool,
                actor,
                None,
                "bot.budget_changed",
                &json!({
                    "bot": name,
                    "daily_tokens": limits.daily_tokens,
                    "monthly_cost_micros": limits.monthly_cost_micros,
                }),
            )
            .await?;
            println!(
                "{name}: {} daily tokens, {} monthly cost micro-units",
                if limits.daily_tokens == 0 {
                    "no cap on".to_owned()
                } else {
                    limits.daily_tokens.to_string()
                },
                if limits.monthly_cost_micros == 0 {
                    "no cap on".to_owned()
                } else {
                    limits.monthly_cost_micros.to_string()
                }
            );
        }
        BotAction::Scope { name, project } => {
            let refs: Vec<&str> = project.iter().map(String::as_str).collect();
            aerie_store::bot_limits::set_projects(pool, &name, &refs).await?;
            let allowed = aerie_store::bot_limits::projects(pool, &name).await?;
            append_audit(
                pool,
                actor,
                None,
                "bot.scope_changed",
                &json!({ "bot": name, "projects": allowed }),
            )
            .await?;
            if allowed.is_empty() {
                println!("{name} may work on every project");
            } else {
                println!("{name} may work on {}", allowed.join(", "));
            }
        }
        BotAction::SquadBudget {
            squad,
            daily_tokens,
            monthly_cost_micros,
        } => {
            let limits = aerie_store::bot_limits::set_squad_limits(
                pool,
                &squad,
                daily_tokens,
                monthly_cost_micros,
            )
            .await?;
            append_audit(
                pool,
                actor,
                None,
                "squad.budget_changed",
                &json!({
                    "squad": squad,
                    "daily_tokens": limits.daily_tokens,
                    "monthly_cost_micros": limits.monthly_cost_micros,
                }),
            )
            .await?;
            println!(
                "{squad}: {} daily tokens, {} monthly cost micro-units",
                if limits.daily_tokens == 0 {
                    "no cap on".to_owned()
                } else {
                    limits.daily_tokens.to_string()
                },
                if limits.monthly_cost_micros == 0 {
                    "no cap on".to_owned()
                } else {
                    limits.monthly_cost_micros.to_string()
                }
            );
        }
        BotAction::Tools { name, tool } => {
            let refs: Vec<&str> = tool.iter().map(String::as_str).collect();
            aerie_store::bot_limits::set_tools(pool, &name, &refs).await?;
            let allowed = aerie_store::bot_limits::tools(pool, &name).await?;
            append_audit(
                pool,
                actor,
                None,
                "bot.tools_changed",
                &json!({ "bot": name, "tools": allowed }),
            )
            .await?;
            if allowed.is_empty() {
                println!("{name} may ask for every tool");
            } else {
                println!("{name} may ask for {}", allowed.join(", "));
            }
        }
        BotAction::Cron { name, state } => {
            let on = state == "on";
            let allowed = aerie_store::schedules::set_may_manage(pool, &name, on).await?;
            append_audit(
                pool,
                actor,
                None,
                "bot.schedule_management_changed",
                &json!({ "bot": name, "may_manage": allowed }),
            )
            .await?;
            if allowed {
                println!("{name} may manage its own schedule");
            } else {
                println!("{name} may not manage its own schedule");
            }
        }
        BotAction::AccountScope { name, account } => {
            let parsed = parse_account_scopes(&account)?;
            let refs: Vec<(aerie_store::accounts::Kind, &str)> = parsed
                .iter()
                .map(|(kind, account)| (*kind, account.as_str()))
                .collect();
            aerie_store::accounts::set_bot_accounts(pool, &name, &refs).await?;
            let allowed = aerie_store::accounts::bot_accounts(pool, &name).await?;
            let labels = account_scope_labels(&allowed);
            append_audit(
                pool,
                actor,
                None,
                "bot.account_scope_changed",
                &json!({ "bot": name, "accounts": labels }),
            )
            .await?;
            if allowed.is_empty() {
                println!("{name} may use every account the project maps");
            } else {
                println!("{name} may use {}", labels.join(", "));
            }
        }
    }
    Ok(())
}

async fn run_vault(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    action: VaultAction,
    actor: &str,
) -> Result<()> {
    use aerie_store::vault::{self, Scope};
    let read_scope = |text: &str| -> Result<Scope> {
        Scope::parse(text).ok_or_else(|| {
            AerieError::Invalid(format!("{text:?} is not a vault; use {}", Scope::names()))
        })
    };
    match action {
        VaultAction::Put {
            scope,
            scope_id,
            name,
            description,
        } => {
            let scope = read_scope(&scope)?;
            // The value is read from a pipe and not from an argument: an argument is visible in the
            // process table and in a shell history, which is the whole reason `inject` exists.
            let value = read_provider_key()?;
            if value.is_empty() {
                return Err(AerieError::Invalid(
                    "the value is empty; pipe it on standard input".to_owned(),
                ));
            }
            let sealer = aerie_store::SecretStore::new(&open_master_key(data_dir)?)?;
            let sealed = sealer.seal(&value)?;
            vault::put(
                pool,
                scope,
                &scope_id,
                &name,
                &description,
                &sealed,
                Some(actor),
            )
            .await?;
            // The name and the vault are the facts; the value is never printed, and neither is its
            // length.
            println!("stored {name} in the {} vault", scope.as_str());
        }
        VaultAction::List { scope, scope_id } => {
            let scope = read_scope(&scope)?;
            for entry in vault::list(pool, scope, &scope_id).await? {
                println!(
                    "{}\t{}\t{}",
                    entry.name,
                    if entry.description.is_empty() {
                        "-"
                    } else {
                        entry.description.as_str()
                    },
                    entry.updated_at
                );
            }
        }
        VaultAction::Reachable { bot } => {
            let bot = match aerie_store::bots::resolve(pool, &bot).await {
                Ok(bot) => bot,
                // A hub nobody has opened a window on has no bot row yet, and the operator asking
                // what "Aerie" may reach means the assistant every installation has.
                Err(AerieError::NotFound(_)) => aerie_store::bots::default_bot(pool).await?,
                Err(error) => return Err(error),
            };
            for entry in vault::visible(pool, &bot.id, actor).await? {
                println!(
                    "{}\t{}\t{}",
                    entry.name,
                    entry.scope.as_str(),
                    if entry.description.is_empty() {
                        "-"
                    } else {
                        entry.description.as_str()
                    }
                );
            }
        }
        VaultAction::Share {
            scope,
            scope_id,
            name,
            to,
            to_id,
        } => {
            let from = read_scope(&scope)?;
            let to = read_scope(&to)?;
            vault::share(pool, from, &scope_id, &name, to, &to_id).await?;
            println!("moved {name} to the {} vault", to.as_str());
        }
        VaultAction::Remove {
            scope,
            scope_id,
            name,
        } => {
            let scope = read_scope(&scope)?;
            vault::remove(pool, scope, &scope_id, &name).await?;
            println!("removed {name} from the {} vault", scope.as_str());
        }
    }
    Ok(())
}

async fn run_secret(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    action: SecretAction,
    actor: &str,
) -> Result<()> {
    let master = open_master_key(data_dir)?;
    let sealer = aerie_store::SecretStore::new(&master)?;
    match action {
        SecretAction::Add {
            name,
            kind,
            path,
            host,
            auth_mode,
            allow_vault,
            allow_item,
            rate_limit,
            credential_stdin,
        } => {
            secret_add(
                pool,
                &sealer,
                actor,
                SecretAdd {
                    name,
                    kind,
                    path,
                    host,
                    auth_mode,
                    allow_vault,
                    allow_item,
                    rate_limit,
                    credential_stdin,
                },
            )
            .await
        }
        SecretAction::List => secret_list(pool).await,
        SecretAction::Disable { name } => {
            aerie_store::secrets::set_enabled(pool, &name, false, Some(actor)).await?;
            println!("disabled secret://{name}");
            Ok(())
        }
        SecretAction::Enable { name } => {
            aerie_store::secrets::set_enabled(pool, &name, true, Some(actor)).await?;
            println!("enabled secret://{name}");
            Ok(())
        }
        SecretAction::Check { name } => {
            let status = crate::secrets::check(pool, &sealer, &name).await?;
            println!("{}: {}", name, status.as_str());
            Ok(())
        }
        SecretAction::SetupToken { name, kind } => setup_token(pool, &name, &kind, actor).await,
        SecretAction::Lease { action } => run_secret_lease(data_dir, pool, action, actor).await,
        SecretAction::Resolve { reference } => {
            let resolved =
                crate::secrets::resolve(pool, &sealer, &reference, Some(actor), None).await?;
            // The value is deliberately not printed: a resolution is proved by
            // its size, and a terminal is a log.
            println!(
                "resolved secret://{}/{} ({} bytes)",
                resolved.provider,
                resolved.path,
                resolved.value.len()
            );
            Ok(())
        }
    }
}

/// The fields of `secret add`, gathered so the arm passes one value.
struct SecretAdd {
    name: String,
    kind: String,
    path: Option<String>,
    host: Option<String>,
    auth_mode: String,
    allow_vault: Vec<String>,
    allow_item: Vec<String>,
    rate_limit: i64,
    credential_stdin: bool,
}

async fn secret_add(
    pool: &sqlx::AnyPool,
    sealer: &aerie_store::SecretStore,
    actor: &str,
    add: SecretAdd,
) -> Result<()> {
    let kind = aerie_store::secrets::Kind::parse(&add.kind)?;
    let credential = if add.credential_stdin {
        let value = read_provider_key()?;
        if value.is_empty() {
            return Err(AerieError::Invalid(
                "the credential is empty; pipe it on standard input".to_owned(),
            ));
        }
        value
    } else {
        String::new()
    };
    let sealed = if credential.is_empty() {
        String::new()
    } else {
        sealer.seal(&credential)?
    };
    let provider = aerie_store::secrets::create(
        pool,
        &aerie_store::secrets::NewProvider {
            name: &add.name,
            kind,
            auth_mode: &add.auth_mode,
            sealed_credential: &sealed,
            path: add.path.as_deref().unwrap_or_default(),
            host: add.host.as_deref().unwrap_or_default(),
            allowed_vaults: &add.allow_vault,
            allowed_items: &add.allow_item,
            rate_limit_per_min: add.rate_limit,
            created_by: Some(actor),
        },
    )
    .await?;
    println!(
        "added secret://{} ({}, {} allowed path{})",
        provider.name,
        provider.kind.as_str(),
        provider.allowed_vaults.len() + provider.allowed_items.len(),
        if provider.allowed_vaults.len() + provider.allowed_items.len() == 1 {
            ""
        } else {
            "s"
        }
    );
    Ok(())
}

async fn secret_list(pool: &sqlx::AnyPool) -> Result<()> {
    let providers = aerie_store::secrets::list(pool).await?;
    if providers.is_empty() {
        println!("no secret provider is configured");
        return Ok(());
    }
    for provider in providers {
        let health = aerie_store::secrets::latest_health(pool, &provider.name).await?;
        let target = if provider.kind.is_network() {
            provider.host.clone()
        } else {
            provider.path.clone()
        };
        println!(
            "{}\t{}\t{}\t{}\t{}",
            provider.name,
            provider.kind.as_str(),
            if provider.enabled {
                "enabled"
            } else {
                "disabled"
            },
            target,
            health
                .map(|health| health.status.as_str().to_owned())
                .unwrap_or_else(|| "never checked".to_owned())
        );
    }
    Ok(())
}

/// Pairs, lists, or revokes a federated peer, and sends one a message.
async fn run_peer(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    action: PeerAction,
    actor: &str,
) -> Result<()> {
    match action {
        PeerAction::Pair {
            team,
            endpoint,
            public_key,
            deadline,
        } => peer_pair(pool, actor, &team, &endpoint, &public_key, deadline).await,
        PeerAction::Deadline { peer, seconds } => {
            let peer = aerie_store::federation::set_deadline(pool, &peer, seconds).await?;
            append_audit(
                pool,
                Some(actor),
                None,
                "peer.deadline",
                &json!({"peer": peer.id, "deadline_secs": peer.deadline_secs}),
            )
            .await?;
            println!("{}\t{} seconds", peer.id, peer.deadline_secs);
            Ok(())
        }
        PeerAction::List { team } => {
            let team_id = aerie_store::teams::resolve(pool, &team).await?;
            for peer in aerie_store::federation::peers(pool, &team_id).await? {
                println!(
                    "{}\t{}\t{}\t{}",
                    peer.id,
                    peer.endpoint,
                    peer.fingerprint,
                    if peer.revoked { "revoked" } else { "active" }
                );
            }
            Ok(())
        }
        PeerAction::Revoke { peer } => {
            aerie_store::federation::revoke(pool, &peer).await?;
            append_audit(
                pool,
                Some(actor),
                None,
                "peer.revoked",
                &json!({"peer": peer}),
            )
            .await?;
            println!("{peer} revoked");
            Ok(())
        }
        PeerAction::Artifacts => peer_artifacts(),
        PeerAction::Identity => {
            let master = open_master_key(data_dir)?;
            let key = aerie_store::hub_keys::ensure_for(
                pool,
                &master,
                aerie_store::hub_keys::FEDERATION_ROLE,
            )
            .await?;
            let fingerprint = aerie_store::hub_keys::fingerprint(&key.public_key)?;
            append_audit(
                pool,
                Some(actor),
                None,
                "peer.identity_read",
                &json!({"fingerprint": fingerprint, "key_id": key.key_id}),
            )
            .await?;
            println!("{fingerprint}\t{}", key.public_key);
            Ok(())
        }
        PeerAction::Ping { peer } => {
            let master = open_master_key(data_dir)?;
            let answer =
                crate::federation::send(pool, &master, &peer, &crate::federation::ping_body())
                    .await?;
            append_audit(
                pool,
                Some(actor),
                None,
                "peer.pinged",
                &json!({"peer": peer, "answer": answer.body}),
            )
            .await?;
            println!("{}", answer.body);
            Ok(())
        }
        PeerAction::Status { peer } => {
            let master = open_master_key(data_dir)?;
            let answer =
                crate::federation::send(pool, &master, &peer, &crate::federation::status_body())
                    .await?;
            append_audit(
                pool,
                Some(actor),
                None,
                "peer.status",
                &json!({"peer": peer, "answer": answer.body}),
            )
            .await?;
            println!("{}", answer.body);
            Ok(())
        }
        PeerAction::Run {
            peer,
            machine,
            cwd,
            argv,
        } => peer_run(data_dir, pool, actor, &peer, &machine, &cwd, &argv).await,
        PeerAction::Projects { peer } => {
            let master = open_master_key(data_dir)?;
            let answer =
                crate::federation::send(pool, &master, &peer, &crate::federation::projects_body())
                    .await?;
            append_audit(
                pool,
                Some(actor),
                None,
                "peer.projects",
                &json!({"peer": peer, "answer": answer.body}),
            )
            .await?;
            println!("{}", answer.body);
            Ok(())
        }
        PeerAction::Reviews { peer } => {
            let master = open_master_key(data_dir)?;
            let answer =
                crate::federation::send(pool, &master, &peer, &crate::federation::reviews_body())
                    .await?;
            append_audit(
                pool,
                Some(actor),
                None,
                "peer.reviews",
                &json!({"peer": peer, "answer": answer.body}),
            )
            .await?;
            println!("{}", answer.body);
            Ok(())
        }
        PeerAction::Overdue => peer_overdue(pool, actor).await,
        PeerAction::Resend => peer_resend(data_dir, pool, actor).await,
        PeerAction::Ask {
            peer,
            provider,
            models,
            purposes,
            summary,
            reason,
            task,
            lifetime,
        } => {
            peer_ask(
                data_dir, pool, actor, &peer, &provider, &models, &purposes, &summary, &reason,
                &task, lifetime,
            )
            .await
        }
        PeerAction::Tokens => peer_tokens(pool).await,
        PeerAction::Results { peer } => {
            for row in aerie_store::federation::results(pool, &peer).await? {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    row.origin_job,
                    row.remote_job.unwrap_or_else(|| "-".to_owned()),
                    row.status,
                    row.exit_code
                        .map(|code| code.to_string())
                        .unwrap_or_else(|| "-".to_owned()),
                    if row.truncated { "cut" } else { "whole" },
                    row.output_tail.trim_end().replace('\n', " ")
                );
            }
            Ok(())
        }
        PeerAction::Outbound { peer } => {
            for row in aerie_store::federation::outbound(pool, &peer).await? {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    row.origin_job,
                    row.remote_job.unwrap_or_else(|| "-".to_owned()),
                    row.kind,
                    if row.accepted { "accepted" } else { "refused" },
                    if row.answered { "answered" } else { "awaiting" },
                    row.detail.unwrap_or_else(|| "-".to_owned())
                );
            }
            Ok(())
        }
    }
}

/// Pairs one peer for a team, after checking the endpoint is a name this team reaches.
async fn peer_pair(
    pool: &sqlx::AnyPool,
    actor: &str,
    team: &str,
    endpoint: &str,
    public_key: &str,
    deadline: i64,
) -> Result<()> {
    let team_id = aerie_store::teams::resolve(pool, team).await?;
    // A peer is named and never addressed (ADR 0039): an address on a tailnet changes under
    // a machine, so a peer paired by one silently stops answering after a re-image.
    let endpoint = aerie_store::tailnet::require_magic_dns(endpoint)?;
    // When the team has a tailnet, the name must be inside it: a peer outside the team's
    // network is a peer that cannot be reached, and saying so now is better than a timeout.
    if let Some(tailnet) =
        aerie_store::tailnet::get(pool, aerie_store::tailnet::Scope::Team, &team_id).await?
    {
        let host = endpoint
            .trim_start_matches("https://")
            .split(':')
            .next()
            .unwrap_or_default();
        if !aerie_store::tailnet::within(host, &tailnet.dns_name) {
            return Err(AerieError::Invalid(format!(
                "{host:?} is not inside this team's network, {}; a peer of the team is \
                 named in that suffix",
                tailnet.dns_name
            )));
        }
    }
    let peer = aerie_store::federation::pair_with_deadline(
        pool, &team_id, &endpoint, public_key, actor, deadline,
    )
    .await?;
    append_audit(
        pool,
        Some(actor),
        None,
        "peer.paired",
        &json!({
            "peer": peer.id,
            "team_id": team_id,
            "endpoint": peer.endpoint,
            // The fingerprint and never the key: a fingerprint is what a person
            // reads out loud to confirm a pairing, and the key is long.
            "fingerprint": peer.fingerprint,
            "deadline_secs": peer.deadline_secs,
        }),
    )
    .await?;
    println!(
        "{}\t{}\t{}\t{} seconds",
        peer.id, peer.endpoint, peer.fingerprint, peer.deadline_secs
    );
    Ok(())
}

/// Prints what a pairing carries, refuses, and delegates.
fn peer_artifacts() -> Result<()> {
    for (artifact, mime) in [
        ("ping", "whether the peer is there"),
        ("status", "a count of its active machines and open jobs"),
        (
            "team.projects",
            "the names of the projects its paired team shares",
        ),
        (
            "team.reviews",
            "how the reviews of those projects stand, as counts",
        ),
        (
            "job.run",
            "a command it asks this installation to run, under policy",
        ),
        ("job.result", "the answer to that command"),
    ] {
        println!("carried\t{artifact}\t{mime}");
    }
    for (artifact, reason) in crate::federation::NOT_IMPLIED {
        println!("refused\t{artifact}\t{reason}");
    }
    for (operation, reason) in crate::federation::NOT_DELEGATED {
        println!("delegated\t{operation}\t{reason}");
    }
    Ok(())
}

/// Asks one peer to run a command, and records the answer.
async fn peer_run(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    actor: &str,
    peer: &str,
    machine: &str,
    cwd: &str,
    argv: &[String],
) -> Result<()> {
    let master = open_master_key(data_dir)?;
    // The identifier this side mints. It is not a job row: the work runs on the
    // peer, and a local row would be a job that never starts. It is what the
    // peer echoes back and what joins the two audit chains.
    let origin_job = uuid::Uuid::new_v4().to_string();
    let body = crate::federation::run_body(machine, cwd, argv, &origin_job)?;
    let answer = crate::federation::send(pool, &master, peer, &body).await?;
    let outbound = aerie_store::federation::record_outbound(
        pool,
        peer,
        &origin_job,
        "job.run",
        &body,
        &answer.body,
    )
    .await?;
    append_audit(
        pool,
        Some(actor),
        None,
        "peer.job_run",
        &json!({
            "peer": peer,
            "origin_job": origin_job,
            "remote_job": outbound.remote_job,
            "accepted": outbound.accepted,
            "refusal": outbound.detail,
        }),
    )
    .await?;
    match (&outbound.remote_job, &outbound.detail) {
        (Some(remote), _) => println!("{origin_job}\t{remote}"),
        (None, Some(refusal)) => println!("{origin_job}\trefused\t{refusal}"),
        // record_outbound refuses an answer that is neither, so this cannot be
        // reached; printing the identifier is still better than saying nothing.
        (None, None) => println!("{origin_job}"),
    }
    Ok(())
}

/// Reports the requests a peer has not answered, then sweeps them.
async fn peer_overdue(pool: &sqlx::AnyPool, actor: &str) -> Result<()> {
    let now = aerie_core::now_unix();
    // The list comes first. The sweep marks what it reports as reported, so asking for
    // overdue requests after it would print nothing — which is what this command did until
    // a run printed "0 reported" over an empty list.
    let late = aerie_store::federation::overdue(pool, now).await?;
    let reported = crate::federation::sweep(pool, now).await?;
    append_audit(
        pool,
        Some(actor),
        None,
        "peer.overdue_checked",
        &json!({"reported": reported, "listed": late.len()}),
    )
    .await?;
    for request in late {
        println!(
            "{}\t{}\t{}\t{} seconds of {}",
            request.origin_job,
            request.peer_hub_id,
            request.remote_job.unwrap_or_else(|| "-".to_owned()),
            now.saturating_sub(request.created_at),
            request.deadline_secs
        );
    }
    println!("{reported} reported");
    Ok(())
}

/// Sends the answers to delegated jobs that were never delivered.
async fn peer_resend(data_dir: &Path, pool: &sqlx::AnyPool, actor: &str) -> Result<()> {
    let master = open_master_key(data_dir)?;
    let (sent, refused, failures) = crate::federation::resend(pool, &master).await?;
    append_audit(
        pool,
        Some(actor),
        None,
        "peer.resend",
        &json!({"sent": sent, "refused": refused, "failures": failures}),
    )
    .await?;
    for failure in &failures {
        println!("{failure}");
    }
    println!("{sent} sent, {refused} refused, {} failed", failures.len());
    Ok(())
}

/// Asks one peer for a provider, and prints its answer.
#[allow(clippy::too_many_arguments)]
async fn peer_ask(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    actor: &str,
    peer: &str,
    provider: &str,
    models: &[String],
    purposes: &[String],
    summary: &str,
    reason: &str,
    task: &str,
    lifetime: i64,
) -> Result<()> {
    let ask = json!({
        "peer": peer,
        "provider": provider,
        "models": models,
        "purposes": purposes,
        "summary": summary,
        "reason": reason,
        "task": task,
        "expires_in": lifetime,
    });
    let answer = crate::collaboration::ask_peer(
        pool,
        actor,
        &serde_json::to_vec(&ask)
            .map_err(|error| AerieError::Invalid(format!("the ask: {error}")))?,
        Some(data_dir),
    )
    .await?;
    if answer.status != 200 {
        return Err(AerieError::Invalid(
            answer.body["error"]["message"]
                .as_str()
                .unwrap_or("the peer request was refused")
                .to_owned(),
        ));
    }
    println!("{}", answer.body);
    Ok(())
}

/// Prints the provider tokens this hub holds for its peers.
async fn peer_tokens(pool: &sqlx::AnyPool) -> Result<()> {
    for token in aerie_store::peer_tokens::active(pool, aerie_core::now_unix()).await? {
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}",
            token.provider,
            token.peer_fingerprint,
            token.models.join(","),
            if token.purposes.is_empty() {
                "every".to_owned()
            } else {
                token.purposes.join(",")
            },
            token.expires_at,
            token.grant_id
        );
    }
    Ok(())
}

/// Resolves a member by membership identifier or account name, in any team.
async fn resolve_any_member(pool: &sqlx::AnyPool, member_or_name: &str) -> Result<String> {
    let found: Option<String> = sqlx::query_scalar(
        "SELECT m.id FROM team_members m JOIN users u ON u.id = m.user_id \
         WHERE m.status = 'active' AND (m.id = $1 OR u.username = $1) \
         ORDER BY m.joined_at LIMIT 1",
    )
    .bind(member_or_name)
    .fetch_optional(pool)
    .await?;
    found.ok_or_else(|| {
        AerieError::Invalid(format!(
            "{member_or_name:?} is not an active member of any team"
        ))
    })
}

/// Adds, lists, or disables a stored model provider.
///
/// The credential arrives on standard input and is sealed with the master key
/// before it is stored, so a database copy holds no plaintext key. The row itself
/// is what a grant will point at.
async fn run_provider_rows(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    action: ProviderAction,
    actor: &str,
) -> Result<()> {
    let ctx = ProviderCtx {
        data_dir,
        pool,
        actor,
    };
    match action {
        ProviderAction::Add {
            name,
            kind,
            reasoning_dialect,
            base_url,
            models,
            credential_stdin,
        } => {
            provider_rows_add(
                &ctx,
                name,
                kind,
                reasoning_dialect,
                base_url,
                models,
                credential_stdin,
            )
            .await
        }
        ProviderAction::List => {
            for provider in aerie_store::providers::list(pool, Some(actor)).await? {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    provider.name,
                    provider.kind.as_str(),
                    provider.reasoning.as_str(),
                    provider.base_url,
                    provider.models.join(","),
                    if provider.enabled {
                        "enabled"
                    } else {
                        "disabled"
                    }
                );
            }
            Ok(())
        }
        ProviderAction::Disable { name } => {
            aerie_store::providers::set_enabled(pool, Some(actor), &name, false).await?;
            append_audit(
                pool,
                Some(actor),
                None,
                "provider.disabled",
                &json!({"provider": name}),
            )
            .await?;
            println!("{name} disabled");
            Ok(())
        }
        ProviderAction::Grant {
            name,
            team,
            member,
            models,
            purposes,
            tokens_per_day,
            tokens_per_month,
            micros_per_month,
            lifetime,
        } => {
            provider_rows_grant(
                &ctx,
                ProviderGrant {
                    name,
                    team,
                    member,
                    models,
                    purposes,
                    tokens_per_day,
                    tokens_per_month,
                    micros_per_month,
                    lifetime,
                },
            )
            .await
        }
        ProviderAction::Ledger { month } => provider_rows_ledger(&ctx, month).await,
        ProviderAction::Grants => {
            for grant in aerie_store::grants::granted(pool, actor).await? {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    grant.id,
                    grant.grantee_team_id.as_deref().unwrap_or("-"),
                    grant.grantee_member_id.as_deref().unwrap_or("-"),
                    grant.models.join(","),
                    grant.expires_at,
                    if grant.revoked { "revoked" } else { "active" }
                );
            }
            Ok(())
        }
        ProviderAction::Revoke { grant } => {
            aerie_store::grants::revoke(pool, actor, &grant).await?;
            append_audit(
                pool,
                Some(actor),
                None,
                "provider.grant_revoked",
                &json!({"grant": grant}),
            )
            .await?;
            println!("{grant} revoked");
            Ok(())
        }
        ProviderAction::Price {
            name,
            model,
            input_micros_per_million,
            output_micros_per_million,
            discount_percent,
            discount_until,
            free,
            source,
            confidence,
        } => {
            provider_rows_price(
                &ctx,
                ProviderPrice {
                    name,
                    model,
                    input_micros_per_million,
                    output_micros_per_million,
                    discount_percent,
                    discount_until,
                    free,
                    source,
                    confidence,
                },
            )
            .await
        }
        ProviderAction::Requirement { action } => provider_rows_requirement(&ctx, action).await,
        ProviderAction::Traits { action } => provider_rows_traits(&ctx, action).await,
        ProviderAction::Fit { action } => provider_rows_fit(&ctx, action).await,
        ProviderAction::Anomalies { day, record } => {
            provider_rows_anomalies(&ctx, day, record).await
        }
        ProviderAction::Role { action } => provider_rows_role(&ctx, action).await,
        ProviderAction::Reasoning { action } => provider_rows_reasoning(&ctx, action).await,
        ProviderAction::Header { action } => provider_rows_header(&ctx, action).await,
        ProviderAction::Key { action } => provider_rows_key(&ctx, action).await,
        ProviderAction::Rightsize {
            model,
            provider,
            purpose,
            tokens_in,
            tokens_out,
            task_class,
        } => {
            provider_rows_rightsize(
                &ctx, model, provider, purpose, tokens_in, tokens_out, task_class,
            )
            .await
        }
        ProviderAction::Residency { action } => provider_rows_residency(&ctx, action).await,
        ProviderAction::Route {
            purpose,
            tokens_in,
            tokens_out,
            region,
            no_training,
            capabilities,
            min_quality,
            latency,
            no_pin,
        } => {
            provider_rows_route(
                &ctx,
                ProviderRoute {
                    purpose,
                    tokens_in,
                    tokens_out,
                    region,
                    no_training,
                    capabilities,
                    min_quality,
                    latency,
                    no_pin,
                },
            )
            .await
        }
        ProviderAction::Test { .. } => Err(AerieError::Invalid(
            "a provider test opens no store".to_owned(),
        )),
    }
}

/// The three values every provider action reaches for.
struct ProviderCtx<'a> {
    data_dir: &'a std::path::Path,
    pool: &'a sqlx::AnyPool,
    actor: &'a str,
}

async fn provider_rows_add(
    ctx: &ProviderCtx<'_>,
    name: String,
    kind: String,
    reasoning_dialect: String,
    base_url: String,
    models: Vec<String>,
    credential_stdin: bool,
) -> Result<()> {
    let kind = aerie_store::providers::Kind::parse(&kind).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{kind:?} is not a provider kind; use {}",
            aerie_store::providers::Kind::names()
        ))
    })?;
    let reasoning = aerie_store::providers::ReasoningDialect::parse(&reasoning_dialect)
        .ok_or_else(|| {
            AerieError::Invalid(format!(
                "{reasoning_dialect:?} is not a reasoning dialect; use {}",
                aerie_store::providers::ReasoningDialect::names()
            ))
        })?;
    let sealed = if credential_stdin {
        let master = open_master_key(ctx.data_dir)?;
        let mut credential = String::new();
        std::io::stdin()
            .read_to_string(&mut credential)
            .map_err(|e| AerieError::Invalid(format!("read the credential: {e}")))?;
        let trimmed = credential.trim();
        if trimmed.is_empty() {
            return Err(AerieError::Invalid(
                "the credential is empty; pipe it on standard input".to_owned(),
            ));
        }
        aerie_store::secret_store::SecretStore::new(&master)?.seal(trimmed)?
    } else {
        String::new()
    };
    let id = aerie_store::providers::add(
        ctx.pool,
        Some(ctx.actor),
        &name,
        kind,
        reasoning,
        &base_url,
        &sealed,
        &models,
    )
    .await?;
    append_audit(
        ctx.pool,
        Some(ctx.actor),
        None,
        "provider.added",
        &json!({"provider": name, "provider_id": id, "kind": kind.as_str(),
                "reasoning": reasoning.as_str()}),
    )
    .await?;
    println!("{id}\t{name}");
    Ok(())
}

/// The fields of `provider grant`, gathered so the arm passes one value.
struct ProviderGrant {
    name: String,
    team: Option<String>,
    member: Option<String>,
    models: Vec<String>,
    purposes: Vec<String>,
    tokens_per_day: Option<i64>,
    tokens_per_month: Option<i64>,
    micros_per_month: Option<i64>,
    lifetime: i64,
}

async fn provider_rows_grant(ctx: &ProviderCtx<'_>, grant: ProviderGrant) -> Result<()> {
    let ProviderGrant {
        name,
        team,
        member,
        models,
        purposes,
        tokens_per_day,
        tokens_per_month,
        micros_per_month,
        lifetime,
    } = grant;
    let mut purposes_parsed = Vec::new();
    for purpose in &purposes {
        purposes_parsed.push(aerie_store::grants::Purpose::parse(purpose).ok_or_else(|| {
            AerieError::Invalid(format!(
                "{purpose:?} is not a purpose; use verification, cheap-subtask, \
                     summarization, or general"
            ))
        })?);
    }
    let grantee = match (team.as_deref(), member.as_deref()) {
        (Some(team), None) => {
            aerie_store::grants::Grantee::Team(&aerie_store::teams::resolve(ctx.pool, team).await?)
        }
        (None, Some(member)) => {
            aerie_store::grants::Grantee::Member(&resolve_any_member(ctx.pool, member).await?)
        }
        _ => {
            return Err(AerieError::Invalid(
                "name a team or a member, and only one".to_owned(),
            ));
        }
    };
    let caps = aerie_store::grants::Caps {
        tokens_per_day,
        tokens_per_month,
        micros_per_month,
    };
    let id = aerie_store::grants::grant(
        ctx.pool,
        &aerie_store::grants::NewGrant {
            grantor: ctx.actor,
            provider_name: &name,
            grantee,
            models: &models,
            purposes: &purposes_parsed,
            caps,
            expires_at: aerie_core::now_unix() + lifetime,
        },
    )
    .await?;
    append_audit(
        ctx.pool,
        Some(ctx.actor),
        None,
        "provider.granted",
        &json!({
            "provider": name,
            "grant": id,
            "models": models,
            "purposes": purposes,
        }),
    )
    .await?;
    println!("{id}\t{name}");
    Ok(())
}

async fn provider_rows_ledger(ctx: &ProviderCtx<'_>, month: Option<String>) -> Result<()> {
    let month = match month {
        Some(month) => month,
        None => chrono_month(aerie_core::now_unix()),
    };
    if !is_month(&month) {
        return Err(AerieError::Invalid(format!(
            "{month:?} is not a month; use YYYY-MM"
        )));
    }
    let rows = aerie_store::grants::reconcile(ctx.pool, &format!("{month}-01")).await?;
    if rows.is_empty() {
        println!("no call was charged in {month}");
    }
    for row in rows {
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}",
            row.caller, row.provider, row.model, row.calls, row.tokens, row.cost_micros
        );
    }
    Ok(())
}

/// The fields of `provider price`, gathered so the arm passes one value.
struct ProviderPrice {
    name: String,
    model: String,
    input_micros_per_million: i64,
    output_micros_per_million: i64,
    discount_percent: i64,
    discount_until: Option<i64>,
    free: bool,
    source: Option<String>,
    confidence: String,
}

async fn provider_rows_price(ctx: &ProviderCtx<'_>, price: ProviderPrice) -> Result<()> {
    let ProviderPrice {
        name,
        model,
        input_micros_per_million,
        output_micros_per_million,
        discount_percent,
        discount_until,
        free,
        source,
        confidence,
    } = price;
    let confidence = aerie_store::prices::Confidence::parse(&confidence).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{confidence:?} is not a confidence; use reported, published, or unknown"
        ))
    })?;
    let provider = aerie_store::providers::resolve(ctx.pool, Some(ctx.actor), &name).await?;
    aerie_store::prices::set(
        ctx.pool,
        &provider.id,
        &model,
        aerie_store::prices::Price {
            input_micros_per_million,
            output_micros_per_million,
            discount_percent,
            free,
            discount_until,
            source: source.clone(),
            confidence,
        },
    )
    .await?;
    append_audit(
        ctx.pool,
        Some(ctx.actor),
        None,
        "provider.priced",
        &json!({
            "provider": name,
            "model": model,
            "input_micros_per_million": input_micros_per_million,
            "output_micros_per_million": output_micros_per_million,
            "discount_percent": discount_percent,
            "discount_until": discount_until,
            "free": free,
            "confidence": confidence.as_str(),
        }),
    )
    .await?;
    println!("{name}\t{model}\tpriced");
    Ok(())
}

async fn provider_rows_requirement(ctx: &ProviderCtx<'_>, action: RequirementAction) -> Result<()> {
    match action {
        RequirementAction::Set {
            region,
            no_training,
            capabilities,
            min_quality,
            max_latency,
        } => {
            provider_rows_requirement_set(
                ctx,
                region,
                no_training,
                capabilities,
                min_quality,
                max_latency,
            )
            .await
        }
        RequirementAction::Show => provider_rows_requirement_show(ctx).await,
        RequirementAction::Clear => provider_rows_requirement_clear(ctx).await,
    }
}

async fn provider_rows_requirement_set(
    ctx: &ProviderCtx<'_>,
    region: Option<String>,
    no_training: bool,
    capabilities: Vec<String>,
    min_quality: i64,
    max_latency: Option<String>,
) -> Result<()> {
    let max_latency = match max_latency {
        Some(text) => Some(
            aerie_store::model_fit::Latency::parse(&text).ok_or_else(|| {
                AerieError::Invalid(format!(
                    "{text:?} is not a latency class; use fast, standard, or slow"
                ))
            })?,
        ),
        None => None,
    };
    let policy = aerie_store::settings::RequirementPolicy {
        region,
        no_training,
        capabilities,
        min_quality,
        max_latency,
    };
    aerie_store::settings::set_requirement(ctx.pool, &policy).await?;
    append_audit(
        ctx.pool,
        Some(ctx.actor),
        None,
        "provider.requirement",
        &policy.to_json(),
    )
    .await?;
    println!("{}", policy.to_json());
    Ok(())
}

async fn provider_rows_requirement_show(ctx: &ProviderCtx<'_>) -> Result<()> {
    let policy = aerie_store::settings::requirement(ctx.pool).await?;
    println!("{}", policy.to_json());
    Ok(())
}

async fn provider_rows_requirement_clear(ctx: &ProviderCtx<'_>) -> Result<()> {
    let empty = aerie_store::settings::RequirementPolicy::default();
    aerie_store::settings::set_requirement(ctx.pool, &empty).await?;
    append_audit(
        ctx.pool,
        Some(ctx.actor),
        None,
        "provider.requirement",
        &empty.to_json(),
    )
    .await?;
    println!("cleared");
    Ok(())
}

async fn provider_rows_traits(ctx: &ProviderCtx<'_>, action: TraitsAction) -> Result<()> {
    match action {
        TraitsAction::Set {
            provider,
            model,
            capabilities,
            quality,
            latency,
        } => provider_rows_traits_set(ctx, provider, model, capabilities, quality, latency).await,
        TraitsAction::Show { provider, model } => {
            provider_rows_traits_show(ctx, provider, model).await
        }
        TraitsAction::List => provider_rows_traits_list(ctx).await,
    }
}

async fn provider_rows_traits_set(
    ctx: &ProviderCtx<'_>,
    provider: String,
    model: String,
    capabilities: Vec<String>,
    quality: i64,
    latency: String,
) -> Result<()> {
    let row = aerie_store::providers::resolve(ctx.pool, Some(ctx.actor), &provider).await?;
    let latency = aerie_store::model_fit::Latency::parse(&latency).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{latency:?} is not a latency class; use fast, standard, or slow"
        ))
    })?;
    aerie_store::model_fit::set_traits(
        ctx.pool,
        &row.id,
        &model,
        &aerie_store::model_fit::Traits {
            capabilities: capabilities.clone(),
            quality,
            latency,
        },
    )
    .await?;
    append_audit(
        ctx.pool,
        Some(ctx.actor),
        None,
        "provider.traits_recorded",
        &json!({
            "provider": provider,
            "model": model,
            "capabilities": capabilities,
            "quality": quality,
            "latency": latency.as_str(),
        }),
    )
    .await?;
    println!("{provider}\t{model}\trecorded");
    Ok(())
}

async fn provider_rows_traits_show(
    ctx: &ProviderCtx<'_>,
    provider: String,
    model: String,
) -> Result<()> {
    let row = aerie_store::providers::resolve(ctx.pool, Some(ctx.actor), &provider).await?;
    match aerie_store::model_fit::traits_of(ctx.pool, &row.id, &model).await? {
        Some(traits) => println!(
            "{provider}\t{model}\t{}\t{}\t{}",
            traits.quality,
            traits.latency.as_str(),
            traits.capabilities.join(",")
        ),
        None => println!("{provider}\t{model}\tnone\tno traits recorded"),
    }
    Ok(())
}

async fn provider_rows_traits_list(ctx: &ProviderCtx<'_>) -> Result<()> {
    for (provider, model, quality, capabilities, latency) in
        aerie_store::model_fit::all_traits(ctx.pool).await?
    {
        println!("{provider}\t{model}\t{quality}\t{latency}\t{capabilities}");
    }
    Ok(())
}

async fn provider_rows_fit(ctx: &ProviderCtx<'_>, action: FitAction) -> Result<()> {
    match action {
        FitAction::Pin {
            scope,
            scope_id,
            provider,
            model,
        } => provider_rows_fit_pin(ctx, scope, scope_id, provider, model).await,
        FitAction::Pins => provider_rows_fit_pins(ctx).await,
        FitAction::Unpin { scope, scope_id } => provider_rows_fit_unpin(ctx, scope, scope_id).await,
        FitAction::Prefer {
            scope,
            scope_id,
            task_class,
            decision,
        } => provider_rows_fit_prefer(ctx, scope, scope_id, task_class, decision).await,
        FitAction::Preference { task_class } => provider_rows_fit_preference(ctx, task_class).await,
    }
}

async fn provider_rows_fit_pin(
    ctx: &ProviderCtx<'_>,
    scope: String,
    scope_id: Option<String>,
    provider: String,
    model: String,
) -> Result<()> {
    let scope = aerie_store::model_fit::Scope::parse(&scope).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{scope:?} is not a scope; use installation, user, or project"
        ))
    })?;
    let scope_id = match (scope, scope_id.as_deref()) {
        (aerie_store::model_fit::Scope::Installation, _) => String::new(),
        (_, Some(id)) => id.to_owned(),
        (_, None) => {
            return Err(AerieError::Invalid(
                "name the scope identifier for a user or project pin".to_owned(),
            ));
        }
    };
    aerie_store::model_fit::set_pin(ctx.pool, scope, &scope_id, &provider, &model).await?;
    append_audit(
        ctx.pool,
        Some(ctx.actor),
        None,
        "provider.pinned",
        &json!({
            "scope": scope.as_str(),
            "scope_id": scope_id,
            "provider": provider,
            "model": model,
        }),
    )
    .await?;
    println!("{}\t{scope_id}\t{provider}\t{model}", scope.as_str());
    Ok(())
}

async fn provider_rows_fit_pins(ctx: &ProviderCtx<'_>) -> Result<()> {
    for (scope, scope_id, pin) in aerie_store::model_fit::pins(ctx.pool).await? {
        println!("{scope}\t{scope_id}\t{}\t{}", pin.provider, pin.model);
    }
    Ok(())
}

async fn provider_rows_fit_unpin(
    ctx: &ProviderCtx<'_>,
    scope: String,
    scope_id: Option<String>,
) -> Result<()> {
    let scope = aerie_store::model_fit::Scope::parse(&scope).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{scope:?} is not a scope; use installation, user, or project"
        ))
    })?;
    let scope_id = match (scope, scope_id.as_deref()) {
        (aerie_store::model_fit::Scope::Installation, _) => "",
        (_, Some(id)) => id,
        (_, None) => {
            return Err(AerieError::Invalid(
                "name the scope identifier for a user or project pin".to_owned(),
            ));
        }
    };
    aerie_store::model_fit::clear_pin(ctx.pool, scope, scope_id).await?;
    println!("{}\t{scope_id}\tunpinned", scope.as_str());
    Ok(())
}

async fn provider_rows_fit_prefer(
    ctx: &ProviderCtx<'_>,
    scope: String,
    scope_id: Option<String>,
    task_class: String,
    decision: String,
) -> Result<()> {
    let scope = aerie_store::model_fit::Scope::parse(&scope).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{scope:?} is not a scope; use installation, user, or project"
        ))
    })?;
    let decision = aerie_store::model_fit::Preference::parse(&decision).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{decision:?} is not an answer; use allow, allow-always, deny, or \
             deny-always"
        ))
    })?;
    let scope_id = match (scope, scope_id.as_deref()) {
        (aerie_store::model_fit::Scope::Installation, _) => String::new(),
        (_, Some(id)) => id.to_owned(),
        (_, None) => ctx.actor.to_owned(),
    };
    aerie_store::model_fit::remember(ctx.pool, scope, &scope_id, &task_class, decision).await?;
    append_audit(
        ctx.pool,
        Some(ctx.actor),
        None,
        "provider.preference",
        &json!({
            "scope": scope.as_str(),
            "scope_id": scope_id,
            "task_class": task_class,
            "decision": decision.as_str(),
        }),
    )
    .await?;
    println!("{task_class}\t{}", decision.as_str());
    Ok(())
}

async fn provider_rows_fit_preference(ctx: &ProviderCtx<'_>, task_class: String) -> Result<()> {
    let preference =
        aerie_store::model_fit::preference_for(ctx.pool, ctx.actor, None, &task_class).await?;
    match preference {
        Some(preference) => println!("{task_class}\t{}", preference.as_str()),
        None => println!("{task_class}\tnone"),
    }
    Ok(())
}

async fn provider_rows_anomalies(
    ctx: &ProviderCtx<'_>,
    day: Option<String>,
    record: bool,
) -> Result<()> {
    let day = day.unwrap_or_else(|| utc_day(aerie_core::now_unix()));
    if record {
        for anomaly in aerie_store::cost_anomaly::sweep(ctx.pool, &day).await? {
            append_audit(
                ctx.pool,
                Some(ctx.actor),
                None,
                "cost.anomaly",
                &json!({
                    "provider": anomaly.provider,
                    "day": anomaly.day,
                    "spent_micros": anomaly.spent_micros,
                    "baseline_micros": anomaly.baseline_micros,
                    "ratio_percent": anomaly.ratio_percent,
                }),
            )
            .await?;
            println!("{}", anomaly.summary());
        }
        return Ok(());
    }
    let rows = aerie_store::cost_anomaly::reports(ctx.pool, &day).await?;
    if rows.is_empty() {
        println!("no cost anomaly is recorded for {day}");
    }
    for row in rows {
        println!(
            "{}\t{}\t{}\t{}\t{}",
            row.day, row.provider, row.spent_micros, row.baseline_micros, row.ratio_percent
        );
    }
    Ok(())
}

async fn provider_rows_role(ctx: &ProviderCtx<'_>, action: RoleAction) -> Result<()> {
    match action {
        RoleAction::Set {
            role,
            provider,
            model,
        } => provider_rows_role_set(ctx, role, provider, model).await,
        RoleAction::List => provider_rows_role_list(ctx).await,
        RoleAction::Clear { role } => provider_rows_role_clear(ctx, role).await,
    }
}

async fn provider_rows_role_set(
    ctx: &ProviderCtx<'_>,
    role: String,
    provider: String,
    model: String,
) -> Result<()> {
    let role = aerie_store::model_roles::Role::parse(&role).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{role:?} is not a role; use planner, worker, or utility"
        ))
    })?;
    aerie_store::model_roles::set_for(ctx.pool, Some(ctx.actor), role, &provider, &model).await?;
    println!("{} is {provider}/{model}", role.as_str());
    Ok(())
}

async fn provider_rows_role_list(ctx: &ProviderCtx<'_>) -> Result<()> {
    let roles = aerie_store::model_roles::list(ctx.pool).await?;
    if roles.is_empty() {
        println!("no model role is chosen; the router decides every call");
    }
    for assignment in roles {
        println!(
            "{}\t{}\t{}",
            assignment.role.as_str(),
            assignment.provider,
            assignment.model
        );
    }
    Ok(())
}

async fn provider_rows_role_clear(ctx: &ProviderCtx<'_>, role: String) -> Result<()> {
    let role = aerie_store::model_roles::Role::parse(&role).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{role:?} is not a role; use planner, worker, or utility"
        ))
    })?;
    if aerie_store::model_roles::clear(ctx.pool, role).await? {
        println!("{} is cleared; the router decides it again", role.as_str());
    } else {
        println!("{} had no choice to clear", role.as_str());
    }
    Ok(())
}

async fn provider_rows_reasoning(ctx: &ProviderCtx<'_>, action: ReasoningAction) -> Result<()> {
    match action {
        ReasoningAction::Set {
            provider,
            model,
            levels,
            default,
            mandatory,
            tool_levels,
        } => {
            let row = aerie_store::providers::resolve(ctx.pool, Some(ctx.actor), &provider).await?;
            let levels = aerie_store::provider_model_reasoning::Level::parse_list(&levels)?;
            let default_level = match default {
                Some(text) => aerie_store::provider_model_reasoning::Level::parse(&text)
                    .ok_or_else(|| {
                        AerieError::Invalid(format!(
                            "{text:?} is not a reasoning level; use {}",
                            aerie_store::provider_model_reasoning::Level::names()
                        ))
                    })?,
                None => levels[0],
            };
            let tool_levels = match tool_levels {
                Some(text) => Some(aerie_store::provider_model_reasoning::Level::parse_list(
                    &text,
                )?),
                None => None,
            };
            let record = aerie_store::provider_model_reasoning::put(
                ctx.pool,
                &aerie_store::provider_model_reasoning::NewRecord {
                    provider_id: row.id.clone(),
                    model: model.clone(),
                    levels,
                    default_level,
                    mandatory,
                    tool_levels,
                    source: aerie_store::provider_model_reasoning::Source::Operator,
                },
            )
            .await?;
            append_audit(
                ctx.pool,
                Some(ctx.actor),
                None,
                "provider.reasoning.set",
                &json!({
                    "provider": row.name,
                    "provider_id": row.id,
                    "model": model,
                    "levels": record.levels.iter().map(|level| level.as_str()).collect::<Vec<_>>(),
                    "default_level": record.default_level.as_str(),
                    "mandatory": record.mandatory,
                    "tool_levels": record.tool_levels.map(|levels| {
                        levels.iter().map(|level| level.as_str()).collect::<Vec<_>>()
                    }),
                }),
            )
            .await?;
            println!(
                "{} {}: {} (default {}, {})",
                row.name,
                record.model,
                record
                    .levels
                    .iter()
                    .map(|level| level.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
                record.default_level.as_str(),
                if record.mandatory {
                    "mandatory"
                } else {
                    "optional"
                }
            );
        }
        ReasoningAction::List { provider } => {
            let row = aerie_store::providers::resolve(ctx.pool, Some(ctx.actor), &provider).await?;
            let records = aerie_store::provider_model_reasoning::list(ctx.pool, &row.id).await?;
            if records.is_empty() {
                println!(
                    "{} has no reasoning rows; discovery or the catalog decides",
                    row.name
                );
            }
            for record in records {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    row.name,
                    record.model,
                    record
                        .levels
                        .iter()
                        .map(|level| level.as_str())
                        .collect::<Vec<_>>()
                        .join(","),
                    record.default_level.as_str(),
                    if record.mandatory {
                        "mandatory"
                    } else {
                        "optional"
                    },
                    record.source.as_str()
                );
            }
        }
        ReasoningAction::Clear { provider, model } => {
            let row = aerie_store::providers::resolve(ctx.pool, Some(ctx.actor), &provider).await?;
            let removed =
                aerie_store::provider_model_reasoning::remove(ctx.pool, &row.id, &model).await?;
            append_audit(
                ctx.pool,
                Some(ctx.actor),
                None,
                "provider.reasoning.clear",
                &json!({"provider": row.name, "provider_id": row.id, "model": model}),
            )
            .await?;
            if removed {
                println!(
                    "{} {} is cleared; discovery or the catalog decides",
                    row.name, model
                );
            } else {
                println!("{} {} had no row to clear", row.name, model);
            }
        }
    }
    Ok(())
}

async fn provider_rows_header(ctx: &ProviderCtx<'_>, action: HeaderAction) -> Result<()> {
    match action {
        HeaderAction::Set {
            provider,
            header,
            value_stdin,
        } => provider_rows_header_set(ctx, provider, header, value_stdin).await,
        HeaderAction::List { provider } => provider_rows_header_list(ctx, provider).await,
        HeaderAction::Remove { provider, header } => {
            provider_rows_header_remove(ctx, provider, header).await
        }
    }
}

async fn provider_rows_header_set(
    ctx: &ProviderCtx<'_>,
    provider: String,
    header: String,
    value_stdin: bool,
) -> Result<()> {
    if !value_stdin {
        return Err(AerieError::Invalid(
            "pipe the value on standard input with --value-stdin".to_owned(),
        ));
    }
    let mut value = String::new();
    std::io::stdin()
        .read_to_string(&mut value)
        .map_err(|e| AerieError::Invalid(format!("read the header value: {e}")))?;
    let value = value.trim_end_matches(['\r', '\n']);
    if value.is_empty() {
        return Err(AerieError::Invalid(
            "the header value is empty; pipe it on standard input".to_owned(),
        ));
    }
    let row = aerie_store::providers::resolve(ctx.pool, None, &provider).await?;
    let sealed = aerie_store::secret_store::SecretStore::new(&open_master_key(ctx.data_dir)?)?
        .seal(value)?;
    aerie_store::provider_headers::put(ctx.pool, &row.id, header.trim(), &sealed).await?;
    append_audit(
        ctx.pool,
        Some(ctx.actor),
        None,
        "provider.header_set",
        &json!({"provider": provider, "header": header.trim()}),
    )
    .await?;
    println!("{} carries the header {header}", row.name);
    Ok(())
}

async fn provider_rows_header_list(ctx: &ProviderCtx<'_>, provider: String) -> Result<()> {
    let row = aerie_store::providers::resolve(ctx.pool, None, &provider).await?;
    let names = aerie_store::provider_headers::list(ctx.pool, &row.id).await?;
    if names.is_empty() {
        println!("{} carries no extra headers", row.name);
    }
    for name in names {
        println!("{name}");
    }
    Ok(())
}

async fn provider_rows_header_remove(
    ctx: &ProviderCtx<'_>,
    provider: String,
    header: String,
) -> Result<()> {
    let row = aerie_store::providers::resolve(ctx.pool, None, &provider).await?;
    if aerie_store::provider_headers::remove(ctx.pool, &row.id, header.trim()).await? {
        append_audit(
            ctx.pool,
            Some(ctx.actor),
            None,
            "provider.header_removed",
            &json!({"provider": provider, "header": header.trim()}),
        )
        .await?;
        println!("{} no longer carries the header {header}", row.name);
    } else {
        println!("{} had no header {header}", row.name);
    }
    Ok(())
}

async fn provider_rows_key(ctx: &ProviderCtx<'_>, action: KeyPoolAction) -> Result<()> {
    match action {
        KeyPoolAction::Add {
            provider,
            label,
            credential_stdin,
            tokens_per_day,
            micros_per_month,
        } => {
            provider_rows_key_add(
                ctx,
                provider,
                label,
                credential_stdin,
                tokens_per_day,
                micros_per_month,
            )
            .await
        }
        KeyPoolAction::List { provider } => provider_rows_key_list(ctx, provider).await,
        KeyPoolAction::Enable { id } => provider_rows_key_enable(ctx, id).await,
        KeyPoolAction::Disable { id } => provider_rows_key_disable(ctx, id).await,
        KeyPoolAction::Quarantine {
            id,
            seconds,
            reason,
        } => provider_rows_key_quarantine(ctx, id, seconds, reason).await,
        KeyPoolAction::Clear { id } => provider_rows_key_clear(ctx, id).await,
        KeyPoolAction::Remove { id } => provider_rows_key_remove(ctx, id).await,
        KeyPoolAction::Usage { id, day } => provider_rows_key_usage(ctx, id, day).await,
    }
}

async fn provider_rows_key_add(
    ctx: &ProviderCtx<'_>,
    provider: String,
    label: String,
    credential_stdin: bool,
    tokens_per_day: i64,
    micros_per_month: i64,
) -> Result<()> {
    if !credential_stdin {
        return Err(AerieError::Invalid(
            "pipe the credential on standard input with --credential-stdin".to_owned(),
        ));
    }
    let row = aerie_store::providers::resolve(ctx.pool, None, &provider).await?;
    let mut credential = String::new();
    std::io::stdin()
        .read_to_string(&mut credential)
        .map_err(|e| AerieError::Invalid(format!("read the credential: {e}")))?;
    let credential = credential.trim();
    if credential.is_empty() {
        return Err(AerieError::Invalid(
            "the credential is empty; pipe it on standard input".to_owned(),
        ));
    }
    let sealed = aerie_store::secret_store::SecretStore::new(&open_master_key(ctx.data_dir)?)?
        .seal(credential)?;
    let key = aerie_store::provider_keys::add(
        ctx.pool,
        &row.id,
        &label,
        &sealed,
        tokens_per_day,
        micros_per_month,
    )
    .await?;
    append_audit(
        ctx.pool,
        Some(ctx.actor),
        None,
        "provider.key_added",
        &json!({
            "provider": provider,
            "key": key.id,
            "label": key.label,
            "tokens_per_day": key.tokens_per_day,
            "micros_per_month": key.micros_per_month,
        }),
    )
    .await?;
    println!("{} now has the key {:?} ({})", row.name, key.label, key.id);
    Ok(())
}

async fn provider_rows_key_list(ctx: &ProviderCtx<'_>, provider: String) -> Result<()> {
    let row = aerie_store::providers::resolve(ctx.pool, None, &provider).await?;
    let keys = aerie_store::provider_keys::list(ctx.pool, &row.id).await?;
    if keys.is_empty() {
        println!("{} uses its own credential; it has no key pool", row.name);
    }
    for key in keys {
        let state = if !key.enabled {
            "disabled".to_owned()
        } else if key.quarantined_until.is_some() {
            format!(
                "quarantined: {}",
                key.last_error.as_deref().unwrap_or("no reason recorded")
            )
        } else {
            "enabled".to_owned()
        };
        println!(
            "{}\t{}\t{}\t{} tokens/day\t{} micros/month",
            key.id, key.label, state, key.tokens_per_day, key.micros_per_month
        );
    }
    Ok(())
}

async fn provider_rows_key_enable(ctx: &ProviderCtx<'_>, id: String) -> Result<()> {
    let key = aerie_store::provider_keys::set_enabled(ctx.pool, &id, true).await?;
    println!("{} is enabled", key.label);
    Ok(())
}

async fn provider_rows_key_disable(ctx: &ProviderCtx<'_>, id: String) -> Result<()> {
    let key = aerie_store::provider_keys::set_enabled(ctx.pool, &id, false).await?;
    println!("{} is disabled and kept", key.label);
    Ok(())
}

async fn provider_rows_key_quarantine(
    ctx: &ProviderCtx<'_>,
    id: String,
    seconds: i64,
    reason: String,
) -> Result<()> {
    let key = aerie_store::provider_keys::quarantine(ctx.pool, &id, seconds, &reason).await?;
    append_audit(
        ctx.pool,
        Some(ctx.actor),
        None,
        "provider.key_quarantined",
        &json!({"key": key.id, "seconds": seconds, "reason": reason}),
    )
    .await?;
    println!("{} is quarantined for {seconds} seconds", key.label);
    Ok(())
}

async fn provider_rows_key_clear(ctx: &ProviderCtx<'_>, id: String) -> Result<()> {
    let key = aerie_store::provider_keys::clear_quarantine(ctx.pool, &id).await?;
    println!("{} is out of quarantine", key.label);
    Ok(())
}

async fn provider_rows_key_remove(ctx: &ProviderCtx<'_>, id: String) -> Result<()> {
    if aerie_store::provider_keys::remove(ctx.pool, &id).await? {
        append_audit(
            ctx.pool,
            Some(ctx.actor),
            None,
            "provider.key_removed",
            &json!({"key": id}),
        )
        .await?;
        println!("the key {id} was removed; its usage rows are kept");
    } else {
        println!("no key {id}");
    }
    Ok(())
}

async fn provider_rows_key_usage(
    ctx: &ProviderCtx<'_>,
    id: String,
    day: Option<String>,
) -> Result<()> {
    let day = day.unwrap_or_else(|| utc_day(aerie_core::now_unix()));
    let used = aerie_store::provider_keys::used(ctx.pool, &id, &day).await?;
    println!(
        "{}\t{} calls\t{} in\t{} out\t{} micros",
        day, used.calls, used.input_tokens, used.output_tokens, used.cost_micros
    );
    Ok(())
}

async fn provider_rows_rightsize(
    ctx: &ProviderCtx<'_>,
    model: String,
    provider: Option<String>,
    purpose: String,
    tokens_in: i64,
    tokens_out: i64,
    task_class: Option<String>,
) -> Result<()> {
    let purpose = aerie_store::grants::Purpose::parse(&purpose).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{purpose:?} is not a purpose; use verification, cheap-subtask, \
             summarization, or general"
        ))
    })?;
    let day = utc_day(aerie_core::now_unix());
    // A remembered "never" is an answer to the question, so it is answered before any
    // model is compared: suggesting one after the person said never is the behaviour that
    // makes a person stop reading suggestions.
    if let Some(class) = task_class.as_deref() {
        let remembered =
            aerie_store::model_fit::preference_for(ctx.pool, ctx.actor, None, class).await?;
        if remembered == Some(aerie_store::model_fit::Preference::DenyAlways) {
            return Err(AerieError::PolicyDenied(format!(
                "the operator answered deny-always for {class}; no suggestion is made"
            )));
        }
    }
    let admitted = aerie_store::routing::admitted(ctx.pool, ctx.actor, purpose, &day).await?;
    let provider = match provider {
        Some(name) => name,
        None => {
            // The current model's provider, when only one serves it.
            let mut serving = admitted
                .candidates
                .iter()
                .filter(|candidate| candidate.model == model)
                .map(|candidate| candidate.provider.clone());
            match (serving.next(), serving.next()) {
                (Some(name), None) => name,
                _ => {
                    return Err(AerieError::Invalid(format!(
                        "more than one provider serves {model:?}; name one with --provider"
                    )));
                }
            }
        }
    };
    let limits = aerie_store::routing::Limits {
        input_tokens: tokens_in,
        output_tokens: tokens_out,
        ..aeriestore_limits()
    };
    match aerie_store::routing::suggest(
        &admitted.candidates,
        &limits,
        &admitted.disabled,
        (&provider, &model),
    ) {
        Some(suggestion) => {
            println!(
                "{}\t{}\t{}\t{}\t{}\t{}",
                suggestion.provider,
                suggestion.model,
                suggestion.estimate_micros.unwrap_or(-1),
                suggestion.current_micros.unwrap_or(-1),
                suggestion.saving_micros().unwrap_or(-1),
                suggestion.reason.as_str()
            );
            Ok(())
        }
        None => {
            println!("no cheaper model can do this work");
            Ok(())
        }
    }
}

async fn provider_rows_residency(ctx: &ProviderCtx<'_>, action: ResidencyAction) -> Result<()> {
    match action {
        ResidencyAction::Set {
            name,
            region,
            no_training,
            retention,
            source,
        } => provider_rows_residency_set(ctx, name, region, no_training, retention, source).await,
        ResidencyAction::Show { name } => provider_rows_residency_show(ctx, name).await,
        ResidencyAction::List => provider_rows_residency_list(ctx).await,
        ResidencyAction::Clear { name } => provider_rows_residency_clear(ctx, name).await,
    }
}

async fn provider_rows_residency_set(
    ctx: &ProviderCtx<'_>,
    name: String,
    region: String,
    no_training: bool,
    retention: Option<String>,
    source: Option<String>,
) -> Result<()> {
    let provider = aerie_store::providers::resolve(ctx.pool, Some(ctx.actor), &name).await?;
    aerie_store::residency::set(
        ctx.pool,
        &provider.id,
        &aerie_store::residency::Record {
            region: region.clone(),
            no_training,
            retention_hint: retention,
            source: source.clone(),
        },
    )
    .await?;
    append_audit(
        ctx.pool,
        Some(ctx.actor),
        None,
        "provider.residency_recorded",
        &json!({
            "provider": name,
            "region": region,
            "no_training": no_training,
            "source": source,
        }),
    )
    .await?;
    println!("{name}\t{region}\trecorded");
    Ok(())
}

async fn provider_rows_residency_show(ctx: &ProviderCtx<'_>, name: String) -> Result<()> {
    let provider = aerie_store::providers::resolve(ctx.pool, Some(ctx.actor), &name).await?;
    match aerie_store::residency::get(ctx.pool, &provider.id).await? {
        Some(record) => {
            println!(
                "{}\t{}\t{}\t{}",
                name,
                record.region,
                if record.no_training {
                    "no-training"
                } else {
                    "trains"
                },
                record.retention_hint.as_deref().unwrap_or("-")
            );
        }
        None => println!("{name}\tnone\tno residency record"),
    }
    Ok(())
}

async fn provider_rows_residency_list(ctx: &ProviderCtx<'_>) -> Result<()> {
    for (name, record) in aerie_store::residency::list(ctx.pool).await? {
        println!(
            "{}\t{}\t{}\t{}",
            name,
            record.region,
            if record.no_training {
                "no-training"
            } else {
                "trains"
            },
            record.retention_hint.as_deref().unwrap_or("-")
        );
    }
    Ok(())
}

async fn provider_rows_residency_clear(ctx: &ProviderCtx<'_>, name: String) -> Result<()> {
    let provider = aerie_store::providers::resolve(ctx.pool, Some(ctx.actor), &name).await?;
    aerie_store::residency::clear(ctx.pool, &provider.id).await?;
    append_audit(
        ctx.pool,
        Some(ctx.actor),
        None,
        "provider.residency_cleared",
        &json!({"provider": name}),
    )
    .await?;
    println!("{name}\tcleared");
    Ok(())
}

/// The fields of `provider route`, gathered so the arm passes one value.
struct ProviderRoute {
    purpose: String,
    tokens_in: i64,
    tokens_out: i64,
    region: Option<String>,
    no_training: bool,
    capabilities: Vec<String>,
    min_quality: i64,
    latency: Option<String>,
    no_pin: bool,
}

async fn provider_rows_route(ctx: &ProviderCtx<'_>, route: ProviderRoute) -> Result<()> {
    let ProviderRoute {
        purpose,
        tokens_in,
        tokens_out,
        region,
        no_training,
        capabilities,
        min_quality,
        latency,
        no_pin,
    } = route;
    let max_latency = match latency {
        Some(text) => Some(
            aerie_store::model_fit::Latency::parse(&text).ok_or_else(|| {
                AerieError::Invalid(format!(
                    "{text:?} is not a latency class; use fast, standard, or slow"
                ))
            })?,
        ),
        None => None,
    };
    let purpose = aerie_store::grants::Purpose::parse(&purpose).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{purpose:?} is not a purpose; use verification, cheap-subtask, \
             summarization, or general"
        ))
    })?;
    if tokens_in < 0 || tokens_out < 0 {
        return Err(AerieError::Invalid(
            "the token counts of a call cannot be negative".to_owned(),
        ));
    }
    let day = utc_day(aerie_core::now_unix());
    let admitted = aerie_store::routing::admitted(ctx.pool, ctx.actor, purpose, &day).await?;
    // The installation's policy applies here exactly as it does to a chat call, and the
    // flags narrow it. This composition is why the command answers the same question the
    // product answers: a policy set with `provider requirement` and a route run without
    // flags must agree (plan §7.49.239).
    let policy = aerie_store::settings::requirement(ctx.pool).await?;
    let mut required = policy.capabilities.clone();
    for capability in &capabilities {
        if !required.contains(capability) {
            required.push(capability.clone());
        }
    }
    // A pin is the scope's request standing in front of the price comparison. It is read
    // here rather than passed, because the caller of a route is the person the pin applies
    // to and a flag would let a script disagree with the row.
    let pin = if no_pin {
        None
    } else {
        aerie_store::model_fit::pin_for(ctx.pool, ctx.actor, None).await?
    };
    let limits = aerie_store::routing::Limits {
        input_tokens: tokens_in,
        output_tokens: tokens_out,
        requirement: aerie_store::residency::Requirement {
            // A region is a place, not a list: a second one is not a narrower requirement,
            // it is an impossible one. The flag replaces the policy rather than joining it.
            region: region.clone().or(policy.region.clone()),
            no_training: no_training || policy.no_training,
        },
        capabilities: required,
        min_quality: min_quality.max(policy.min_quality),
        // A latency cap narrows: the flag can tighten the stored policy and cannot widen it.
        max_latency: match (max_latency, policy.max_latency) {
            (Some(flag), Some(stored)) => Some(flag.min(stored)),
            (flag, stored) => flag.or(stored),
        },
        pin,
    };
    let choice =
        match aerie_store::routing::choose(&admitted.candidates, &limits, &admitted.disabled) {
            Ok(choice) => choice,
            // A refusal that lists only what the choice excluded would hide the models the
            // grants refused before the choice was reached.
            Err(error) if admitted.refused.is_empty() => return Err(error),
            Err(error) => {
                return Err(AerieError::PolicyDenied(format!(
                    "{}; {}",
                    error.message(),
                    admitted.refused.join("; ")
                )));
            }
        };
    append_audit(
        ctx.pool,
        Some(ctx.actor),
        None,
        "routing.decided",
        &json!({
            "purpose": purpose.as_str(),
            "provider": choice.provider,
            "model": choice.model,
            "estimate_micros": choice.estimate_micros,
            "reason": choice.reason.as_str(),
            "input_tokens": tokens_in,
            "output_tokens": tokens_out,
            "refused": admitted.refused,
        }),
    )
    .await?;
    for line in &admitted.refused {
        eprintln!("refused\t{line}");
    }
    println!(
        "{}\t{}\t{}\t{}",
        choice.provider,
        choice.model,
        match choice.estimate_micros {
            Some(micros) => micros.to_string(),
            None => "unpriced".to_owned(),
        },
        choice.reason.as_str()
    );
    Ok(())
}

/// Sends one request to a provider and prints the reply.
async fn run_provider(action: ProviderAction) -> Result<()> {
    match action {
        ProviderAction::Test { base_url, model } => {
            let mut key = String::new();
            std::io::stdin()
                .read_to_string(&mut key)
                .map_err(|e| AerieError::Invalid(format!("read the provider key: {e}")))?;
            let end = key.trim_end_matches(['\n', '\r']).len();
            key.truncate(end);
            // A loopback provider may have no key — a local Ollama authenticates nothing — and
            // `validate` is what decides, so this only refuses a missing key where the endpoint is
            // remote.
            let config = aerie_llm::Config {
                base_url,
                api_key: aerie_llm::SecretKey::new(key),
                model,
                reasoning_effort: None,
                reasoning_dialect: aerie_llm::ReasoningDialect::OpenAi,
                tools: Vec::new(),
                headers: Vec::new(),
            };
            config.validate()?;
            let messages = [aerie_llm::Message::User {
                content: "Reply with the word ok.".to_owned(),
            }];
            let reply = aerie_llm::complete(&config, &messages).await?;
            println!("{reply}");
            Ok(())
        }
        // The store-backed actions are dispatched after the store opens; this
        // path exists for `provider test`, which needs no database.
        other => Err(AerieError::Invalid(format!(
            "{other:?} reads the store, so it does not run here"
        ))),
    }
}

/// Asks one question, prints the reply on standard output, and prints the
/// conversation identifier on standard error.
async fn run_ask(store: &Store, conversation: Option<String>, prompt: Vec<String>) -> Result<()> {
    let prompt = prompt.join(" ");
    if prompt.trim().is_empty() {
        return Err(AerieError::Invalid("the question is empty".to_owned()));
    }
    let owner = current_owner(store.pool()).await?;
    let owner_user_id = owner.user_id.to_string();
    let config = provider_config()?;
    let broker = crate::broker::Broker::new();
    let provider = crate::provider::Context {
        broker: &broker,
        key: crate::broker::InstanceKey::new("cli", "configured"),
        pace: crate::broker::Pace::default(),
        gate: None,
        config,
    };
    let context = crate::ask::Context {
        provider: &provider,
        pool: store.pool(),
        owner_user_id: &owner_user_id,
    };
    let conversation_id = crate::ask::resolve(
        store.pool(),
        &owner_user_id,
        conversation.as_deref(),
        &prompt,
    )
    .await?;
    eprintln!("{conversation_id}");
    let (reply, usage) = crate::ask::ask(&context, Some(conversation_id), prompt).await?;
    println!("{reply}");
    tracing::info!(
        input_tokens = usage.input_tokens,
        output_tokens = usage.output_tokens,
        "the turn used these tokens"
    );
    Ok(())
}

/// Proposes commands with the model and prints each decision.
///
/// The provider settings come from the same reader that `ask` uses. Without
/// `--execute`, one step is taken, printed, and nothing runs.
async fn run_plan(
    data_dir: &Path,
    store: &Store,
    machine: String,
    max_steps: u8,
    execute: bool,
    goal: Vec<String>,
) -> Result<()> {
    let goal = goal.join(" ");
    if goal.trim().is_empty() {
        return Err(AerieError::Invalid("the goal is empty".to_owned()));
    }
    let machine = aerie_core::MachineId::parse(&machine)?.to_string();
    let config = provider_config()?;
    let broker = crate::broker::Broker::new();
    let provider = crate::provider::Context {
        broker: &broker,
        key: crate::broker::InstanceKey::new("cli", "configured"),
        pace: crate::broker::Pace::default(),
        gate: None,
        config,
    };
    let context = crate::planner::Context {
        provider: &provider,
        pool: store.pool(),
        data_dir,
    };
    if execute {
        for step in crate::planner::run(&context, &goal, &machine, max_steps).await? {
            print_step(&step);
        }
    } else {
        let step = crate::planner::step(&context, &goal, &machine).await?;
        print_step(&step);
    }
    Ok(())
}

/// Prints one proposed command and its decision.
fn print_step(step: &crate::planner::Step) {
    if step.is_stop() {
        println!("stop: the planner has no further step");
    } else {
        println!(
            "{}: {} ({})",
            step.risk.label(),
            step.proposal.argv.join(" "),
            step.proposal.reason
        );
    }
}

/// Reads the provider settings for the listener, or returns none.
///
/// A hub also serves the user interface, the health check, and the webhooks, and
/// none of those need a model. A listener therefore starts without one, and a model
/// request answers that no provider is configured.
fn provider_config_or_none() -> Result<Option<aerie_llm::Config>> {
    let configured = !std::env::var("AERIE_BASE_URL")
        .unwrap_or_default()
        .trim()
        .is_empty()
        || !std::env::var("AERIE_MODEL")
            .unwrap_or_default()
            .trim()
            .is_empty()
        || !std::env::var("AERIE_API_KEY")
            .unwrap_or_default()
            .trim()
            .is_empty();
    if !configured {
        return Ok(None);
    }
    provider_config().map(Some)
}

/// Reads the installation's model provider, when the environment names none.
///
/// The provider row is what the first-run wizard writes. This is the only place the hub opens its
/// sealed credential for the chat path, and it happens once at startup: a hub that changed its
/// provider is restarted, which is what an environment variable would have needed too.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails, [`AerieError::Config`] when the provider
/// cannot be opened, and whatever [`aerie_llm::Config::validate`] refuses.
async fn store_provider_config(
    store: &Store,
    data_dir: &std::path::Path,
) -> Result<Option<aerie_llm::Config>> {
    // The provider this installation chose, which is the same one the window shows and a request
    // without a pin goes to (`providers::active`). Name order was a second, disagreeing answer.
    let Some(provider) = aerie_store::providers::active(store.pool()).await? else {
        return Ok(None);
    };
    let sealed =
        aerie_store::providers::sealed_credential(store.pool(), None, &provider.name).await?;
    let key = match sealed {
        Some(sealed) if !sealed.trim().is_empty() => {
            open_master(data_dir)?.open(&sealed)?.expose().to_owned()
        }
        _ => String::new(),
    };
    let Some(model) = provider.models.first().cloned() else {
        return Err(AerieError::Config(format!(
            "the provider {:?} serves no model, so the hub cannot answer",
            provider.name
        )));
    };
    let reasoning_effort =
        crate::reasoning::resolve(store.pool(), &provider.id, &model, None, false).await?;
    let config = aerie_llm::Config {
        base_url: provider.base_url.clone(),
        api_key: aerie_llm::SecretKey::new(key),
        model,
        reasoning_effort,
        reasoning_dialect: crate::provider_config::client_dialect(provider.reasoning),
        tools: Vec::new(),
        headers: Vec::new(),
    };
    config.validate()?;
    Ok(Some(config))
}

/// Reads the provider settings for one chat turn.
///
/// An environment key is a convenience for a shell and not the recommended
/// path: every child process can read the environment, while a key on standard
/// input stays with this command.
fn provider_config() -> Result<aerie_llm::Config> {
    let base_url = std::env::var("AERIE_BASE_URL")
        .unwrap_or_default()
        .trim()
        .to_owned();
    let model = std::env::var("AERIE_MODEL")
        .unwrap_or_default()
        .trim()
        .to_owned();
    let mut missing = Vec::new();
    if base_url.is_empty() {
        missing.push("AERIE_BASE_URL");
    }
    if model.is_empty() {
        missing.push("AERIE_MODEL");
    }
    if !missing.is_empty() {
        return Err(AerieError::Config(format!(
            "missing provider settings: {}",
            missing.join(", ")
        )));
    }
    let key = match std::env::var("AERIE_API_KEY") {
        Ok(value) if !value.trim().is_empty() => value.trim().to_owned(),
        _ => read_provider_key()?,
    };
    if key.is_empty() {
        return Err(AerieError::Config(
            "missing provider settings: a key on standard input, or AERIE_API_KEY".to_owned(),
        ));
    }
    let config = aerie_llm::Config {
        base_url,
        api_key: aerie_llm::SecretKey::new(key),
        model,
        reasoning_effort: None,
        reasoning_dialect: aerie_llm::ReasoningDialect::OpenAi,
        tools: Vec::new(),
        headers: Vec::new(),
    };
    config.validate()?;
    Ok(config)
}

/// Reads the provider key from standard input.
fn read_provider_key() -> Result<String> {
    let mut key = String::new();
    std::io::stdin()
        .read_to_string(&mut key)
        .map_err(|e| AerieError::Invalid(format!("read the provider key: {e}")))?;
    let end = key.trim_end_matches(['\n', '\r']).len();
    key.truncate(end);
    Ok(key)
}

/// Runs a certificate authority action.
async fn run_pki(pool: &sqlx::AnyPool, action: PkiAction) -> Result<()> {
    match action {
        PkiAction::Show => pki_show(pool).await,
        PkiAction::Issue { machine, san, out } => {
            pki_write(pool, &machine, &san, &out, false).await
        }
        PkiAction::Renew { machine, san, out } => pki_write(pool, &machine, &san, &out, true).await,
    }
}

/// Prints the authority certificate and the certificate state of each machine.
async fn pki_show(pool: &sqlx::AnyPool) -> Result<()> {
    let Some((ca_cert, _)) = aerie_store::pki::load_ca(pool).await? else {
        println!("no certificate authority yet");
        return Ok(());
    };
    println!("{}", ca_cert.trim_end());
    for machine in aerie_store::jobs::list_machines(pool).await? {
        match aerie_store::pki::machine_cert(pool, &machine.id).await? {
            None => println!("{}\tnone", machine.id),
            Some(cert) if cert.revoked => {
                println!("{}\trevoked\t{}", machine.id, expiry(cert.not_after));
            }
            Some(cert) => println!("{}\tvalid\t{}", machine.id, expiry(cert.not_after)),
        }
    }
    Ok(())
}

/// Issues or renews a certificate and writes it and its key to files.
async fn pki_write(
    pool: &sqlx::AnyPool,
    machine: &str,
    san: &str,
    out: &Path,
    renewal: bool,
) -> Result<()> {
    let machine = machine.trim();
    if machine.is_empty() {
        return Err(AerieError::Invalid(
            "a certificate needs a machine identifier".to_owned(),
        ));
    }
    let (cert_pem, key_pem) = if renewal {
        let (cert, key, _) = crate::tls::renew(pool, machine, san).await?;
        (cert, key)
    } else {
        crate::tls::issue(pool, machine, san).await?
    };
    std::fs::create_dir_all(out)
        .map_err(|e| AerieError::Storage(format!("create {}: {e}", out.display())))?;
    let cert_path = out.join(format!("{machine}.crt.pem"));
    let key_path = out.join(format!("{machine}.key.pem"));
    write_private(&cert_path, cert_pem.as_bytes())?;
    write_private(&key_path, key_pem.as_bytes())?;
    tracing::info!(
        machine,
        certificate = %cert_path.display(),
        key = %key_path.display(),
        "certificate issued"
    );
    Ok(())
}

/// Formats an expiry for a report.
fn expiry(not_after: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(not_after).map_or_else(
        |_| not_after.to_string(),
        |value| {
            value
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_else(|_| not_after.to_string())
        },
    )
}

/// Writes a file that only the service user can read.
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| AerieError::Storage(format!("create {}: {e}", path.display())))?;
    file.write_all(bytes)
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", path.display())))?;
    file.sync_all()
        .map_err(|e| AerieError::Storage(format!("sync {}: {e}", path.display())))?;
    Ok(())
}

/// Issues one signed approval for one exact command on one machine.
///
/// The approval key is derived from the master key, so the row carries an
/// HMAC-SHA256 over its facts. The hub refuses the row at queue time when the
/// signature does not verify.
async fn approve(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    machine: &str,
    ttl: u64,
    budget: i64,
    over_budget: bool,
    argv: &[String],
) -> Result<()> {
    if argv.is_empty() {
        return Err(AerieError::Invalid("the command is empty".to_owned()));
    }
    let ttl = i64::try_from(ttl)
        .map_err(|_| AerieError::Invalid("the lifetime is too large".to_owned()))?;
    let machine_id = aerie_core::MachineId::parse(machine)?.to_string();
    aerie_store::jobs::machine_status(pool, &machine_id).await?;
    let owner = current_owner(pool).await?;
    let action_hash = aerie_policy::grant::action_hash(argv);
    let now = aerie_core::now_unix();
    let window = now - 3600;
    // The budget is a control on the owner's attention, not on the action. A
    // flow that asks ten times an hour has taught the owner to click, and the
    // tenth answer says nothing about the tenth action.
    let denied = aerie_store::approvals::denied_since(pool, &action_hash, window).await?;
    let issued = aerie_store::approvals::issued_since(pool, window).await?;
    budget_verdict(issued, denied, budget, over_budget)?;
    if over_budget && (issued >= budget || denied >= 3) {
        append_audit(
            pool,
            Some(&owner.user_id.to_string()),
            Some(&machine_id),
            "approval.over_budget",
            &json!({
                "action_hash": action_hash,
                "issued": issued,
                "denied": denied,
                "budget": budget,
            }),
        )
        .await?;
        tracing::warn!(
            issued,
            denied,
            budget,
            "this approval is over the budget or after repeated denials"
        );
    }
    let prior = aerie_store::approvals::approved_since(pool, &action_hash, window).await?;
    if prior >= 2 {
        eprintln!(
            "this exact action has now been approved {} times in an hour; a policy rule for it \
             removes the prompt",
            prior + 1
        );
    }
    let master = open_master_key(data_dir)?;
    // The store writes the `approval.issued` row, so the budget counts every
    // approval however it was asked for.
    let id = aerie_store::approvals::issue(
        pool,
        &master,
        &machine_id,
        &action_hash,
        &owner.user_id.to_string(),
        ttl,
    )
    .await?;
    tracing::info!(
        approval_id = %id,
        machine_id = %machine_id,
        action_hash = %action_hash,
        "approval issued and signed"
    );
    println!("{id}");
    Ok(())
}

/// Persistence actions.
#[derive(Debug, Subcommand)]
pub enum PersistAction {
    /// List the protected files that a machine reported as changed.
    List {
        /// The machine identifier.
        #[arg(long)]
        machine: String,
    },
    /// List the persistence approvals this hub issued for one machine.
    Grants {
        /// The machine identifier.
        #[arg(long)]
        machine: String,
    },
    /// Approve one reported change, by the hash the machine sent.
    Approve {
        /// The machine identifier.
        #[arg(long)]
        machine: String,
        /// The absolute path on that machine.
        #[arg(long)]
        path: String,
        /// The SHA-256 of the live content, in hex.
        ///
        /// Without it the hash from the machine's last report is used, which must be
        /// less than five minutes old: the file could have changed since.
        #[arg(long)]
        hash: Option<String>,
        /// How long the approval stays valid, in seconds.
        #[arg(long, default_value_t = 3600)]
        ttl: u64,
    },
    /// List the baselines a machine replaced and still holds a copy of.
    Versions {
        /// The machine identifier.
        #[arg(long)]
        machine: String,
        /// Only this path. Without it, every protected path's kept versions are listed.
        #[arg(long)]
        path: Option<String>,
    },
    /// Put a kept version of one protected file back.
    ///
    /// This issues the same signed single-use grant an approval does, bound to the path and to
    /// the SHA-256 of the version to restore, so a rollback is not a way to write a file without
    /// one. The agent keeps the baseline it replaces, so a rollback can be rolled back.
    Rollback {
        /// The machine identifier.
        #[arg(long)]
        machine: String,
        /// The absolute path on that machine.
        #[arg(long)]
        path: String,
        /// The SHA-256 of the version to restore, from `aerie-hub persist versions`.
        #[arg(long)]
        version: String,
        /// Why it is being rolled back. One line, recorded in the audit chain.
        #[arg(long)]
        reason: String,
        /// How long the approval stays valid, in seconds.
        #[arg(long, default_value_t = 3600)]
        ttl: u64,
    },
}

/// The age at which a report no longer names the live content.
///
/// The agent reports once a minute, so five minutes is four missed reports. Past that the file
/// could have changed twice and the hash in the report would be an approval for content nobody
/// can see.
const PERSIST_REPORT_MAX_AGE: i64 = 300;

/// Runs one `secret lease` action.
///
/// The decision is the owner's, so it is recorded against the acting account and not against the
/// hub: `secret.granted` names who allowed the value, which is the fact an incident review asks
/// for.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a lease is not waiting for an answer, when an answer is
/// both a value and a reference, or when the value is empty, and [`AerieError::Storage`] when a
/// row cannot be read or written.
async fn run_secret_lease(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    action: SecretLeaseAction,
    actor: &str,
) -> Result<()> {
    match action {
        SecretLeaseAction::List { state } => secret_lease_list(pool, state).await,
        SecretLeaseAction::Allow {
            id,
            value_stdin,
            reference,
            ttl,
        } => secret_lease_allow(data_dir, pool, actor, id, value_stdin, reference, ttl).await,
        SecretLeaseAction::Refuse { id, reason } => {
            crate::secret_leases::refuse(pool, &id, &reason, actor).await?;
            println!("{id}\tdenied");
            Ok(())
        }
    }
}

async fn secret_lease_list(pool: &sqlx::AnyPool, state: Option<String>) -> Result<()> {
    let leases = match state {
        Some(state) => {
            let state = aerie_store::secret_leases::State::parse(&state)?;
            aerie_store::secret_leases::in_state(pool, state).await?
        }
        None => {
            aerie_store::secret_leases::in_state(pool, aerie_store::secret_leases::State::Pending)
                .await?
        }
    };
    if leases.is_empty() {
        println!("no secret lease in that state");
        return Ok(());
    }
    for lease in leases {
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}",
            lease.id,
            lease.state.as_str(),
            lease.machine_id,
            lease.job_id,
            if lease.reference.is_empty() {
                "-"
            } else {
                &lease.reference
            },
            lease.scope.as_str(),
            lease.field
        );
        println!("\tpurpose: {}", lease.purpose);
        if let Some(reason) = &lease.decision {
            println!("\treason: {reason}");
        }
    }
    Ok(())
}

async fn secret_lease_allow(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    actor: &str,
    id: String,
    value_stdin: bool,
    reference: Option<String>,
    ttl: i64,
) -> Result<()> {
    let value = if value_stdin {
        if reference.is_some() {
            return Err(AerieError::Invalid(
                "an answer is a value or a reference, not both".to_owned(),
            ));
        }
        let value = read_provider_key()?;
        if value.is_empty() {
            return Err(AerieError::Invalid(
                "the value is empty; pipe it on standard input".to_owned(),
            ));
        }
        Some(value)
    } else {
        None
    };
    let expires_at = crate::secret_leases::allow(
        pool,
        data_dir,
        &id,
        value.as_deref(),
        reference.as_deref(),
        actor,
        ttl,
    )
    .await?;
    println!("{id}\tgranted\texpires {expires_at}");
    eprintln!(
        "the agent receives the value on its next dispatch tick and reports secret.used \
         when the child has it"
    );
    Ok(())
}

/// Runs one persistence action.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the path is not one the machine reported, when the
/// report is too old, or when the reported file is gone, and [`AerieError::Storage`] when a row
/// cannot be read or written.
async fn persist(data_dir: &Path, pool: &sqlx::AnyPool, action: PersistAction) -> Result<()> {
    match action {
        PersistAction::List { machine } => {
            let machine_id = aerie_core::MachineId::parse(&machine)?.to_string();
            let rows = aerie_store::persist_approvals::pending(pool, &machine_id).await?;
            if rows.is_empty() {
                println!("no protected file on {machine_id} differs from its baseline");
                return Ok(());
            }
            for row in rows {
                // The summary sits beside the hash: enough to tell a comment from a key, and
                // never a line of the file.
                let summary = row.summary.as_ref().map_or_else(
                    || "no summary".to_owned(),
                    aerie_core::persist::Summary::describe,
                );
                println!(
                    "{}\t{}\t{}\t{}\treported {} s ago",
                    row.path,
                    row.baseline_hash.as_deref().unwrap_or("-"),
                    row.live_hash.as_deref().unwrap_or("gone"),
                    summary,
                    aerie_core::now_unix().saturating_sub(row.reported_at)
                );
            }
            Ok(())
        }
        PersistAction::Grants { machine } => {
            let machine_id = aerie_core::MachineId::parse(&machine)?.to_string();
            let rows = aerie_store::persist_approvals::list(pool, &machine_id).await?;
            if rows.is_empty() {
                println!("no persistence approval was issued for {machine_id}");
                return Ok(());
            }
            let now = aerie_core::now_unix();
            for row in rows {
                println!(
                    "{}\t{}\t{}\t{}\t{}",
                    row.approval_id,
                    row.path,
                    row.live_hash,
                    if row.expires_at <= now {
                        "expired"
                    } else {
                        "live"
                    },
                    row.expires_at
                );
            }
            Ok(())
        }
        PersistAction::Approve {
            machine,
            path,
            hash,
            ttl,
        } => persist_approve(data_dir, pool, &machine, &path, hash, ttl).await,
        PersistAction::Versions { machine, path } => {
            let machine_id = aerie_core::MachineId::parse(&machine)?.to_string();
            let rows: Vec<(String, aerie_store::persist_approvals::Kept)> = match path {
                Some(path) => aerie_store::persist_approvals::versions(pool, &machine_id, &path)
                    .await?
                    .into_iter()
                    .map(|version| (machine_id.clone(), version))
                    .collect(),
                None => aerie_store::persist_approvals::all_versions(pool)
                    .await?
                    .into_iter()
                    .filter(|(machine, _)| *machine == machine_id)
                    .collect(),
            };
            if rows.is_empty() {
                println!(
                    "{machine_id} has reported no kept version; nothing has replaced a baseline"
                );
                return Ok(());
            }
            for (_, version) in rows {
                println!(
                    "{}\t{}\t{}\t{}",
                    version.path, version.version_hash, version.replaced_by, version.replaced_at
                );
            }
            Ok(())
        }
        PersistAction::Rollback {
            machine,
            path,
            version,
            reason,
            ttl,
        } => persist_rollback(data_dir, pool, &machine, &path, &version, &reason, ttl).await,
    }
}

/// Issues one persistence approval.
async fn persist_approve(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    machine: &str,
    path: &str,
    hash: Option<String>,
    ttl: u64,
) -> Result<()> {
    let machine_id = aerie_core::MachineId::parse(machine)?.to_string();
    aerie_store::jobs::machine_status(pool, &machine_id).await?;
    if !path.starts_with('/') {
        return Err(AerieError::Invalid(format!(
            "{path} is not an absolute path, and a baseline holds absolute paths only"
        )));
    }
    let ttl = i64::try_from(ttl)
        .map_err(|_| AerieError::Invalid("the lifetime is too large".to_owned()))?;
    let live_hash = match hash {
        Some(hash) => {
            let hash = hash.trim().to_ascii_lowercase();
            if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(AerieError::Invalid(
                    "the hash is not a SHA-256 in hex".to_owned(),
                ));
            }
            hash
        }
        None => {
            let Some(reported) =
                aerie_store::persist_approvals::reported(pool, &machine_id, path).await?
            else {
                return Err(AerieError::Invalid(format!(
                    "{machine_id} has not reported a change at {path}; run `aerie-agent persist \
                     check` there, or `aerie-hub persist list --machine {machine_id}` to see what \
                     it reported"
                )));
            };
            let age = aerie_core::now_unix().saturating_sub(reported.reported_at);
            if age > PERSIST_REPORT_MAX_AGE {
                return Err(AerieError::Invalid(format!(
                    "the report for {path} is {age} s old; wait for the agent to report again, \
                     which it does every minute, or pass --hash with the value from \
                     `aerie-agent persist status` on the machine"
                )));
            }
            reported.live_hash.ok_or_else(|| {
                AerieError::Invalid(format!(
                    "{path} is gone on {machine_id}; restore the file and approve its content,                      because there is no content to protect"
                ))
            })?
        }
    };
    let owner = current_owner(pool).await?;
    let argv = aerie_policy::grant::persist_argv(path, &live_hash);
    let action_hash = aerie_policy::grant::action_hash(&argv);
    let master = open_master_key(data_dir)?;
    let id = aerie_store::approvals::issue(
        pool,
        &master,
        &machine_id,
        &action_hash,
        &owner.user_id.to_string(),
        ttl,
    )
    .await?;
    let expires_at = aerie_core::now_unix().saturating_add(ttl);
    aerie_store::persist_approvals::record_grant(
        pool,
        &id,
        &machine_id,
        path,
        &live_hash,
        expires_at,
    )
    .await?;
    tracing::info!(
        approval_id = %id,
        machine_id = %machine_id,
        path,
        live_hash = %live_hash,
        "persistence approval issued"
    );
    println!("{id}");
    eprintln!(
        "the agent picks this up on its next report, within a minute; it makes the live content \
         the baseline and records persist.approved"
    );
    Ok(())
}

/// Issues one persistence rollback.
///
/// A rollback writes a file on the machine, so it goes through the same path an approval does:
/// the same owner, the same Ed25519 key, the same single-use grant, and the same `persist_grants`
/// row. The grant names the path and the SHA-256 of the version to restore, which is exactly the
/// authorization "content with this hash may become the protected content of this path"; the
/// agent decides that the bytes come from its kept copy rather than from the live file.
///
/// A version the hub never heard of is refused here. There is nothing the machine could restore,
/// and an approval nobody can spend is worse than a sentence that says so.
async fn persist_rollback(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    machine: &str,
    path: &str,
    version: &str,
    reason: &str,
    ttl: u64,
) -> Result<()> {
    let machine_id = aerie_core::MachineId::parse(machine)?.to_string();
    aerie_store::jobs::machine_status(pool, &machine_id).await?;
    if !path.starts_with('/') {
        return Err(AerieError::Invalid(format!(
            "{path} is not an absolute path, and a baseline holds absolute paths only"
        )));
    }
    let version = version.trim().to_ascii_lowercase();
    if version.len() != 64 || !version.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(AerieError::Invalid(
            "the version is not a SHA-256 in hex".to_owned(),
        ));
    }
    if reason.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a rollback needs a reason: one line saying why the previous copy is being put back"
                .to_owned(),
        ));
    }
    if !aerie_store::persist_approvals::kept(pool, &machine_id, path, &version).await? {
        return Err(AerieError::Invalid(format!(
            "{machine_id} has reported no kept version {version} of {path}, so there is nothing \
             to restore; a change that was never approved has no previous copy. Run \
             `aerie-hub persist versions --machine {machine_id} --path {path}` to see what is kept"
        )));
    }
    let ttl = i64::try_from(ttl)
        .map_err(|_| AerieError::Invalid("the lifetime is too large".to_owned()))?;
    let owner = current_owner(pool).await?;
    let argv = aerie_policy::grant::persist_argv(path, &version);
    let action_hash = aerie_policy::grant::action_hash(&argv);
    let master = open_master_key(data_dir)?;
    let id = aerie_store::approvals::issue(
        pool,
        &master,
        &machine_id,
        &action_hash,
        &owner.user_id.to_string(),
        ttl,
    )
    .await?;
    let expires_at = aerie_core::now_unix().saturating_add(ttl);
    aerie_store::persist_approvals::record_grant(
        pool,
        &id,
        &machine_id,
        path,
        &version,
        expires_at,
    )
    .await?;
    // The reason lives here and in the agent's `persist.rolled_back`, and the approval identifier
    // is how an auditor reads the two together. Neither row holds a line of the file.
    aerie_store::append_audit(
        pool,
        Some(&owner.user_id.to_string()),
        Some(&machine_id),
        "persist.rollback_issued",
        &json!({
            "path": path,
            "version": version,
            "approval_id": id,
            "reason": reason,
            "expires_at": expires_at,
        }),
    )
    .await?;
    tracing::info!(
        approval_id = %id,
        machine_id = %machine_id,
        path,
        version = %version,
        "persistence rollback approved"
    );
    println!("{id}");
    eprintln!(
        "the agent picks this up on its next report, within a minute; it restores the kept copy \
         and records persist.rolled_back"
    );
    Ok(())
}

/// Runs one program with a secret on an inherited descriptor.
///
/// The allowlist is the control that keeps a secret pointed at the provider it was
/// issued for: the comparison is exact, so a look-alike host or a different port is
/// refused before anything runs.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the provider is not allowed,
/// [`AerieError::Invalid`] when the arguments are wrong, and
/// [`AerieError::Storage`] when the child cannot run.
async fn inject(
    pool: &sqlx::AnyPool,
    provider: &str,
    allow: &[String],
    secret_stdin: bool,
    argv: &[String],
) -> Result<()> {
    use std::io::Read as _;
    if argv.is_empty() {
        return Err(AerieError::Invalid(
            "an injection needs a program to run".to_owned(),
        ));
    }
    if !secret_stdin {
        return Err(AerieError::Invalid(
            "an injection needs --secret-stdin; the secret never goes in an argument".to_owned(),
        ));
    }
    if !crate::inject::allowlisted(provider, allow) {
        return Err(AerieError::PolicyDenied(format!(
            "{provider} is not in the provider allowlist; pass --allow {provider} when the secret \
             is meant for it"
        )));
    }
    let mut secret = String::new();
    std::io::stdin()
        .read_to_string(&mut secret)
        .map_err(|e| AerieError::Storage(format!("read the secret: {e}")))?;
    let secret = secret.trim_end_matches(['\r', '\n']);
    if secret.is_empty() {
        return Err(AerieError::Invalid(
            "the secret on standard input is empty".to_owned(),
        ));
    }
    let owner = current_owner(pool).await?;
    let injected = crate::inject::run_with_secret(&argv[0], &argv[1..], &[], secret, None)?;
    append_audit(
        pool,
        Some(&owner.user_id.to_string()),
        None,
        "inject.run",
        &json!({
            "provider": provider,
            "program": argv[0],
            "exit_code": injected.code,
            "output_bytes": injected.stdout.len(),
        }),
    )
    .await?;
    print!("{}", injected.stdout);
    Ok(())
}

/// Decides whether the budget allows one more approval.
///
/// Two conditions stop the question being asked. A denial repeated for the same
/// action is the owner having answered already, and an hour that has spent the
/// budget is a flow that has taught the owner to click. Both are overridable,
/// because the override is a decision that gets a name in the audit log.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] naming the count and the way past it.
fn budget_verdict(issued: i64, denied: i64, budget: i64, over_budget: bool) -> Result<()> {
    if over_budget {
        return Ok(());
    }
    if denied >= 3 {
        return Err(AerieError::PolicyDenied(format!(
            "this exact action was denied {denied} times in the last hour. Asking again trains a \
             click: change the policy for that command instead, or pass --over-budget to ask \
             anyway"
        )));
    }
    if budget > 0 && issued >= budget {
        return Err(AerieError::PolicyDenied(format!(
            "this hub has issued {issued} approvals in the last hour and the budget is {budget}. \
             Narrow the policy for this command, or pass --over-budget to ask anyway"
        )));
    }
    Ok(())
}

/// Records that the owner refused one exact command on one machine.
///
/// A denial issues nothing: it is a record that the question was asked and the
/// answer was no. Three of them for one action hash in an hour stop the hub
/// asking again, which is the point.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the command is empty, and
/// [`AerieError::Storage`] when the record cannot be written.
async fn deny(pool: &sqlx::AnyPool, machine: &str, reason: &str, argv: &[String]) -> Result<()> {
    if argv.is_empty() {
        return Err(AerieError::Invalid("the command is empty".to_owned()));
    }
    if reason.trim().is_empty() || reason.chars().any(char::is_control) {
        return Err(AerieError::Invalid(
            "a denial reason is one line of text".to_owned(),
        ));
    }
    let machine_id = aerie_core::MachineId::parse(machine)?.to_string();
    aerie_store::jobs::machine_status(pool, &machine_id).await?;
    let owner = current_owner(pool).await?;
    let action_hash = aerie_policy::grant::action_hash(argv);
    let bundle = aerie_policy::PolicyBundle::from_json(DEFAULT_POLICY_BUNDLE)?;
    let capabilities = aerie_policy::CapabilitySet::baseline();
    let engine = aerie_policy::PolicyEngine::new(&bundle, &capabilities);
    let risk = engine
        .classify(argv)
        .map(|classified| classified.risk().label().to_owned())
        .unwrap_or_else(|_| "unknown".to_owned());
    aerie_store::approvals::record_denial(
        pool,
        Some(&owner.user_id.to_string()),
        &machine_id,
        &action_hash,
        &risk,
        reason.trim(),
    )
    .await?;
    println!("{action_hash}");
    Ok(())
}

/// Prints every approval, newest first, with its state.
async fn list_approvals(pool: &sqlx::AnyPool, machine: Option<String>) -> Result<()> {
    let machine = scoped_machine(pool, machine).await?;
    let rows = aerie_store::approvals::list(pool, machine.as_deref()).await?;
    if rows.is_empty() {
        tracing::info!("no approvals");
        return Ok(());
    }
    for row in rows {
        println!(
            "{} {} {} {} expires={} consumed={} signature={}",
            row.id,
            row.machine_id,
            row.state.as_str(),
            row.action_hash,
            row.expires_at,
            row.consumed_at
                .map_or_else(|| "-".to_owned(), |value| value.to_string()),
            if row.signature.is_empty() {
                "unsigned"
            } else {
                "signed"
            }
        );
    }
    Ok(())
}

/// Runs one notification command.
///
/// # Errors
///
/// Returns whatever the action returns: an invalid field, a failed delivery, or a
/// storage error.
async fn run_notify(data_dir: &Path, pool: &sqlx::AnyPool, action: NotifyAction) -> Result<()> {
    match action {
        NotifyAction::Send {
            event,
            severity,
            summary,
            link,
            url,
            secret_stdin,
            channel,
        } => {
            notify_send(
                data_dir,
                pool,
                NotifySend {
                    event,
                    severity,
                    summary,
                    link,
                    url,
                    secret_stdin,
                    channel,
                },
            )
            .await
        }
        NotifyAction::Rule { action } => match action {
            RuleAction::Add {
                name,
                action,
                filter,
                severity,
                target,
                secret_stdin,
                cooldown,
                quiet,
                timezone,
                digest,
                channel,
            } => {
                notify_rule_add(
                    data_dir,
                    pool,
                    RuleAdd {
                        name,
                        action,
                        filter,
                        severity,
                        target,
                        secret_stdin,
                        cooldown,
                        quiet,
                        timezone,
                        digest,
                        channel,
                    },
                )
                .await
            }
            RuleAction::List => notify_rule_list(pool).await,
            RuleAction::Disable { name } => set_rule_enabled(pool, &name, false).await,
            RuleAction::Enable { name } => set_rule_enabled(pool, &name, true).await,
            RuleAction::Flush { name } => notify_rule_flush(data_dir, pool, &name).await,
            RuleAction::Remove { name } => {
                aerie_store::notification_rules::remove(pool, &name).await?;
                let owner = current_owner(pool).await?;
                append_audit(
                    pool,
                    Some(&owner.user_id.to_string()),
                    None,
                    "notification_rule.removed",
                    &json!({ "name": name }),
                )
                .await?;
                Ok(())
            }
        },
        NotifyAction::Channel { action } => run_notify_channel(data_dir, pool, action).await,
    }
}

struct NotifySend {
    event: String,
    severity: String,
    summary: String,
    link: Option<String>,
    url: Option<String>,
    secret_stdin: bool,
    channel: Option<String>,
}

async fn notify_send(data_dir: &Path, pool: &sqlx::AnyPool, send: NotifySend) -> Result<()> {
    let NotifySend {
        event,
        severity,
        summary,
        link,
        url,
        secret_stdin,
        channel,
    } = send;

    let Some(channel) = channel else {
        return notify(
            pool,
            &event,
            &severity,
            &summary,
            link.as_deref(),
            url.as_deref(),
            secret_stdin,
        )
        .await;
    };
    if url.is_some() || secret_stdin {
        return Err(AerieError::Invalid(
            "a notification goes to --channel or to --url, and the channel already \
             holds the address and the secret"
                .to_owned(),
        ));
    }
    let severity = crate::notify::Severity::parse(&severity)?;
    let note = crate::notify::Notification::new(&event, severity, &summary, link.as_deref())?;
    let found = aerie_store::notification_channels::get(pool, &channel).await?;
    if crate::notify_rules::deliver_channel(pool, data_dir, &found.id, &note, None).await? {
        println!("sent");
        Ok(())
    } else {
        Err(AerieError::Storage(format!(
            "the channel {channel:?} did not accept the notification"
        )))
    }
}

struct RuleAdd {
    name: String,
    action: String,
    filter: Option<String>,
    severity: String,
    target: String,
    secret_stdin: bool,
    cooldown: i64,
    quiet: Option<String>,
    timezone: String,
    digest: Option<String>,
    channel: Option<String>,
}

async fn notify_rule_add(data_dir: &Path, pool: &sqlx::AnyPool, add: RuleAdd) -> Result<()> {
    use std::io::Read as _;
    let RuleAdd {
        name,
        action,
        filter,
        severity,
        target,
        secret_stdin,
        cooldown,
        quiet,
        timezone,
        digest,
        channel,
    } = add;

    if filter.as_deref().is_some_and(|text| !text.contains('=')) {
        return Err(AerieError::Invalid(
            "a filter is `path=value`, for example status=failed".to_owned(),
        ));
    }
    let severity = crate::notify::Severity::parse(&severity)?;
    let sealed = if target == "local" {
        None
    } else {
        if !secret_stdin {
            return Err(AerieError::Invalid(
                "a webhook rule needs --secret-stdin; the secret never goes in an argument"
                    .to_owned(),
            ));
        }
        let mut secret = String::new();
        std::io::stdin()
            .read_to_string(&mut secret)
            .map_err(|e| AerieError::Storage(format!("read the secret: {e}")))?;
        let secret = secret.trim_end_matches(['\r', '\n']);
        if secret.is_empty() {
            return Err(AerieError::Invalid(
                "the shared secret on standard input is empty".to_owned(),
            ));
        }
        let master = open_master_key(data_dir)?;
        Some(aerie_store::secret_store::SecretStore::new(&master)?.seal(secret)?)
    };
    let quiet = quiet_from(&quiet)?;
    let digest_at = digest_from(&digest)?;
    // A rule that names a channel takes its kind and address from that row, so
    // the target and the secret belong to the channel and not to this copy.
    let channel_id = match channel.as_deref() {
        Some(name) => {
            let found = aerie_store::notification_channels::get(pool, name).await?;
            if !found.enabled {
                return Err(AerieError::Invalid(format!(
                    "the channel {name:?} is disabled, so a rule that names it would \
                     never deliver"
                )));
            }
            Some(found.id)
        }
        None => None,
    };
    let sealed = if channel_id.is_some() { None } else { sealed };
    let target = if channel_id.is_some() {
        "channel".to_owned()
    } else {
        target.clone()
    };
    let id = aerie_store::notification_rules::add(
        pool,
        &aerie_store::notification_rules::NewRule {
            name: &name,
            action: &action,
            filter: filter.as_deref(),
            severity: severity.as_str(),
            target: &target,
            secret_encrypted: sealed.as_deref(),
            cooldown_secs: cooldown,
            quiet: quiet.map(|(start, end)| (start, end, timezone.as_str())),
            digest_at,
            channel_id: channel_id.as_deref(),
        },
    )
    .await?;
    let owner = current_owner(pool).await?;
    append_audit(
        pool,
        Some(&owner.user_id.to_string()),
        None,
        "notification_rule.added",
        &json!({
            "rule_id": id,
            "name": name,
            "action": action,
            "filter": filter,
            "severity": severity.as_str(),
            "target": target,
            "cooldown_secs": cooldown,
            "quiet": quiet.map(|(start, end)| format!("{start}-{end}")),
            "timezone": timezone,
            "channel": channel,
        }),
    )
    .await?;
    println!("{id}");
    Ok(())
}

async fn notify_rule_list(pool: &sqlx::AnyPool) -> Result<()> {
    let rules = aerie_store::notification_rules::list(pool).await?;
    if rules.is_empty() {
        tracing::info!("no notification rule");
        return Ok(());
    }
    for rule in rules {
        println!(
            "{} {} {} {} target={} cooldown={} last_sent={} filter={}",
            rule.name,
            if rule.enabled { "enabled" } else { "disabled" },
            rule.action,
            rule.severity,
            rule.target,
            rule.cooldown_secs,
            rule.last_sent_at
                .map_or_else(|| "-".to_owned(), |value| value.to_string()),
            rule.filter.as_deref().unwrap_or("-"),
        );
    }
    Ok(())
}

async fn notify_rule_flush(data_dir: &Path, pool: &sqlx::AnyPool, name: &str) -> Result<()> {
    let rule = aerie_store::notification_rules::get(pool, name)
        .await?
        .ok_or_else(|| AerieError::Invalid(format!("no rule named {name}")))?;
    // The command line and the reader call the same function, so the
    // two cannot disagree about what a digest says.
    if crate::notify_rules::flush(pool, data_dir, &rule).await? {
        println!("sent");
    } else {
        println!("nothing held");
    }
    Ok(())
}

/// Adds, lists, enables, disables, or removes one notification channel.
async fn run_notify_channel(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    action: ChannelAction,
) -> Result<()> {
    let owner = current_owner(pool).await?;
    match action {
        ChannelAction::Add {
            name,
            kind,
            target,
            recipient,
            username,
            secret_stdin,
        } => {
            // The kind is parsed here so a kind this build cannot deliver to is refused by
            // name, with the phase that supplies it, and never stored.
            let kind = aerie_store::notification_channels::Kind::parse(&kind)?;
            let sealed = if secret_stdin {
                let mut secret = String::new();
                std::io::stdin()
                    .read_to_string(&mut secret)
                    .map_err(|e| AerieError::Storage(format!("read the secret: {e}")))?;
                let secret = secret.trim_end_matches(['\r', '\n']);
                if secret.is_empty() {
                    return Err(AerieError::Invalid(
                        "the secret on standard input is empty".to_owned(),
                    ));
                }
                let master = open_master_key(data_dir)?;
                Some(aerie_store::secret_store::SecretStore::new(&master)?.seal(secret)?)
            } else {
                None
            };
            if kind == aerie_store::notification_channels::Kind::Webhook && sealed.is_none() {
                return Err(AerieError::Invalid(
                    "a webhook channel needs --secret-stdin; a notification is never posted \
                     unsigned"
                        .to_owned(),
                ));
            }
            let id = aerie_store::notification_channels::add(
                pool,
                &aerie_store::notification_channels::NewChannel {
                    name: &name,
                    kind,
                    target: &target,
                    username: username.as_deref(),
                    recipient: recipient.as_deref(),
                    secret_encrypted: sealed.as_deref(),
                },
            )
            .await?;
            append_audit(
                pool,
                Some(&owner.user_id.to_string()),
                None,
                "notification_channel.added",
                &json!({
                    "channel_id": id,
                    "name": name,
                    "kind": kind.as_str(),
                    // The host and never the path.
                    "target": aerie_store::notification_channels::mask(&target),
                    "recipient": recipient,
                }),
            )
            .await?;
            println!("{id}");
            Ok(())
        }
        ChannelAction::List => {
            let channels = aerie_store::notification_channels::list(pool).await?;
            if channels.is_empty() {
                tracing::info!("no notification channel");
                return Ok(());
            }
            for channel in channels {
                println!(
                    "{} {} {} target={} recipient={}",
                    channel.name,
                    if channel.enabled {
                        "enabled"
                    } else {
                        "disabled"
                    },
                    channel.kind,
                    channel.target,
                    channel.recipient.unwrap_or_else(|| "-".to_owned()),
                );
            }
            Ok(())
        }
        ChannelAction::Enable { name } => {
            aerie_store::notification_channels::set_enabled(pool, &name, true).await?;
            append_audit(
                pool,
                Some(&owner.user_id.to_string()),
                None,
                "notification_channel.enabled",
                &json!({ "name": name }),
            )
            .await?;
            Ok(())
        }
        ChannelAction::Disable { name } => {
            aerie_store::notification_channels::set_enabled(pool, &name, false).await?;
            append_audit(
                pool,
                Some(&owner.user_id.to_string()),
                None,
                "notification_channel.disabled",
                &json!({ "name": name }),
            )
            .await?;
            Ok(())
        }
        ChannelAction::Remove { name } => {
            aerie_store::notification_channels::remove(pool, &name).await?;
            append_audit(
                pool,
                Some(&owner.user_id.to_string()),
                None,
                "notification_channel.removed",
                &json!({ "name": name }),
            )
            .await?;
            Ok(())
        }
    }
}

/// Parses `HH:MM` into a minute of the day.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the text is not a clock time.
fn digest_from(text: &Option<String>) -> Result<Option<i64>> {
    let Some(text) = text else {
        return Ok(None);
    };
    let (hour, minute) = text
        .split_once(':')
        .ok_or_else(|| AerieError::Invalid(format!("{text:?} is not a clock time like 09:00")))?;
    let hour: i64 = hour
        .parse()
        .map_err(|_| AerieError::Invalid(format!("{hour:?} is not an hour")))?;
    let minute: i64 = minute
        .parse()
        .map_err(|_| AerieError::Invalid(format!("{minute:?} is not a minute")))?;
    if !(0..24).contains(&hour) || !(0..60).contains(&minute) {
        return Err(AerieError::Invalid(format!(
            "{text:?} is not a time of day"
        )));
    }
    Ok(Some(hour * 60 + minute))
}

/// Parses `HH:MM-HH:MM` into two minutes of the day.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the text is not two clock times.
fn quiet_from(text: &Option<String>) -> Result<Option<(i64, i64)>> {
    let Some(text) = text else {
        return Ok(None);
    };
    let parse = |part: &str| -> Result<i64> {
        let (hour, minute) = part.split_once(':').ok_or_else(|| {
            AerieError::Invalid(format!("{part:?} is not a clock time like 22:00"))
        })?;
        let hour: i64 = hour
            .parse()
            .map_err(|_| AerieError::Invalid(format!("{hour:?} is not an hour")))?;
        let minute: i64 = minute
            .parse()
            .map_err(|_| AerieError::Invalid(format!("{minute:?} is not a minute")))?;
        if !(0..24).contains(&hour) || !(0..60).contains(&minute) {
            return Err(AerieError::Invalid(format!(
                "{part:?} is not a time of day"
            )));
        }
        Ok(hour * 60 + minute)
    };
    let (start, end) = text
        .split_once('-')
        .ok_or_else(|| AerieError::Invalid("quiet hours are HH:MM-HH:MM".to_owned()))?;
    Ok(Some((parse(start)?, parse(end)?)))
}

/// Enables or disables one rule and records the change.
async fn set_rule_enabled(pool: &sqlx::AnyPool, name: &str, enabled: bool) -> Result<()> {
    aerie_store::notification_rules::set_enabled(pool, name, enabled).await?;
    let owner = current_owner(pool).await?;
    let action = if enabled {
        "notification_rule.enabled"
    } else {
        "notification_rule.disabled"
    };
    append_audit(
        pool,
        Some(&owner.user_id.to_string()),
        None,
        action,
        &json!({ "name": name }),
    )
    .await?;
    Ok(())
}

/// Sends one notification.
///
/// Without a URL the notification is the local transport: one line on standard
/// error and one audit row. With a URL it is a signed POST, and the secret comes
/// from standard input so it never reaches an argument list or a shell history.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a field fails its check or `--secret-stdin`
/// is missing with a URL, and [`AerieError::Protocol`] when the endpoint answers
/// anything but `200`.
async fn notify(
    pool: &sqlx::AnyPool,
    event: &str,
    severity: &str,
    summary: &str,
    link: Option<&str>,
    url: Option<&str>,
    secret_stdin: bool,
) -> Result<()> {
    use std::io::Read as _;
    let severity = crate::notify::Severity::parse(severity)?;
    let note = crate::notify::Notification::new(event, severity, summary, link)?;
    let owner = current_owner(pool).await?;
    let timestamp = aerie_core::now_unix();
    let body = note.body(timestamp);
    match url {
        None => {
            eprintln!("{}", note.line());
            append_audit(
                pool,
                Some(&owner.user_id.to_string()),
                None,
                "notification",
                &json!({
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
        Some(url) => {
            if !secret_stdin {
                return Err(AerieError::Invalid(
                    "delivering to a URL needs --secret-stdin; the secret never goes in an argument"
                        .to_owned(),
                ));
            }
            let mut secret = String::new();
            std::io::stdin()
                .read_to_string(&mut secret)
                .map_err(|e| AerieError::Storage(format!("read the secret: {e}")))?;
            let secret = secret.trim_end_matches(['\r', '\n']);
            if secret.is_empty() {
                return Err(AerieError::Invalid(
                    "the shared secret on standard input is empty".to_owned(),
                ));
            }
            let status = crate::notify::post(url, secret, timestamp, &body).await?;
            if status != 200 && status != 204 {
                return Err(AerieError::Protocol(format!(
                    "the webhook answered {status}, and a notification needs 200 or 204"
                )));
            }
            append_audit(
                pool,
                Some(&owner.user_id.to_string()),
                None,
                "notification",
                &json!({
                    "event": note.event,
                    "severity": note.severity.as_str(),
                    "summary": note.summary,
                    "link": note.link,
                    "transport": "webhook",
                    "status": status,
                }),
            )
            .await?;
            println!("{status}");
            Ok(())
        }
    }
}

/// Runs one approval-key action.
///
/// The public half is printed so an operator can compare it with the key that a
/// machine pinned. The private half is never read here: retiring a key is an
/// update, and the sealed value is only opened when a grant is signed.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails, and
/// [`AerieError::Invalid`] when the identifier names no active key.
async fn run_approval_key(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    action: ApprovalKeyAction,
) -> Result<()> {
    match action {
        ApprovalKeyAction::List => {
            let keys = aerie_store::hub_keys::list(pool).await?;
            if keys.is_empty() {
                // A hub with no master key never creates one.
                let _ = data_dir;
                tracing::info!("no approval key; this hub signs no grant");
                return Ok(());
            }
            for (key, revoked) in keys {
                println!(
                    "{} {} {}",
                    key.key_id,
                    if revoked { "retired" } else { "active" },
                    key.public_key
                );
            }
            Ok(())
        }
        ApprovalKeyAction::Retire { id } => {
            let is_active = aerie_store::hub_keys::active(pool)
                .await?
                .is_some_and(|key| key.key_id == id);
            if !is_active {
                return Err(AerieError::Invalid(format!(
                    "{id} is not the active approval key"
                )));
            }
            aerie_store::hub_keys::retire(pool, &id).await?;
            let owner = current_owner(pool).await?;
            append_audit(
                pool,
                Some(&owner.user_id.to_string()),
                None,
                "approval_key.retired",
                &json!({ "key_id": id }),
            )
            .await?;
            let next = aerie_store::hub_keys::ensure(pool, &open_master_key(data_dir)?).await?;
            println!("{}", next.key_id);
            tracing::info!(
                retired = %id,
                next = %next.key_id,
                "a new approval key signs the next grant; agents pin it on their next welcome"
            );
            Ok(())
        }
    }
}

async fn run_task(data_dir: &Path, pool: &sqlx::AnyPool, action: TaskAction) -> Result<()> {
    match action {
        TaskAction::Add {
            title,
            parent,
            machine,
            cwd,
            container,
            argv,
        } => task_add(pool, title, parent, machine, cwd, container, argv).await,
        TaskAction::List {
            parent,
            state,
            json,
        } => {
            let tasks = aerie_store::tasks::list(pool, parent.as_deref(), state.as_deref()).await?;
            print_tasks(&tasks, json)
        }
        TaskAction::Show { id, json } => {
            let task = aerie_store::tasks::get(pool, &id).await?;
            print_tasks(std::slice::from_ref(&task), json)
        }
        TaskAction::Cancel { id } => {
            let task = aerie_store::tasks::get(pool, &id).await?;
            let count = aerie_store::tasks::cascade_cancel(pool, &id).await?;
            let owner = current_owner(pool).await?;
            append_audit(
                pool,
                Some(&owner.user_id.to_string()),
                None,
                "task.cancelled",
                &json!({"task_id": &id, "parent": &task.parent}),
            )
            .await?;
            tracing::info!(task_id = %id, count, "task cancelled");
            Ok(())
        }
        TaskAction::Dispatch { id } => task_dispatch(data_dir, pool, &id).await,
        TaskAction::Collect { id } => task_collect(data_dir, &id).await,
        TaskAction::Reconcile => {
            let report = aerie_store::tasks::reconcile(pool).await?;
            for reverted in &report.reverted {
                println!("{}\t{}\t{}", reverted.id, reverted.found, reverted.restored);
            }
            for id in &report.unattributed {
                eprintln!("{id} has a state with no audit row; it was left alone");
            }
            tracing::info!(
                reverted = report.reverted.len(),
                unattributed = report.unattributed.len(),
                "task reconcile finished"
            );
            Ok(())
        }
        TaskAction::Release { parent } => task_release(data_dir, pool, &parent).await,
        TaskAction::AccountScope { task, account } => {
            let parsed = parse_account_scopes(&account)?;
            let refs: Vec<(aerie_store::accounts::Kind, &str)> = parsed
                .iter()
                .map(|(kind, account)| (*kind, account.as_str()))
                .collect();
            aerie_store::accounts::set_task_accounts(pool, &task, &refs).await?;
            let allowed = aerie_store::accounts::task_accounts(pool, &task).await?;
            let labels = account_scope_labels(&allowed);
            let owner = current_owner(pool).await?;
            append_audit(
                pool,
                Some(&owner.user_id.to_string()),
                None,
                "task.account_scope_changed",
                &json!({ "task": task, "accounts": labels }),
            )
            .await?;
            if allowed.is_empty() {
                println!("task {task} may use every account the project maps");
            } else {
                println!("task {task} may use {}", labels.join(", "));
            }
            Ok(())
        }
    }
}

async fn task_add(
    pool: &sqlx::AnyPool,
    title: String,
    parent: Option<String>,
    machine: Option<String>,
    cwd: Option<String>,
    container: Option<String>,
    argv: Vec<String>,
) -> Result<()> {
    let owner = current_owner(pool).await?;
    let requested_by = owner.user_id.to_string();
    if argv.is_empty() {
        eprintln!(
            "note: this task names no command, so `task dispatch` will refuse it until one is set"
        );
    }
    let payload =
        json!({ "machine": machine, "argv": argv, "cwd": cwd, "container": container }).to_string();
    let id = aerie_store::tasks::create(pool, &title, parent.as_deref(), &requested_by, &payload)
        .await?;
    append_audit(
        pool,
        Some(&requested_by),
        None,
        "task.created",
        &json!({"task_id": &id, "parent": &parent}),
    )
    .await?;
    println!("{id}");
    Ok(())
}

async fn task_dispatch(data_dir: &Path, pool: &sqlx::AnyPool, id: &str) -> Result<()> {
    let task = aerie_store::tasks::get(pool, id).await?;
    if task.state != "pending" {
        println!("{}", task.state);
        return Err(AerieError::PolicyDenied(format!(
            "task {id} is {}; only a pending task can be dispatched",
            task.state
        )));
    }
    let response = crate::admin::call(
        data_dir,
        &crate::admin::Request::TaskDispatch {
            task: id.to_owned(),
        },
    )
    .await?;
    match response {
        crate::admin::Response::Accepted { job_id } => {
            println!("{job_id}");
            let task = aerie_store::tasks::get(pool, id).await?;
            println!("{}", task.state);
            Ok(())
        }
        crate::admin::Response::Rejected { code, message } => Err(rejection(&code, &message)),
        other => Err(AerieError::Protocol(format!(
            "the listener sent an unexpected answer: {other:?}"
        ))),
    }
}

async fn task_collect(data_dir: &Path, id: &str) -> Result<()> {
    let response = crate::admin::call(
        data_dir,
        &crate::admin::Request::TaskCollect {
            task: id.to_owned(),
        },
    )
    .await?;
    match response {
        crate::admin::Response::Task {
            state,
            exit_code,
            stdout_tail,
            stderr_tail,
            reason,
        } => {
            println!("{state}");
            if let Some(code) = exit_code {
                println!("exit={code}");
            }
            if let Some(reason) = reason {
                println!("reason: {reason}");
            }
            print!("{stdout_tail}");
            // Standard error is labelled, so a reader can tell which
            // stream a line came from without guessing.
            if !stderr_tail.is_empty() {
                println!("stderr:");
                print!("{stderr_tail}");
            }
            Ok(())
        }
        crate::admin::Response::Rejected { code, message } => Err(rejection(&code, &message)),
        other => Err(AerieError::Protocol(format!(
            "the listener sent an unexpected answer: {other:?}"
        ))),
    }
}

async fn task_release(data_dir: &Path, pool: &sqlx::AnyPool, parent: &str) -> Result<()> {
    let response = crate::admin::call(
        data_dir,
        &crate::admin::Request::TaskRelease {
            parent: parent.to_owned(),
        },
    )
    .await?;
    match response {
        crate::admin::Response::Released { job_ids } => {
            for job_id in &job_ids {
                println!("{job_id}");
            }
            if job_ids.is_empty() {
                let task = aerie_store::tasks::get(pool, parent).await?;
                if task.state != "done" {
                    eprintln!(
                        "task {parent} is {}, so it did not succeed and no child was \
                         released",
                        task.state
                    );
                }
            }
            Ok(())
        }
        crate::admin::Response::Rejected { code, message } => Err(rejection(&code, &message)),
        other => Err(AerieError::Protocol(format!(
            "the listener sent an unexpected answer: {other:?}"
        ))),
    }
}

async fn run_criteria(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    action: CriteriaAction,
    actor: &aerie_store::users::User,
) -> Result<()> {
    match action {
        CriteriaAction::Add {
            id,
            project,
            text,
            positive_case,
            negative_case,
        } => {
            aerie_store::criteria::add_criterion(
                pool,
                &project,
                &id,
                &text,
                &positive_case,
                &negative_case,
            )
            .await?;
            let owner = current_owner(pool).await?;
            append_audit(
                pool,
                Some(&owner.user_id.to_string()),
                None,
                "criteria.added",
                &json!({"project": &project, "criterion_id": &id}),
            )
            .await?;
            println!("{id}");
            tracing::info!(project = %project, criterion = %id, "criterion added");
            Ok(())
        }
        CriteriaAction::List {
            project,
            json: json_rows,
        } => {
            let criteria = aerie_store::criteria::list_criteria(pool, &project).await?;
            for criterion in criteria {
                if json_rows {
                    println!(
                        "{}",
                        json!({
                            "id": criterion.id,
                            "project": criterion.project,
                            "text": criterion.text,
                            "positive_case": criterion.positive_case,
                            "negative_case": criterion.negative_case,
                            "created_at": criterion.created_at,
                        })
                    );
                } else {
                    println!(
                        "{}\t{}\t{}\t{}",
                        criterion.id,
                        criterion.text,
                        criterion.positive_case,
                        criterion.negative_case
                    );
                }
            }
            Ok(())
        }
        CriteriaAction::Sign { project } => {
            let master = open_master_key(data_dir)?;
            let hash =
                aerie_store::criteria::sign_criteria(pool, &master, &project, &actor.id).await?;
            append_audit(
                pool,
                Some(actor.id.as_str()),
                None,
                "criteria.signed",
                &json!({"project": &project, "criteria_hash": &hash}),
            )
            .await?;
            println!("{hash}");
            tracing::info!(project = %project, criteria_hash = %hash, "criteria signed");
            Ok(())
        }
        CriteriaAction::Show { project } => {
            let master = open_master_key(data_dir)?;
            let set = aerie_store::criteria::verify_criteria(pool, &master, &project)
                .await?
                .ok_or_else(|| {
                    AerieError::NotFound(format!("a signed criteria set for project {project}"))
                })?;
            let current = aerie_store::criteria::criteria_hash(pool, &project).await?;
            println!("criteria_hash\t{}", set.criteria_hash);
            println!("signer\t{}", set.signer);
            println!("signed_at\t{}", set.signed_at);
            if current != set.criteria_hash {
                eprintln!(
                    "criteria_stale: the current criteria hash is {current}, and the signed \
                     hash is {}; the owner must reconcile the set and sign it again",
                    set.criteria_hash
                );
            }
            Ok(())
        }
        CriteriaAction::Gap { action } => run_criteria_gap(pool, action).await,
    }
}

/// Runs one criteria gap command.
///
/// A bot files a proposal. Only the owner accepts or rejects one, and the
/// owner is the current user of the hub.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the hub has no owner or the proposal
/// does not exist, [`AerieError::Invalid`] for a refused proposal or decision,
/// and [`AerieError::Storage`] when the store fails.
async fn run_criteria_gap(pool: &sqlx::AnyPool, action: CriteriaGapAction) -> Result<()> {
    match action {
        CriteriaGapAction::Propose {
            project,
            id,
            text,
            positive_case,
            negative_case,
            reason,
            reporter,
        } => {
            let proposal = aerie_store::criteria_gap::propose(
                pool,
                &project,
                &id,
                &text,
                &positive_case,
                &negative_case,
                &reason,
                &reporter,
            )
            .await?;
            println!("{}", proposal.id);
            tracing::info!(
                project = %proposal.project,
                proposal = %proposal.id,
                proposed_id = %proposal.proposed_id,
                "criteria gap proposed"
            );
            Ok(())
        }
        CriteriaGapAction::List { project } => {
            let proposals = aerie_store::criteria_gap::open_proposals(pool, &project).await?;
            for proposal in proposals {
                println!(
                    "{}\t{}\t{}\t{}\t{}",
                    proposal.id,
                    proposal.proposed_id,
                    proposal.state.as_str(),
                    proposal.reporter,
                    proposal.text
                );
            }
            Ok(())
        }
        CriteriaGapAction::Accept { id } => {
            let owner = current_owner(pool).await?;
            let proposal =
                aerie_store::criteria_gap::accept(pool, &id, &owner.user_id.to_string()).await?;
            println!("{}", proposal.proposed_id);
            eprintln!(
                "criteria_stale: criterion {} is now in project {} and the signed criteria set \
                 is stale; the owner must sign the set again",
                proposal.proposed_id, proposal.project
            );
            tracing::info!(
                project = %proposal.project,
                proposal = %proposal.id,
                criterion = %proposal.proposed_id,
                "criteria gap accepted"
            );
            Ok(())
        }
        CriteriaGapAction::Reject { id } => {
            let owner = current_owner(pool).await?;
            let proposal =
                aerie_store::criteria_gap::reject(pool, &id, &owner.user_id.to_string()).await?;
            println!("{}\t{}", proposal.id, proposal.state.as_str());
            tracing::info!(
                project = %proposal.project,
                proposal = %proposal.id,
                "criteria gap rejected"
            );
            Ok(())
        }
    }
}

/// Runs one deterministic workflow command.
///
/// Every create and every advance writes an audit row with the workflow
/// identifier, the transition number, and the event. A fact value never goes
/// into the audit log.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when a definition or facts file cannot be
/// read, [`AerieError::Invalid`] when a definition or facts file does not
/// load, [`AerieError::NotFound`] when an identifier names no instance, and
/// [`AerieError::Storage`] when the store fails.
async fn run_workflow(pool: &sqlx::AnyPool, action: WorkflowAction) -> Result<()> {
    match action {
        WorkflowAction::Check { definition } => {
            let definition = read_definition(&definition)?;
            println!("initial\t{}", definition.initial_state());
            for name in definition.states().keys() {
                println!("state\t{name}");
            }
            println!("default\t{}", definition.default_target());
            println!("hash\t{}", definition.definition_hash());
            Ok(())
        }
        WorkflowAction::Create {
            project,
            definition,
        } => {
            let definition = read_definition(&definition)?;
            let id = aerie_store::workflow::create(pool, &project, &definition).await?;
            append_audit(
                pool,
                local_actor(),
                None,
                "workflow.created",
                &json!({"workflow_id": &id, "project": &project}),
            )
            .await?;
            println!("{id}");
            tracing::info!(workflow_id = %id, project = %project, "workflow created");
            Ok(())
        }
        WorkflowAction::Advance {
            id,
            transition,
            event,
            actor,
            facts,
            ci_state,
            ci_commit,
            head_commit,
            checks_signed_by_author,
            evidence_hash_present,
            dwell_minutes,
            dwell_limit_minutes,
        } => {
            let facts = read_facts(
                facts.as_deref(),
                ci_state,
                ci_commit,
                head_commit,
                checks_signed_by_author,
                evidence_hash_present,
                dwell_minutes,
                dwell_limit_minutes,
            )?;
            let outcome =
                aerie_store::workflow::advance(pool, &id, transition, &event, &actor, &facts)
                    .await?;
            append_audit(
                pool,
                local_actor(),
                None,
                "workflow.advanced",
                &json!({
                    "workflow_id": &id,
                    "transition_number": transition,
                    "event": &event,
                }),
            )
            .await?;
            println!("{}\t{}\t{}", outcome.state, outcome.event, outcome.reason);
            tracing::info!(
                workflow_id = %id,
                transition_number = transition,
                event = %event,
                "workflow advanced"
            );
            Ok(())
        }
        WorkflowAction::Events { id } => {
            for row in aerie_store::workflow::events(pool, &id).await? {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    row.transition_number,
                    row.from_state,
                    row.to_state,
                    row.event,
                    row.actor,
                    row.reason,
                    row.created_at
                );
            }
            Ok(())
        }
    }
}

/// Reads the bundle hash from the commit status of one commit.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the source or the master key is missing,
/// [`AerieError::Crypto`] when the sealed token cannot be opened, and
/// [`AerieError::Invalid`] when the host refuses the request or the status is not usable.
async fn expected_hash_from_status(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    name: &str,
    commit: &str,
) -> Result<String> {
    let source = aerie_store::commit_status::get(pool, name)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("commit status source {name}")))?;
    let secrets = open_master(data_dir)?;
    crate::git_host::expected_hash(&secrets, &source, commit).await
}

/// Runs one commit status source command.
///
/// A token is read from standard input and sealed before it is written, so it never appears in the
/// process list and never appears in the store. Nothing prints it back.
async fn run_commit_status(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    action: StatusAction,
) -> Result<()> {
    match action {
        StatusAction::Add {
            name,
            host,
            owner,
            repo,
            context,
            token_stdin,
        } => {
            if !token_stdin {
                return Err(AerieError::Invalid(
                    "give --token-stdin: a token on the command line is in the process list"
                        .to_owned(),
                ));
            }
            use std::io::Read as _;
            let mut input = String::new();
            std::io::stdin()
                .read_to_string(&mut input)
                .map_err(|e| AerieError::Storage(format!("read the token: {e}")))?;
            let token = input.trim();
            if token.is_empty() {
                return Err(AerieError::Invalid(
                    "the token read from standard input is empty".to_owned(),
                ));
            }
            let sealed = open_master(data_dir)?.seal(token)?;
            let actor = local_actor().map(str::to_owned);
            let source = aerie_store::commit_status::add(
                pool,
                aerie_store::commit_status::New {
                    name: &name,
                    host: &host,
                    owner: &owner,
                    repo: &repo,
                    context: &context,
                    sealed: &sealed,
                    created_by: actor.as_deref(),
                },
            )
            .await?;
            append_audit(
                pool,
                actor.as_deref(),
                None,
                "commit_status.added",
                &json!({
                    "source": &source.name,
                    "host": &source.host,
                    "owner": &source.owner,
                    "repo": &source.repo,
                    "context": &source.context,
                }),
            )
            .await?;
            println!(
                "{}	{}/{}	{}	{}",
                source.name, source.owner, source.repo, source.context, source.host
            );
            Ok(())
        }
        StatusAction::List => {
            for source in aerie_store::commit_status::list(pool).await? {
                println!(
                    "{}\t{}/{}\t{}\t{}\t{}",
                    source.name,
                    source.owner,
                    source.repo,
                    source.context,
                    source.host,
                    if source.sealed.is_empty() {
                        "no token"
                    } else {
                        "sealed"
                    }
                );
            }
            Ok(())
        }
        StatusAction::Remove { name } => {
            aerie_store::commit_status::remove(pool, &name).await?;
            append_audit(
                pool,
                local_actor(),
                None,
                "commit_status.removed",
                &json!({ "source": &name }),
            )
            .await?;
            println!("{name} removed");
            Ok(())
        }
    }
}

/// Runs one evidence bundle command.
///
/// A bundle that fails a hash check is a recorded quarantine and not an
/// error, so the command prints the state and exits with success. Every
/// receive writes one audit row with the bundle identifier, the commit, and
/// the state. A metric value never goes into the audit log.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the bundle file cannot be read,
/// [`AerieError::Invalid`] when the file is not a bundle,
/// [`AerieError::NotFound`] when an identifier names no bundle, and
/// [`AerieError::Storage`] when the store fails.
async fn run_evidence(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    action: EvidenceAction,
) -> Result<()> {
    match action {
        EvidenceAction::Receive {
            file,
            manifest_hash,
            from_status,
            source,
        } => {
            let text = std::fs::read_to_string(&file)
                .map_err(|e| AerieError::Config(format!("read {}: {e}", file.display())))?;
            let bundle = aerie_store::evidence::Bundle::from_json(&text)?;
            // The hash comes from the caller or from the Git host, and the second is a fact about
            // the commit rather than a value somebody pasted. A status that disagrees with the
            // artefact ends the command before a row is written: the artefact is not the one this
            // commit built, and a quarantine row is a record of a bundle the caller vouched for.
            let (manifest_hash, source) = match from_status {
                Some(name) => {
                    let status_hash =
                        expected_hash_from_status(data_dir, pool, &name, &bundle.commit_sha)
                            .await?;
                    let bundle_hash = bundle.bundle_hash()?;
                    if status_hash != bundle_hash {
                        append_audit(
                            pool,
                            local_actor(),
                            None,
                            "evidence.refused",
                            &json!({
                                "commit_sha": &bundle.commit_sha,
                                "source": &name,
                                "commit_status_hash": &status_hash,
                                "bundle_hash": &bundle_hash,
                            }),
                        )
                        .await?;
                        return Err(AerieError::Integrity(crate::git_host::disagreement(
                            &name,
                            &status_hash,
                            &bundle_hash,
                        )));
                    }
                    (status_hash, format!("commit-status:{name}"))
                }
                None => (
                    manifest_hash.ok_or_else(|| {
                        AerieError::Invalid(
                            "give --manifest-hash or --from-status: the expected hash has to come \
                             from somewhere"
                                .to_owned(),
                        )
                    })?,
                    source,
                ),
            };
            let received =
                aerie_store::evidence::receive(pool, &text, &manifest_hash, &source).await?;
            let status = received.status().as_str();
            append_audit(
                pool,
                local_actor(),
                None,
                "evidence.received",
                &json!({
                    "bundle_id": received.id(),
                    "commit_sha": &bundle.commit_sha,
                    "status": status,
                }),
            )
            .await?;
            println!("id\t{}", received.id());
            println!("commit_sha\t{}", bundle.commit_sha);
            println!("manifest_hash\t{manifest_hash}");
            println!("status\t{status}");
            if let Some(reason) = received.reason() {
                println!("reason\t{reason}");
            }
            tracing::info!(
                bundle_id = received.id(),
                status,
                "evidence bundle received"
            );
            Ok(())
        }
        EvidenceAction::Status { action } => run_commit_status(data_dir, pool, action).await,
        EvidenceAction::Show { id } => {
            let record = aerie_store::evidence::get(pool, &id)
                .await?
                .ok_or_else(|| AerieError::NotFound(format!("evidence bundle {id}")))?;
            println!("id\t{}", record.id);
            println!("commit_sha\t{}", record.commit_sha);
            println!("criteria_hash\t{}", record.criteria_hash);
            println!("manifest_hash\t{}", record.manifest_hash);
            println!("bundle_hash\t{}", record.bundle_hash);
            println!("status\t{}", record.status.as_str());
            println!("source\t{}", record.source);
            println!("received_at\t{}", record.received_at);
            if let Some(reason) = &record.reason {
                println!("reason\t{reason}");
            }
            if let Some(facts) = aerie_store::evidence::facts(pool, &record.id).await? {
                println!("metric\ttest_total\t{}", facts.test_total);
                println!("metric\ttest_failed\t{}", facts.test_failed);
                println!("metric\tmutation_score\t{}", facts.mutation_score);
                println!("metric\tacceptance_covered\t{}", facts.acceptance_covered);
                println!("metric\tacceptance_total\t{}", facts.acceptance_total);
                println!("metric\tscan_result\t{}", facts.scan_result);
                println!("metric\tpath_policy_result\t{}", facts.path_policy_result);
                println!("metric\tholdout_run\t{}", facts.holdout_run);
            }
            Ok(())
        }
        EvidenceAction::List { commit } => {
            for record in aerie_store::evidence::list(pool, &commit).await? {
                println!(
                    "{}\t{}\t{}\t{}\t{}",
                    record.id,
                    record.commit_sha,
                    record.status.as_str(),
                    record.reason.as_deref().unwrap_or("-"),
                    record.received_at
                );
            }
            Ok(())
        }
    }
}

/// Runs one unknown-failure lane command.
///
/// The data goes to standard output and the messages go to standard error.
/// Each stage change writes one audit row inside the store, so this function
/// adds no audit row of its own and never prints the detail text.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a value is empty or the case is in the
/// wrong stage, [`AerieError::NotFound`] when an identifier names no case, and
/// [`AerieError::Storage`] when the store fails.
async fn run_unclassified(pool: &sqlx::AnyPool, action: UnclassifiedAction) -> Result<()> {
    match action {
        UnclassifiedAction::Enter {
            project,
            subject,
            machine,
            reason,
            detail,
        } => {
            let case = aerie_store::unclassified::enter(
                pool,
                &project,
                &subject,
                machine.as_deref(),
                reason.to_store(),
                &detail,
            )
            .await?;
            print_case(&case);
            tracing::info!(case_id = %case.id, project = %case.project, "unclassified case entered");
            Ok(())
        }
        UnclassifiedAction::Show { id } => {
            let case = aerie_store::unclassified::get(pool, &id)
                .await?
                .ok_or_else(|| AerieError::NotFound(format!("unclassified case {id}")))?;
            print_case(&case);
            Ok(())
        }
        UnclassifiedAction::List => {
            for case in aerie_store::unclassified::list(pool).await? {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    case.id,
                    case.project,
                    case.subject,
                    case.reason.as_str(),
                    case.stage.as_str(),
                    case.created_at
                );
            }
            Ok(())
        }
        UnclassifiedAction::Snapshot { id, bundle_hash } => {
            let case = aerie_store::unclassified::snapshot(pool, &id, &bundle_hash).await?;
            print_case(&case);
            tracing::info!(case_id = %case.id, stage = case.stage.as_str(), "case snapshotted");
            Ok(())
        }
        UnclassifiedAction::Triage {
            id,
            cause,
            remedy,
            family,
            model,
            worker_model,
        } => {
            aerie_store::families::record(
                pool,
                &model,
                Some(&family),
                aerie_store::families::Source::ProviderMetadata,
            )
            .await?;
            aerie_store::families::independent(pool, &model, &worker_model).await?;
            let case =
                aerie_store::unclassified::triage(pool, &id, &cause, &remedy, &family).await?;
            print_case(&case);
            tracing::info!(case_id = %case.id, stage = case.stage.as_str(), "case triaged");
            Ok(())
        }
        UnclassifiedAction::Promote {
            id,
            code,
            postmortem,
            recovery,
            detector,
        } => {
            let case = aerie_store::unclassified::promote(
                pool,
                &id,
                &code,
                &postmortem,
                &recovery,
                &detector,
            )
            .await?;
            print_case(&case);
            tracing::info!(
                case_id = %case.id,
                stage = case.stage.as_str(),
                code = %code,
                "case promoted"
            );
            Ok(())
        }
    }
}

/// Runs one retrospective command.
///
/// The data goes to standard output and the messages go to standard error.
/// The store writes one audit row for an open and for each raised candidate,
/// so this function adds no audit row of its own and never prints a note.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a value is empty or the spend passes
/// the budget, [`AerieError::NotFound`] when an identifier names no
/// retrospective, and [`AerieError::Storage`] when the store fails.
/// Runs one plugin command.
///
/// The install path verifies the manifest before a row exists, so a plugin that
/// does not verify never reaches the store. The handshake starts the server
/// from the stored manifest, lists its tools, and stores them; a server that
/// does not answer is quarantined by the transport, and its tools never reach
/// the tool list.
async fn run_plugin(pool: &sqlx::AnyPool, action: PluginAction) -> Result<()> {
    match action {
        PluginAction::Install {
            manifest,
            key,
            known_publisher,
        } => {
            let text = std::fs::read_to_string(&manifest).map_err(|error| {
                AerieError::Config(format!("cannot read {}: {error}", manifest.display()))
            })?;
            let (parsed, trust) =
                aerie_mcp::manifest::Manifest::open(&text, &key, known_publisher)?;
            let verified = matches!(trust, aerie_mcp::manifest::Trust::Verified);
            let plugin = aerie_store::plugins::install(pool, &parsed, verified).await?;
            println!(
                "{}\t{}\t{}\t{}",
                plugin.id,
                plugin.plugin_id,
                plugin.version,
                trust_label(trust)
            );
            tracing::info!(
                plugin_row = %plugin.id,
                plugin_id = %plugin.plugin_id,
                version = %plugin.version,
                "plugin installed"
            );
            Ok(())
        }
        PluginAction::List => {
            for plugin in aerie_store::plugins::list(pool).await? {
                println!(
                    "{}\t{}\t{}\t{}\t{}",
                    plugin.id,
                    plugin.plugin_id,
                    plugin.version,
                    plugin.state.as_str(),
                    plugin.publisher
                );
            }
            Ok(())
        }
        PluginAction::Show { id } => {
            let plugin = aerie_store::plugins::get(pool, &id)
                .await?
                .ok_or_else(|| AerieError::NotFound(format!("plugin {id}")))?;
            println!("id\t{}", plugin.id);
            println!("plugin_id\t{}", plugin.plugin_id);
            println!("kind\t{}", plugin.kind);
            println!("version\t{}", plugin.version);
            println!("publisher\t{}", plugin.publisher);
            println!("state\t{}", plugin.state.as_str());
            println!("manifest_sha256\t{}", plugin.manifest_sha256);
            for (kind, value) in aerie_store::plugins::permissions(pool, &id).await? {
                println!("permission\t{}\t{}", kind.as_str(), value);
            }
            Ok(())
        }
        PluginAction::Handshake { id } => {
            let tools = handshake(pool, &id).await?;
            for tool in &tools {
                println!("{tool}");
            }
            Ok(())
        }
        PluginAction::Tools => {
            for (plugin, tool) in aerie_store::plugins::tools(pool).await? {
                println!("{plugin}\t{}", tool.tool_name);
            }
            Ok(())
        }
        PluginAction::Quarantine { id } => {
            set_plugin_state(pool, &id, PluginState::Quarantined).await
        }
        PluginAction::Restore { id } => set_plugin_state(pool, &id, PluginState::Installed).await,
        PluginAction::Uninstall { id } => {
            set_plugin_state(pool, &id, PluginState::Uninstalled).await
        }
    }
}

/// Returns the short label of a trust decision.
fn trust_label(trust: aerie_mcp::manifest::Trust) -> &'static str {
    match trust {
        aerie_mcp::manifest::Trust::Verified => "verified",
        aerie_mcp::manifest::Trust::UnverifiedPublisher => "unverified-publisher",
        aerie_mcp::manifest::Trust::Refused { .. } => "refused",
    }
}

/// The store state that a plugin command moves to.
type PluginState = aerie_store::plugins::State;

/// Moves one plugin to a state and prints the result.
async fn set_plugin_state(pool: &sqlx::AnyPool, id: &str, state: PluginState) -> Result<()> {
    let plugin = aerie_store::plugins::set_state(pool, id, state).await?;
    println!("{}\t{}", plugin.id, plugin.state.as_str());
    tracing::info!(plugin_row = %plugin.id, state = plugin.state.as_str(), "plugin state changed");
    Ok(())
}

/// Starts one plugin, lists its tools, stores them, and returns their names.
async fn handshake(pool: &sqlx::AnyPool, id: &str) -> Result<Vec<String>> {
    let plugin = aerie_store::plugins::get(pool, id)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("plugin {id}")))?;
    if plugin.state != aerie_store::plugins::State::Installed {
        return Err(AerieError::PolicyDenied(format!(
            "plugin {id} is {}; only an installed plugin starts",
            plugin.state.as_str()
        )));
    }
    let manifest = aerie_store::plugins::manifest(pool, id).await?;
    // The entry point names the transport. A URL means an HTTP server, which may
    // reach only the hosts the manifest declared; anything else is a program,
    // which starts as a child with only the declared file roots.
    let listed = if manifest.entry_point.starts_with("http") {
        let limits = aerie_mcp::http::HttpLimits {
            allowed_hosts: manifest.permissions.network_hosts.clone(),
            ..aerie_mcp::http::HttpLimits::default()
        };
        let mut client = aerie_mcp::http::Client::connect(&manifest.entry_point, limits)?;
        client
            .initialize("aerie-hub", env!("CARGO_PKG_VERSION"))
            .await?;
        let listed = client.list_tools().await?;
        client.close().await?;
        listed
    } else {
        let roots = manifest
            .permissions
            .file_roots
            .iter()
            .map(std::path::PathBuf::from)
            .collect::<Vec<_>>();
        let mut server = aerie_mcp::stdio::Server::spawn(
            &manifest.entry_point,
            &[],
            &[],
            &roots,
            aerie_mcp::stdio::Limits::default(),
        )?;
        server
            .initialize("aerie-hub", env!("CARGO_PKG_VERSION"))
            .await?;
        let listed = server.list_tools().await?;
        server.close().await?;
        listed
    };
    let tools = listed
        .iter()
        .map(|tool| {
            let name = aerie_mcp::ToolName::new(&plugin.plugin_id, &tool.name)?;
            let schema = serde_json::to_string(&tool.input_schema)
                .map_err(|error| AerieError::Internal(format!("tool schema: {error}")))?;
            Ok((name.to_string(), schema))
        })
        .collect::<Result<Vec<_>>>()?;
    let stored = aerie_store::plugins::record_tools(pool, id, &tools).await?;
    tracing::info!(plugin_row = %id, tools = stored, "plugin handshake finished");
    Ok(tools.into_iter().map(|(name, _)| name).collect())
}

async fn run_retrospective(pool: &sqlx::AnyPool, action: RetrospectiveAction) -> Result<()> {
    match action {
        RetrospectiveAction::Open {
            project,
            subject,
            trigger,
            case_id,
        } => {
            let id = aerie_store::retrospective::open(
                pool,
                &project,
                &subject,
                trigger.to_store(),
                case_id.as_deref(),
            )
            .await?;
            println!("{id}");
            tracing::info!(retrospective_id = %id, project = %project, "retrospective opened");
            Ok(())
        }
        RetrospectiveAction::OpenCase { case_id } => {
            let id =
                aerie_store::retrospective::open_retrospective_for_case(pool, &case_id).await?;
            println!("{id}");
            tracing::info!(retrospective_id = %id, case_id = %case_id, "retrospective opened");
            Ok(())
        }
        RetrospectiveAction::Finding {
            id,
            mechanism,
            class,
            note,
            spent,
        } => {
            let raised = aerie_store::retrospective::record_finding(
                pool,
                &id,
                &mechanism,
                class.to_store(),
                &note,
                spent,
            )
            .await?;
            if let Some(candidate) = raised {
                println!(
                    "guardrail_candidate\t{}\t{}",
                    candidate.mechanism, candidate.occurrences
                );
                tracing::info!(
                    mechanism = %candidate.mechanism,
                    occurrences = candidate.occurrences,
                    "guardrail candidate raised"
                );
            }
            Ok(())
        }
        RetrospectiveAction::Show { id } => {
            let (record, findings) = aerie_store::retrospective::retrospective(pool, &id)
                .await?
                .ok_or_else(|| AerieError::NotFound(format!("retrospective {id}")))?;
            println!("id\t{}", record.id);
            println!("project\t{}", record.project);
            println!("subject\t{}", record.subject);
            println!("trigger\t{}", record.trigger.as_str());
            println!("case_id\t{}", record.case_id.as_deref().unwrap_or("-"));
            println!("budget_tokens\t{}", record.budget_tokens);
            println!("spent_tokens\t{}", record.spent_tokens);
            println!("created_at\t{}", record.created_at);
            for finding in findings {
                println!(
                    "finding\t{}\t{}\t{}\t{}",
                    finding.mechanism,
                    finding.class.as_str(),
                    finding.created_at,
                    finding.note
                );
            }
            Ok(())
        }
        RetrospectiveAction::Candidates => {
            for candidate in aerie_store::retrospective::candidates(pool).await? {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    candidate.mechanism,
                    candidate.class.as_str(),
                    candidate.occurrences,
                    candidate.threshold,
                    candidate.raised_at,
                    candidate.retrospective_id
                );
            }
            Ok(())
        }
    }
}

/// Prints one case as tab-separated fields.
fn print_case(case: &aerie_store::unclassified::Case) {
    println!("id\t{}", case.id);
    println!("project\t{}", case.project);
    println!("subject\t{}", case.subject);
    println!("reason\t{}", case.reason.as_str());
    println!("stage\t{}", case.stage.as_str());
    println!(
        "bundle_hash\t{}",
        case.bundle_hash.as_deref().unwrap_or("-")
    );
    println!(
        "triage_cause\t{}",
        case.triage_cause.as_deref().unwrap_or("-")
    );
    println!(
        "triage_remedy\t{}",
        case.triage_remedy.as_deref().unwrap_or("-")
    );
    println!(
        "triage_family\t{}",
        case.triage_family.as_deref().unwrap_or("-")
    );
    println!("created_at\t{}", case.created_at);
    println!("updated_at\t{}", case.updated_at);
}

/// Loads one workflow definition file.
fn read_definition(path: &Path) -> Result<aerie_store::workflow::Definition> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| AerieError::Config(format!("read {}: {e}", path.display())))?;
    aerie_store::workflow::Definition::from_json(&text)
}

/// Builds the guard facts from a file or from the command line flags.
#[allow(clippy::too_many_arguments)]
fn read_facts(
    path: Option<&Path>,
    ci_state: Option<String>,
    ci_commit: Option<String>,
    head_commit: Option<String>,
    checks_signed_by_author: bool,
    evidence_hash_present: bool,
    dwell_minutes: u64,
    dwell_limit_minutes: u64,
) -> Result<aerie_store::workflow::Facts> {
    if let Some(path) = path {
        let text = std::fs::read_to_string(path)
            .map_err(|e| AerieError::Config(format!("read {}: {e}", path.display())))?;
        return serde_json::from_str(&text)
            .map_err(|e| AerieError::Invalid(format!("workflow facts: {e}")));
    }
    Ok(aerie_store::workflow::Facts {
        ci_state,
        ci_commit,
        head_commit,
        checks_signed_by_author,
        evidence_hash_present,
        dwell_minutes,
        dwell_limit_minutes,
    })
}

fn print_tasks(tasks: &[aerie_store::tasks::Task], json_rows: bool) -> Result<()> {
    if json_rows {
        for task in tasks {
            let row = json!({
                "id": task.id,
                "parent": task.parent,
                "title": task.title,
                "state": task.state,
                "machine": task.machine,
                "result": task.result,
            });
            let text = serde_json::to_string(&row)
                .map_err(|e| AerieError::Internal(format!("task json: {e}")))?;
            println!("{text}");
        }
        return Ok(());
    }
    println!("ID\tSTATE\tMACHINE\tPARENT\tTITLE");
    for task in tasks {
        println!(
            "{}\t{}\t{}\t{}\t{}",
            task.id,
            task.state,
            task.machine.as_deref().unwrap_or("-"),
            task.parent.as_deref().unwrap_or("-"),
            task.title
        );
    }
    Ok(())
}

#[allow(
    clippy::too_many_arguments,
    reason = "every argument is one flag of `aerie-hub run`, and a struct here would be a \
              second copy of the flag list"
)]
async fn run_job(
    data_dir: &std::path::Path,
    machine: &str,
    cwd: Option<String>,
    timeout_secs: u64,
    approval: Option<String>,
    secrets: Vec<String>,
    container: Option<String>,
    network: &str,
    argv: &[String],
) -> Result<()> {
    let job_id = match crate::admin::call(
        data_dir,
        &crate::admin::Request::Run {
            machine: machine.to_owned(),
            argv: argv.to_vec(),
            cwd: cwd.unwrap_or_else(|| ".".to_owned()),
            timeout_secs,
            approval,
            container,
            secrets,
            network: network.to_owned(),
            subtask: None,
            requested_by: None,
        },
    )
    .await?
    {
        crate::admin::Response::Accepted { job_id } => job_id,
        crate::admin::Response::Rejected { code, message } => {
            return Err(rejection(&code, &message));
        }
        other => {
            return Err(AerieError::Protocol(format!(
                "the listener sent an unexpected answer: {other:?}"
            )));
        }
    };
    tracing::info!(job_id = %job_id, machine_id = %machine, "job queued");

    let deadline = std::time::Duration::from_secs(timeout_secs.saturating_add(30));
    let started = std::time::Instant::now();
    loop {
        let answer = crate::admin::call(
            data_dir,
            &crate::admin::Request::JobStatus {
                job: job_id.clone(),
            },
        )
        .await?;
        let crate::admin::Response::Status {
            status,
            exit_code,
            stdout,
            stderr,
            output_gap,
            reason,
        } = answer
        else {
            return Err(AerieError::Protocol(
                "the listener sent an unexpected answer".to_owned(),
            ));
        };
        if aerie_store::jobs::is_terminal(&status) {
            print!("{stdout}");
            eprint!("{stderr}");
            // A machine that refused the job says why. Without this the operator
            // reads "failed" and the reason stays on the machine's own log.
            if let Some(reason) = reason.as_deref() {
                eprintln!("aerie-hub run: {reason}");
            }
            tracing::info!(
                job_id = %job_id,
                status = %status,
                exit_code = ?exit_code,
                output_gap,
                reason = reason.as_deref().unwrap_or(""),
                "job finished"
            );
            return match status.as_str() {
                "exited" => Ok(()),
                "cancelled" => Err(AerieError::Cancelled(format!("job {job_id}"))),
                other => Err(AerieError::Internal(format!(
                    "the job ended with status {other}"
                ))),
            };
        }
        if started.elapsed() > deadline {
            // Leaving the job in the queue after telling the operator it did not
            // finish would run the work anyway, later, with nobody waiting.
            let cancelled = crate::admin::call(
                data_dir,
                &crate::admin::Request::Cancel {
                    job: job_id.clone(),
                },
            )
            .await;
            let outcome = match cancelled {
                Ok(_) => "it was cancelled",
                Err(_) => "it could not be cancelled, so it may still run",
            };
            return Err(AerieError::Internal(format!(
                "the job did not finish within {timeout_secs}s, and {outcome}: job {job_id}"
            )));
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// Rebuilds an error from a refusal, so a caller sees the same code.
/// Runs one file action over the admin channel.
///
/// The hub sends the request on the authenticated session of the machine and
/// waits up to 30 seconds for the result.
/// Returns the window size of the local terminal, or a default.
///
/// The terminal command needs a Unix host.
///
/// The command line has no terminal library, so it asks `stty` for the size.
/// A standard input that is not a terminal, or a host without `stty`, gives 80
/// by 24.
#[cfg(unix)]
fn terminal_size() -> (u16, u16) {
    let output = std::process::Command::new("stty")
        .arg("size")
        .stdin(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::null())
        .output();
    if let Ok(output) = output {
        let text = String::from_utf8_lossy(&output.stdout);
        let mut parts = text.split_whitespace();
        if let (Some(rows), Some(cols)) = (parts.next(), parts.next())
            && let (Ok(rows), Ok(cols)) = (rows.parse::<u16>(), cols.parse::<u16>())
        {
            return (cols, rows);
        }
    }
    (80, 24)
}

/// The terminal attributes that raw mode changes.
///
/// A test can implement this trait with a plain value, so no real terminal is
/// needed to check the raw attributes.
#[cfg(unix)]
trait RawAttributes {
    /// Returns the input modes.
    fn input_modes(&mut self) -> &mut rustix::termios::InputModes;
    /// Returns the output modes.
    fn output_modes(&mut self) -> &mut rustix::termios::OutputModes;
    /// Returns the local modes.
    fn local_modes(&mut self) -> &mut rustix::termios::LocalModes;
    /// Sets the minimum number of bytes for one read.
    fn set_min(&mut self, value: u8);
    /// Sets the read timeout in tenths of a second.
    fn set_time(&mut self, value: u8);
}

#[cfg(unix)]
impl RawAttributes for rustix::termios::Termios {
    fn input_modes(&mut self) -> &mut rustix::termios::InputModes {
        &mut self.input_modes
    }

    fn output_modes(&mut self) -> &mut rustix::termios::OutputModes {
        &mut self.output_modes
    }

    fn local_modes(&mut self) -> &mut rustix::termios::LocalModes {
        &mut self.local_modes
    }

    fn set_min(&mut self, value: u8) {
        self.special_codes[rustix::termios::SpecialCodeIndex::VMIN] = value;
    }

    fn set_time(&mut self, value: u8) {
        self.special_codes[rustix::termios::SpecialCodeIndex::VTIME] = value;
    }
}

/// Computes the raw attributes from the given attributes.
///
/// Raw mode disables canonical input, local echo, signal keys, flow control,
/// and carriage return translation on input, and output processing. A read
/// then returns at least one byte, and there is no read timeout.
#[cfg(unix)]
fn raw_attributes<A: RawAttributes + Clone>(saved: &A) -> A {
    use rustix::termios::{InputModes, LocalModes, OutputModes};

    let mut raw = saved.clone();
    raw.local_modes().remove(
        LocalModes::ICANON
            | LocalModes::ECHO
            | LocalModes::ECHONL
            | LocalModes::IEXTEN
            | LocalModes::ISIG,
    );
    raw.input_modes()
        .remove(InputModes::IXON | InputModes::ICRNL);
    raw.output_modes().remove(OutputModes::OPOST);
    raw.set_min(1);
    raw.set_time(0);
    raw
}

/// The terminal operations that the raw mode guard needs.
///
/// A test can implement this trait with a substitute, so the guard can be
/// checked without a real terminal.
#[cfg(unix)]
trait TerminalControl {
    /// The saved attributes of the terminal.
    type State: RawAttributes + Clone;

    /// Reads the current attributes.
    ///
    /// # Errors
    ///
    /// Returns the error of the system call.
    fn attributes(&self) -> std::result::Result<Self::State, rustix::io::Errno>;

    /// Applies attributes to the terminal.
    ///
    /// # Errors
    ///
    /// Returns the error of the system call.
    fn apply(&self, attributes: &Self::State) -> std::result::Result<(), rustix::io::Errno>;
}

/// Standard input as the terminal of a terminal session.
#[cfg(unix)]
struct StandardInput;

#[cfg(unix)]
impl TerminalControl for StandardInput {
    type State = rustix::termios::Termios;

    fn attributes(&self) -> std::result::Result<Self::State, rustix::io::Errno> {
        rustix::termios::tcgetattr(std::io::stdin())
    }

    fn apply(&self, attributes: &Self::State) -> std::result::Result<(), rustix::io::Errno> {
        rustix::termios::tcsetattr(
            std::io::stdin(),
            rustix::termios::OptionalActions::Now,
            attributes,
        )
    }
}

/// The number of live raw mode guards.
#[cfg(unix)]
static RAW_MODE_DEPTH: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A terminal in raw mode.
///
/// The first guard saves the attributes of the terminal and switches it to
/// raw mode. A later guard does not save or change the attributes again, so it
/// cannot clobber the first save. The guard that saved the attributes restores
/// them when it is the last guard to drop, so an error, a panic, and a normal
/// return all restore the terminal. Guards must drop in the reverse order of
/// creation, which nested scopes and the current caller give.
#[cfg(unix)]
struct RawMode<C: TerminalControl> {
    control: C,
    saved: Option<C::State>,
}

#[cfg(unix)]
impl<C: TerminalControl> RawMode<C> {
    /// Saves the terminal attributes and switches the terminal to raw mode.
    ///
    /// # Errors
    ///
    /// Returns the error of the system call that reads or applies the
    /// attributes.
    fn new(control: C) -> std::result::Result<Self, rustix::io::Errno> {
        use std::sync::atomic::Ordering;

        if RAW_MODE_DEPTH.fetch_add(1, Ordering::SeqCst) > 0 {
            return Ok(Self {
                control,
                saved: None,
            });
        }
        let saved = match control.attributes() {
            Ok(saved) => saved,
            Err(error) => {
                RAW_MODE_DEPTH.fetch_sub(1, Ordering::SeqCst);
                return Err(error);
            }
        };
        if let Err(error) = control.apply(&raw_attributes(&saved)) {
            RAW_MODE_DEPTH.fetch_sub(1, Ordering::SeqCst);
            return Err(error);
        }
        Ok(Self {
            control,
            saved: Some(saved),
        })
    }
}

#[cfg(unix)]
impl<C: TerminalControl> Drop for RawMode<C> {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering;

        let remaining = RAW_MODE_DEPTH
            .fetch_sub(1, Ordering::SeqCst)
            .saturating_sub(1);
        if remaining == 0
            && let Some(saved) = self.saved.take()
            && let Err(error) = self.control.apply(&saved)
        {
            tracing::warn!(%error, "restore the terminal mode");
        }
    }
}

/// Copies the local standard input to a terminal connection.
///
/// The thread stops at the end of standard input, or after Ctrl+]. The last
/// bytes before Ctrl+] are sent first, so a paste that ends with the close
/// character still arrives. A read of zero bytes means the end of standard
/// input, so the thread sends a close in that case.
#[cfg(unix)]
fn feed_terminal(control: &tokio::sync::mpsc::UnboundedSender<crate::admin::PtyRequest>) {
    use std::io::Read as _;
    let control = control.clone();
    std::thread::spawn(move || {
        let mut buffer = [0u8; 4096];
        let mut stdin = std::io::stdin();
        loop {
            let read = match stdin.read(&mut buffer) {
                // Zero bytes is the end of the input.
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            let chunk = &buffer[..read];
            let (data, close) = match chunk.iter().position(|byte| *byte == 0x1d) {
                Some(index) => (&chunk[..index], true),
                None => (chunk, false),
            };
            if !data.is_empty()
                && control
                    .send(crate::admin::PtyRequest::Input {
                        data_hex: aerie_core::hash::hex_encode(data),
                    })
                    .is_err()
            {
                return;
            }
            if close {
                let _ = control.send(crate::admin::PtyRequest::Close);
                return;
            }
        }
        let _ = control.send(crate::admin::PtyRequest::Close);
    });
}

/// Opens one terminal and copies the local input and output to it.
///
/// The local terminal is in raw mode for the life of the session, so a
/// full-screen program can draw and the remote program owns the echo. The
/// guard restores the terminal before this function returns, so the caller
/// prints any message to a cooked terminal. Because raw mode turns off the
/// signal keys, Ctrl+C arrives as the byte `0x03` and is sent to the remote
/// command. Ctrl+] and the end of standard input close the terminal. A
/// standard input that is not a terminal stays in its current mode.
#[cfg(unix)]
async fn run_pty(
    data_dir: &Path,
    machine: &str,
    cwd: &str,
    approval: Option<String>,
    argv: &[String],
) -> Result<()> {
    use std::io::IsTerminal as _;

    let (cols, rows) = terminal_size();
    let request = crate::admin::Request::PtyOpen {
        machine: machine.to_owned(),
        argv: argv.to_vec(),
        cwd: cwd.to_owned(),
        cols,
        rows,
        read_only: false,
        approval,
    };
    let mut session = crate::admin::pty_session(data_dir, &request).await?;
    // The guard lives to the end of this function. A pipe or a test keeps its
    // current mode, so the command still works in a script.
    let _raw =
        if std::io::stdin().is_terminal() {
            Some(RawMode::new(StandardInput).map_err(|e| {
                AerieError::Config(format!("set the local terminal to raw mode: {e}"))
            })?)
        } else {
            None
        };
    feed_terminal(&session.control);

    #[cfg(unix)]
    let mut window_change =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::window_change())
            .map_err(|e| AerieError::Config(format!("listen for a window change: {e}")))?;
    #[cfg(unix)]
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
        .map_err(|e| AerieError::Config(format!("listen for an interrupt: {e}")))?;

    let mut stdout = std::io::stdout();
    loop {
        tokio::select! {
            event = session.events.recv() => {
                match event {
                    Some(crate::admin::PtyEvent::Opened { terminal_id }) => {
                        if std::io::stderr().is_terminal() {
                            eprintln!("terminal {terminal_id} open; Ctrl+] closes it");
                        }
                    }
                    Some(crate::admin::PtyEvent::Output { data_hex }) => {
                        let bytes = aerie_core::hash::hex_decode(&data_hex).map_err(|e| {
                            AerieError::Protocol(format!("the terminal output is not hex: {e}"))
                        })?;
                        stdout
                            .write_all(&bytes)
                            .and_then(|()| stdout.flush())
                            .map_err(|e| AerieError::Storage(format!("write standard output: {e}")))?;
                    }
                    Some(crate::admin::PtyEvent::Closed { exit_code }) => {
                        tracing::info!(exit_code = ?exit_code, "terminal closed");
                        // A command that failed must not look like a command that worked: the
                        // caller's exit status is the only thing a script reads. An unknown code
                        // stays a success, because inventing a failure is worse than leaving it.
                        return match exit_code {
                            Some(code) if code != 0 => Err(AerieError::Internal(format!(
                                "the command exited with status {code}"
                            ))),
                            _ => Ok(()),
                        };
                    }
                    Some(crate::admin::PtyEvent::Error { message }) => {
                        return Err(AerieError::Internal(message));
                    }
                    Some(crate::admin::PtyEvent::Rejected { code, message }) => {
                        return Err(rejection(&code, &message));
                    }
                    // The hub closed the channel without saying how the terminal ended. That is
                    // not success: a refusal, a crash, and a lost event all look the same from
                    // here, and reporting them as success is how a refused command looked like it
                    // had run (issue #44).
                    None => {
                        return Err(AerieError::Protocol(
                            "the terminal ended without an answer from the hub; the command did \
                             not run"
                                .to_owned(),
                        ));
                    }
                }
            }
            _ = window_change.recv() => {
                let (cols, rows) = terminal_size();
                let _ = session.control.send(crate::admin::PtyRequest::Resize { cols, rows });
            }
            _ = interrupt.recv() => {
                let _ = session.control.send(crate::admin::PtyRequest::Input {
                    data_hex: aerie_core::hash::hex_encode(&[0x03]),
                });
            }
        }
    }
}

/// Reports that a terminal needs a Unix host.
///
/// # Errors
///
/// Always returns [`AerieError::Config`].
#[cfg(not(unix))]
async fn run_pty(
    _data_dir: &Path,
    _machine: &str,
    _cwd: &str,
    _approval: Option<String>,
    _argv: &[String],
) -> Result<()> {
    Err(AerieError::Config(
        "a terminal needs a Unix host".to_owned(),
    ))
}

/// Closes one terminal that the listener opened.
async fn close_pty(data_dir: &Path, id: &str) -> Result<()> {
    match crate::admin::call(
        data_dir,
        &crate::admin::Request::PtyClose {
            terminal: id.to_owned(),
        },
    )
    .await?
    {
        crate::admin::Response::Closed { terminal_id } => {
            println!("closed terminal {terminal_id}");
            Ok(())
        }
        crate::admin::Response::Rejected { code, message } => Err(rejection(&code, &message)),
        other => Err(AerieError::Protocol(format!(
            "the listener sent an unexpected answer: {other:?}"
        ))),
    }
}

async fn run_file(data_dir: &Path, action: FileAction) -> Result<()> {
    match action {
        FileAction::Get { machine, path, out } => file_get(data_dir, machine, &path, out).await,
        FileAction::Put {
            machine,
            path,
            input,
        } => file_put(data_dir, machine, &path, input).await,
    }
}

async fn file_get(
    data_dir: &Path,
    machine: String,
    path: &str,
    out: Option<PathBuf>,
) -> Result<()> {
    let answer = crate::admin::call(
        data_dir,
        &crate::admin::Request::FileRead {
            machine,
            path: path.to_owned(),
        },
    )
    .await?;
    let data_hex = match answer {
        crate::admin::Response::File {
            data_hex, error, ..
        } => {
            if let Some(error) = error {
                return Err(AerieError::PolicyDenied(error));
            }
            data_hex
        }
        crate::admin::Response::Rejected { code, message } => {
            return Err(rejection(&code, &message));
        }
        other => {
            return Err(AerieError::Protocol(format!(
                "the listener sent an unexpected answer: {other:?}"
            )));
        }
    };
    let bytes = aerie_core::hash::hex_decode(&data_hex)
        .map_err(|e| AerieError::Protocol(format!("the file result is not hex: {e}")))?;
    match out {
        Some(file) => {
            std::fs::write(&file, &bytes)
                .map_err(|e| AerieError::Storage(format!("write {}: {e}", file.display())))?;
            tracing::info!(path = %path, bytes = bytes.len(), "file written");
        }
        None => {
            let mut stdout = std::io::stdout();
            stdout
                .write_all(&bytes)
                .and_then(|()| stdout.flush())
                .map_err(|e| AerieError::Storage(format!("write standard output: {e}")))?;
        }
    }
    Ok(())
}

async fn file_put(
    data_dir: &Path,
    machine: String,
    path: &str,
    input: Option<PathBuf>,
) -> Result<()> {
    let bytes = match input {
        Some(file) => std::fs::read(&file)
            .map_err(|e| AerieError::Storage(format!("read {}: {e}", file.display())))?,
        None => {
            let mut buffer = Vec::new();
            std::io::stdin()
                .read_to_end(&mut buffer)
                .map_err(|e| AerieError::Storage(format!("read standard input: {e}")))?;
            buffer
        }
    };
    // The channel carries the file as hex, so a file above the agent's own
    // cap is refused here with the number rather than after a round trip
    // that answers "the request is too large".
    if bytes.len() > FILE_LIMIT {
        return Err(AerieError::Invalid(format!(
            "the file is {} bytes and the file tool carries up to {FILE_LIMIT}",
            bytes.len()
        )));
    }
    let answer = crate::admin::call(
        data_dir,
        &crate::admin::Request::FileWrite {
            machine,
            path: path.to_owned(),
            data_hex: aerie_core::hash::hex_encode(&bytes),
        },
    )
    .await?;
    match answer {
        crate::admin::Response::File { error, .. } => {
            if let Some(error) = error {
                return Err(AerieError::PolicyDenied(error));
            }
            tracing::info!(path = %path, bytes = bytes.len(), "file written");
            Ok(())
        }
        crate::admin::Response::Rejected { code, message } => Err(rejection(&code, &message)),
        other => Err(AerieError::Protocol(format!(
            "the listener sent an unexpected answer: {other:?}"
        ))),
    }
}

fn rejection(code: &str, message: &str) -> AerieError {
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

/// Runs the checks that need no secret and change nothing.
async fn doctor(data_dir: &std::path::Path, store: &Store, as_json: bool) -> Result<()> {
    use aerie_installer::doctor::Report;

    let mut report = Report::new();
    let pool = store.pool();

    doctor_schema(&mut report, store).await;
    doctor_owner(&mut report, pool).await;
    doctor_master_key(&mut report, data_dir);
    doctor_recovery(&mut report, pool).await;
    doctor_audit_chain(&mut report, pool).await;
    doctor_policy_bundle(&mut report, pool).await;
    doctor_admin_channel(&mut report, data_dir);
    doctor_backup(&mut report, pool).await;
    doctor_fleet(&mut report, pool).await;
    doctor_machines(&mut report, pool).await;
    doctor_tailscale(&mut report);

    if as_json {
        println!("{}", report.to_json()?);
    } else {
        print!("{}", report.render());
    }
    if report.failed() {
        return Err(AerieError::Internal(format!(
            "{} checks failed",
            report.failures()
        )));
    }
    Ok(())
}

async fn doctor_schema(report: &mut aerie_installer::doctor::Report, store: &Store) {
    use aerie_installer::doctor::Finding;
    match store.schema_version().await {
        Ok(version) => report.push(Finding::pass(
            "schema",
            &format!("{version} migrations applied"),
        )),
        Err(error) => report.push(Finding::fail(
            "schema",
            &error.to_string(),
            "check that the data directory is writable",
        )),
    }
}

async fn doctor_owner(report: &mut aerie_installer::doctor::Report, pool: &sqlx::AnyPool) {
    use aerie_installer::doctor::Finding;
    match current_owner(pool).await {
        Ok(owner) => report.push(Finding::pass(
            "owner",
            &format!("{} with workspace {}", owner.user_id, owner.workspace_id),
        )),
        Err(_) => report.push(Finding::fail(
            "owner",
            "no owner account",
            "run `aerie-hub store init --password-stdin`",
        )),
    }
}

fn doctor_master_key(report: &mut aerie_installer::doctor::Report, data_dir: &std::path::Path) {
    use aerie_installer::doctor::Finding;
    let method = aerie_store::master_key::select_from_env(data_dir);
    match &method {
        Ok(method) => match method.availability() {
            aerie_store::Availability::Ready { detail } => {
                report.push(Finding::pass("master-key", &detail));
            }
            aerie_store::Availability::Missing { reason, fix } => {
                report.push(Finding::fail("master-key", &reason, &fix));
            }
        },
        Err(error) => report.push(Finding::fail(
            "master-key",
            &error.to_string(),
            "set the unlock method, or restore the key from the recovery key",
        )),
    }
}

async fn doctor_recovery(report: &mut aerie_installer::doctor::Report, pool: &sqlx::AnyPool) {
    use aerie_installer::doctor::Finding;
    let recovery = aerie_store::recovery::has_recovery(pool)
        .await
        .unwrap_or(false);
    if recovery {
        report.push(Finding::pass(
            "recovery-key",
            "the recovery key is enrolled",
        ));
    } else {
        report.push(Finding::warn(
            "recovery-key",
            "no recovery key",
            "without one, a lost master key file cannot be recovered",
        ));
    }
}

async fn doctor_audit_chain(report: &mut aerie_installer::doctor::Report, pool: &sqlx::AnyPool) {
    use aerie_installer::doctor::Finding;
    match verify_chain(pool).await {
        Ok(chain) if chain.ok => report.push(Finding::pass(
            "audit-chain",
            &format!("{} events, head {}", chain.count, &chain.head_hash[..12]),
        )),
        Ok(chain) => report.push(Finding::fail(
            "audit-chain",
            &format!("broken at row {:?}", chain.first_bad_id),
            "do not trust this database; restore from a backup",
        )),
        Err(error) => report.push(Finding::fail(
            "audit-chain",
            &error.to_string(),
            "check that the data directory is readable",
        )),
    }
}

async fn doctor_policy_bundle(report: &mut aerie_installer::doctor::Report, pool: &sqlx::AnyPool) {
    use aerie_installer::doctor::Finding;
    let bundle = aerie_store::bundles::applied_policy_bundle(pool, "default").await;
    match bundle {
        Ok(bundle) => report.push(Finding::pass(
            "policy-bundle",
            &format!("{} {}", bundle.name, bundle.version),
        )),
        Err(_) => report.push(Finding::warn(
            "policy-bundle",
            "no policy bundle is recorded in the store",
            "a job is classified by the bundle built into the binary until one is applied",
        )),
    }
}

fn doctor_admin_channel(report: &mut aerie_installer::doctor::Report, data_dir: &std::path::Path) {
    use aerie_installer::doctor::Finding;
    if crate::admin::is_listening(data_dir) {
        let socket = crate::admin::socket_path(data_dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            match std::fs::metadata(&socket) {
            Ok(meta) if meta.permissions().mode() & 0o077 == 0 => report.push(Finding::pass(
                "admin-channel",
                "the listener owns the socket at mode 0600",
            )),
            Ok(meta) => report.push(Finding::fail(
                "admin-channel",
                &format!(
                    "{} has mode {:o}",
                    socket.display(),
                    meta.permissions().mode() & 0o777
                ),
                "any other user can queue a job on this hub; stop the listener and check the data directory",
            )),
            Err(error) => report.push(Finding::fail(
                "admin-channel",
                &format!("cannot read {}: {error}", socket.display()),
                "check the data directory permissions",
            )),
        }
        }
        #[cfg(not(unix))]
        report.push(Finding::pass(
            "admin-channel",
            "the listener owns the socket",
        ));
    } else {
        report.push(Finding::warn(
            "admin-channel",
            "no listener is running",
            "start `aerie-hub serve`; `run` and `cancel` need it",
        ));
    }
}

async fn doctor_backup(report: &mut aerie_installer::doctor::Report, pool: &sqlx::AnyPool) {
    use aerie_installer::doctor::Finding;
    let now = aerie_core::now_unix();
    let drill = aerie_store::backup::last_restore(pool)
        .await
        .unwrap_or(None);
    let drill_ok = drill
        .as_ref()
        .is_some_and(|(when, _)| now.saturating_sub(*when) <= 30 * 86_400);
    match aerie_store::backup::last(pool).await {
        Ok(None) => report.push(Finding::warn(
            "backup",
            "no backup has succeeded on this hub",
            "run `aerie-hub backup --to /var/backups/aerie/<name>.db --signing-key <key file>`",
        )),
        Ok(Some((when, path))) => {
            let age = now.saturating_sub(when);
            let days = age / 86_400;
            if !std::path::Path::new(&path).is_file() {
                // The record says a backup exists and the file does not. A
                // missing file is worse than an old one, because the operator
                // believes the fleet is covered.
                report.push(Finding::fail(
                    "backup",
                    &format!("the recorded backup {path} is not on disk"),
                    "run `aerie-hub backup` again, and keep the copy on another host",
                ));
            } else if age > 7 * 86_400 {
                report.push(Finding::warn(
                    "backup",
                    &format!("the last backup was {days} days ago: {path}"),
                    "run `aerie-hub backup` again, and keep the copy off this machine",
                ));
            } else if drill_ok {
                report.push(Finding::pass(
                    "backup",
                    &format!("the last backup is {age}s old and a restore drill succeeded"),
                ));
            } else {
                let note = match &drill {
                    Some((when, where_)) => format!(
                        "the last restore drill was {} days ago and wrote {where_}",
                        now.saturating_sub(*when) / 86_400
                    ),
                    None => "no restore drill has succeeded".to_owned(),
                };
                report.push(Finding::warn(
                "backup",
                &format!("{note}; the last backup is {age}s old: {path}"),
                "run `aerie-hub restore --from <name>.enc --to <new file> --signing-key <public key file>`",
            ));
            }
        }
        Err(error) => report.push(Finding::fail(
            "backup",
            error.message(),
            "the settings table is unreadable; check the database",
        )),
    }
}

async fn doctor_fleet(report: &mut aerie_installer::doctor::Report, pool: &sqlx::AnyPool) {
    use aerie_installer::doctor::Finding;
    match aerie_store::fleet::hold(pool).await {
        Ok(None) => report.push(Finding::pass("fleet", "the fleet is running")),
        Ok(Some(hold)) => report.push(Finding::warn(
            "fleet",
            &format!("the fleet is on hold: {}", hold.reason),
            "release it with `aerie-hub fleet release` when the reason is resolved",
        )),
        Err(error) => report.push(Finding::fail(
            "fleet",
            error.message(),
            "the settings table is unreadable; check the database",
        )),
    }
}

async fn doctor_machines(report: &mut aerie_installer::doctor::Report, pool: &sqlx::AnyPool) {
    use aerie_installer::doctor::Finding;
    let machines = aerie_store::jobs::list_machines(pool)
        .await
        .unwrap_or_default();
    let active = machines.iter().filter(|row| row.status == "active").count();
    let pending = machines
        .iter()
        .filter(|row| row.status == "pending")
        .count();
    let detail = format!(
        "{} machines, {active} active, {pending} pending",
        machines.len()
    );
    if pending > 0 {
        report.push(Finding::warn(
            "machines",
            &detail,
            "a pending machine enrolled and never connected; `aerie-hub machine prune` revokes it",
        ));
    } else {
        report.push(Finding::pass("machines", &detail));
    }
}

fn doctor_tailscale(report: &mut aerie_installer::doctor::Report) {
    use aerie_installer::doctor::Finding;
    match aerie_installer::tailscale::detect() {
        Ok(ready) => match ready.blocker() {
            Ok(()) => report.push(Finding::pass(
                "tailscale",
                &format!("ready at {}", ready.base_url().unwrap_or_default()),
            )),
            Err(error) => report.push(Finding::warn(
                "tailscale",
                error.message(),
                "the hub can still serve on loopback",
            )),
        },
        Err(error) => report.push(Finding::warn("tailscale", error.message(), "")),
    }
}

/// How often the scheduler looks for a due schedule.
///
/// One second keeps a `--every 1` schedule close to its window and costs one
/// indexed query, which returns nothing when nothing is due.
const SCHEDULER_PERIOD: std::time::Duration = std::time::Duration::from_secs(1);

/// Serves agent connections until the process stops.
#[allow(clippy::too_many_arguments)]
async fn serve(
    store: &Store,
    data_dir: &std::path::Path,
    address: &str,
    allow_remote: bool,
    allowed_subnets: &[String],
    heartbeat_interval_secs: u32,
    tls_cert: Option<PathBuf>,
    tls_key: Option<PathBuf>,
    client_ca: Option<PathBuf>,
    lease_wait: std::time::Duration,
    drain_grace: std::time::Duration,
    api_bind: Option<&str>,
    api_allow_origins: &[String],
) -> Result<()> {
    let allowed_subnets = crate::transport::Subnet::parse_all(allowed_subnets)?;
    // The provider settings are read before the listener opens, so a bad one
    // fails the command rather than a task that has no caller to report to.
    // The endpoint the hub answers with is the environment's settings when they are given, and
    // otherwise the installation provider the first-run wizard wrote. The environment wins because
    // it is the more specific statement: a person who set it did so on this command.
    let api_config = match api_bind {
        Some(_) => match provider_config_or_none()? {
            Some(config) => Some(config),
            None => store_provider_config(store, data_dir).await?,
        },
        None => None,
    };
    let tls = match (tls_cert, tls_key, client_ca) {
        (None, None, None) => None,
        (Some(cert), Some(key), Some(client_ca)) => {
            // rustls has no default provider until one is installed, and a
            // handshake without one aborts the process. Install it once, before
            // the listener accepts.
            let _ = rustls::crypto::ring::default_provider().install_default();
            let config = crate::tls::load(&crate::tls::Config {
                cert,
                key,
                client_ca,
            })?;
            Some(std::sync::Arc::new(config))
        }
        _ => {
            return Err(AerieError::Config(
                "give --tls-cert, --tls-key, and --client-ca together, or none".to_owned(),
            ));
        }
    };
    // The approval key is created once, sealed with the master key, and its
    // public half goes to every agent in the welcome. Without a master key the
    // hub cannot name a key, so the welcome carries none and every R2 and R3
    // job is refused; the listener still starts, because the checks fail closed.
    let approval = match open_master_key(data_dir) {
        Ok(master) => match aerie_store::hub_keys::ensure(store.pool(), &master).await {
            Ok(key) => Some(key),
            Err(error) => {
                tracing::error!(error = %error, "the approval key could not be created");
                None
            }
        },
        Err(error) => {
            tracing::warn!(
                error = %error,
                "this hub has no master key, so it cannot sign an approval"
            );
            None
        }
    };
    // The lease is taken before the port opens. A hub that is not the hub must
    // not accept a connection, not even to refuse it.
    let lease = crate::hub_lease::hold(store, lease_wait).await?;
    // From here on this process acts under a term, and every row it writes names
    // it: the audit chain and the jobs it queues. The slot is set before the
    // listener binds, so no connection is served by a process that has not yet
    // said which term it is in (ADR 0014).
    aerie_store::term::set(&lease.holder, lease.epoch);
    // A hub that takes the term is the only hub that serves, so a row still marked
    // `running` under another holder, or under none, is work whose hub is gone. It
    // is settled here rather than left for ever: a task that waits for the exit of
    // that job waits for a report that will never come.
    match aerie_store::jobs::settle_orphans(
        store.pool(),
        &lease.holder,
        "the hub that ran it stopped before it finished",
    )
    .await
    {
        Ok(settled) if !settled.is_empty() => {
            tracing::warn!(
                count = settled.len(),
                "settled jobs another hub was running when it stopped"
            );
        }
        Ok(_) => {}
        Err(error) => tracing::error!(error = %error, "the inherited jobs could not be settled"),
    }
    let listener = crate::transport::bind(address, allow_remote || tls.is_some()).await?;
    let local = listener
        .local_addr()
        .map_err(|e| AerieError::Storage(format!("listen address: {e}")))?;
    // One registry for both listeners. The agent listener puts a machine in a slot when it connects;
    // the API listener answers the window's `machine` read from the same slots, so "connected" in the
    // footer and "connected" on the transport are one fact rather than two that can disagree.
    let sessions = crate::session::SessionRegistry::new();
    let context = std::sync::Arc::new(crate::transport::HubContext {
        store: store.clone(),
        registry: sessions.clone(),
        approval_public_key: approval
            .as_ref()
            .map(|key| key.public_key.clone())
            .unwrap_or_default(),
        approval_key_id: approval
            .as_ref()
            .map(|key| key.key_id.clone())
            .unwrap_or_default(),
        heartbeat_interval_secs,
        spill_root: data_dir.join("job-output"),
        data_dir: data_dir.to_path_buf(),
        allowed_subnets,
        draining: std::sync::atomic::AtomicBool::new(false),
    });
    tracing::info!(address = %local, allow_remote, tls = tls.is_some(), "agent listener started");
    let admin = {
        let context = std::sync::Arc::clone(&context);
        let data_dir = data_dir.to_path_buf();
        tokio::spawn(async move {
            if let Err(error) = crate::admin::serve(&data_dir, context).await {
                tracing::error!(error = %error, "the admin channel stopped");
            }
        })
    };
    // A bot's computer is a container on a machine, and a machine reboots. The rows are reconciled
    // once an agent has connected, so a window cannot claim a computer that is gone (§7.49.275).
    {
        let store = store.clone();
        let data_dir = data_dir.to_path_buf();
        // The registry is shared with the listeners, so the reconcile asks the machines that are
        // connected now rather than every row that says `active`.
        let registry = sessions.clone();
        tokio::spawn(async move {
            crate::workspace::reconcile_when_ready(store.pool(), Some(&registry), &data_dir).await;
        });
    }
    // The scheduler runs beside the listener, so a schedule fires whether or not
    // a person or a client is asking for anything.
    let scheduler = {
        let context = std::sync::Arc::clone(&context);
        tokio::spawn(async move {
            crate::scheduler::run(context, SCHEDULER_PERIOD).await;
        })
    };
    // The reader that turns an audit action into a notification. It shares the
    // serving process with the scheduler and the listener, so a hub that serves
    // agents is a hub whose rules run.
    // The escalation sweep runs beside the scheduler: a review past its due time
    // reaches somebody whether or not a person runs a command about it.
    let sweeper = {
        let context = std::sync::Arc::clone(&context);
        tokio::spawn(async move {
            crate::escalation::run(context, crate::escalation::PERIOD).await;
        })
    };
    // A federated request that a peer never answers is reported by the same kind of loop: a
    // deadline that is only checked when somebody runs a command is checked by the person who
    // already remembered it.
    let peer_sweeper = {
        let pool = store.pool().clone();
        tokio::spawn(async move {
            crate::federation::run(pool, crate::federation::PERIOD).await;
        })
    };
    let notifier = {
        let context = std::sync::Arc::clone(&context);
        let data_dir = data_dir.to_path_buf();
        tokio::spawn(async move {
            crate::notify_rules::run(context, data_dir).await;
        })
    };
    // The deferred queue runs light work when a cheap model is available. An empty queue costs
    // nothing, and a task that is not worth running now is released back to it.
    {
        let pool = store.pool().clone();
        let data_dir = data_dir.to_path_buf();
        tokio::spawn(async move {
            crate::deferred::run(pool, data_dir).await;
        });
    }
    // The squad supervisor assigns unowned board work to the least-loaded member of its role. It
    // only dispatches (ADR 0053): approval, roles, budgets, and completion stay the person's.
    let supervisor = {
        let pool = store.pool().clone();
        tokio::spawn(async move {
            crate::supervisor::run(pool, crate::supervisor::PERIOD).await;
        })
    };
    // The API listener runs beside the agent listener when `--api-bind` names an
    // address. A desktop stream must reach an agent session, and the session map
    // is process-local, so the route and the sessions have to share a process.
    // A hub with no owner serves no account, so the page that makes one is the way in, and the
    // token it needs is printed here — once per start, while there is no owner, and nowhere else.
    // The row holds its hash, so a restart issues a new one.
    if let Some(bind) = api_bind
        && matches!(
            crate::setup::status(store.pool()).await,
            Ok(status) if status.needs_setup
        )
        && let Err(error) = crate::setup::announce(store.pool(), bind, "owner").await
    {
        tracing::warn!(%error, "the first-run token could not be issued");
    }
    let api = api_bind.map(|address| {
        let store = store.clone();
        let address = address.to_owned();
        let options = served_api_options(api_allow_origins, data_dir, sessions);
        let config = api_config;
        tokio::spawn(async move {
            if let Err(error) = crate::api::serve(&store, &address, config, None, options).await {
                tracing::error!(error = %error, "the API listener stopped");
            }
        })
    });
    // A hub stopped with a signal gives the lease up rather than leaving the
    // standby to wait out the expiry. A clean stop is also a handover that finishes
    // the work in hand: the jobs this hub dispatched end with their own exit code,
    // and only then does the hub close its sessions and release the term.
    let handover = lease.stop.clone();
    tokio::spawn(async move {
        wait_for_stop().await;
        tracing::info!("the hub was asked to stop; draining before the handover");
        handover.send_replace(crate::hub_lease::Drain::Finish);
    });
    let budget = crate::transport::DrainBudget {
        holder: Some(lease.holder.clone()),
        grace: drain_grace,
    };
    let result =
        crate::transport::serve_until_with(listener, context, tls, lease.watch(), budget).await;
    scheduler.abort();
    sweeper.abort();
    peer_sweeper.abort();
    notifier.abort();
    supervisor.abort();
    admin.abort();
    if let Some(api) = api {
        api.abort();
    }
    let _ = crate::admin::remove_socket(data_dir);
    lease.release(store).await;
    // The term ended with the lease. A row written after this point names none,
    // which is the honest answer: this process is no longer a hub.
    aerie_store::term::clear();
    result
}

/// Builds the API listener options for a standalone `serve --api-bind`.
///
/// A listener the command line starts is never the window: no per-launch secret exists, so loopback
/// grants no owner authority at all and every request needs its own key or token (ADR 0069).
fn served_api_options(
    allow_origins: &[String],
    data_dir: &std::path::Path,
    sessions: crate::session::SessionRegistry,
) -> crate::api::Options {
    crate::api::Options {
        ui_dir: None,
        allow_origins: allow_origins.to_vec(),
        requests_per_minute: API_REQUESTS_PER_MINUTE,
        data_dir: Some(data_dir.to_path_buf()),
        pass_through: false,
        sessions: Some(sessions),
        owner_secret: None,
    }
}

/// Waits for the operator to stop the hub.
///
/// `SIGTERM` means "stop serving", and a hub that gets it gives the lease up so a
/// standby takes over at once. The interrupt is deliberately **not** handled:
/// registering a `SIGINT` handler in this process broke the interactive terminal
/// (`aerie-hub pty`), which is the one path that depends on how the process group
/// handles the interrupt. A Ctrl-C stops the hub the way it stops any process, and
/// the lease expiry covers the handover in fifteen seconds. Windows has no
/// `SIGTERM`, so there is no clean handover there.
async fn wait_for_stop() {
    #[cfg(unix)]
    {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut terminate) => {
                terminate.recv().await;
            }
            Err(error) => {
                tracing::warn!(error = %error, "SIGTERM cannot be watched");
                std::future::pending::<()>().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        std::future::pending::<()>().await;
    }
}

/// Runs a model command and writes an audit row for each change.
///
/// Data goes to standard output. A message goes to standard error through the
/// log, and an error returns an exit code of one.
async fn run_model(pool: &sqlx::AnyPool, action: ModelAction) -> Result<()> {
    use aerie_store::families::{Source, list, record};
    let owner = current_owner(pool).await?;
    let actor = owner.user_id.to_string();
    match action {
        ModelAction::Family { action } => match action {
            ModelFamilyAction::Set { model, family } => {
                record(pool, &model, Some(&family), Source::OwnerOverride).await?;
                let stored = list(pool)
                    .await?
                    .into_iter()
                    .find(|row| row.model == model.trim())
                    .ok_or_else(|| {
                        AerieError::Integrity(format!(
                            "model {} has no family row after the write",
                            model.trim()
                        ))
                    })?;
                append_audit(
                    pool,
                    Some(&actor),
                    None,
                    "model.family_recorded",
                    &json!({
                        "model": stored.model,
                        "family": stored.family,
                        "source": stored.source.as_str(),
                    }),
                )
                .await?;
                println!(
                    "{}\t{}\t{}",
                    stored.model,
                    stored.family,
                    stored.source.as_str()
                );
                Ok(())
            }
            ModelFamilyAction::Show { model } => {
                match list(pool)
                    .await?
                    .into_iter()
                    .find(|row| row.model == model.trim())
                {
                    Some(row) => println!("{}\t{}\t{}", row.model, row.family, row.source.as_str()),
                    None => println!(
                        "{}\t{}\t{}",
                        model.trim(),
                        aerie_store::families::UNKNOWN,
                        Source::Unknown.as_str()
                    ),
                }
                Ok(())
            }
            ModelFamilyAction::List => {
                for row in list(pool).await? {
                    println!("{}\t{}\t{}", row.model, row.family, row.source.as_str());
                }
                Ok(())
            }
        },
    }
}

/// Adds, lists, and removes webhook triggers.
///
/// The secret is derived from the master key, so this command prints it and stores
/// nothing: a database copy without the master key cannot sign a request.
async fn run_trigger(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    action: TriggerAction,
) -> Result<()> {
    let owner = current_owner(pool).await?;
    let actor = owner.user_id.to_string();
    match action {
        TriggerAction::Add(args) => trigger_add(data_dir, pool, &actor, args).await,
        TriggerAction::List { json } => trigger_list(pool, json).await,
        TriggerAction::Secret { name } => {
            let trigger = aerie_store::triggers::get_by_name(pool, &name).await?;
            let master = open_master_key(data_dir)?;
            println!(
                "{}",
                aerie_store::triggers::secret(&master, &trigger.id, trigger.secret_version)
            );
            Ok(())
        }
        TriggerAction::Sign {
            name,
            timestamp,
            body,
        } => trigger_sign(data_dir, pool, &name, timestamp, &body).await,
        TriggerAction::Credential {
            name,
            header,
            stdin,
            refresh_url,
            refresh_stdin,
            expires_in,
        } => {
            trigger_credential(
                data_dir,
                pool,
                &actor,
                TriggerCredential {
                    name,
                    header,
                    stdin,
                    refresh_url,
                    refresh_stdin,
                    expires_in,
                },
            )
            .await
        }
        TriggerAction::Rotate { name } => {
            let trigger = aerie_store::triggers::rotate(pool, &name).await?;
            let master = open_master_key(data_dir)?;
            let secret =
                aerie_store::triggers::secret(&master, &trigger.id, trigger.secret_version);
            append_audit(
                pool,
                Some(&actor),
                trigger.machine_id.as_deref(),
                "trigger.rotated",
                &json!({
                    "trigger": trigger.name,
                    "trigger_id": trigger.id,
                    "secret_version": trigger.secret_version,
                }),
            )
            .await?;
            // The old secret stops working now, so this is the only chance to keep
            // the new one.
            println!("{}", trigger.name);
            println!("{secret}");
            Ok(())
        }
        TriggerAction::Limit { name, per_minute } => {
            let trigger = aerie_store::triggers::set_per_minute(pool, &name, per_minute).await?;
            append_audit(
                pool,
                Some(&actor),
                None,
                "trigger.limit",
                &json!({
                    "trigger": trigger.name,
                    "trigger_id": trigger.id,
                    "per_minute": trigger.per_minute,
                }),
            )
            .await?;
            println!(
                "{} {}{}",
                trigger.name,
                if trigger.per_minute == 0 {
                    "no limit".to_owned()
                } else {
                    trigger.per_minute.to_string()
                },
                if trigger.per_minute == 0 {
                    ""
                } else {
                    " events a minute"
                }
            );
            Ok(())
        }
        TriggerAction::Enable { name, off } => {
            let trigger = aerie_store::triggers::set_enabled(pool, &name, !off).await?;
            append_audit(
                pool,
                Some(&actor),
                None,
                if off {
                    "trigger.disabled"
                } else {
                    "trigger.enabled"
                },
                &json!({"trigger": trigger.name, "trigger_id": trigger.id}),
            )
            .await?;
            println!(
                "{} {}",
                trigger.name,
                if trigger.enabled { "on" } else { "off" }
            );
            Ok(())
        }
        TriggerAction::Remove { name } => {
            aerie_store::triggers::remove(pool, &name).await?;
            append_audit(
                pool,
                Some(&actor),
                None,
                "trigger.removed",
                &json!({"trigger": name}),
            )
            .await?;
            println!("{name} removed");
            Ok(())
        }
    }
}

async fn trigger_add(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    actor: &str,
    args: Box<TriggerAdd>,
) -> Result<()> {
    let TriggerAdd {
        name,
        machine,
        cwd,
        container,
        require_key,
        filter,
        on,
        poll_url,
        poll_every,
        poll_cursor,
        poll_header,
        argv,
    } = *args;
    let require_keys = require_key;
    if !std::path::Path::new(&cwd).is_absolute() {
        return Err(AerieError::Invalid(format!(
            "the working directory {cwd} is not absolute; a relative path would resolve \
             against the directory the agent happens to run in"
        )));
    }
    let trigger = aerie_store::triggers::create(
        pool,
        &aerie_store::triggers::NewTrigger {
            name: &name,
            machine_id: machine.as_deref(),
            argv: &argv,
            cwd: &cwd,
            container: container.as_deref(),
            require_keys: &require_keys,
            filter: filter.as_deref(),
            on_event: on.as_deref(),
        },
    )
    .await?;
    let trigger = match (poll_url.as_deref(), poll_every, poll_cursor.as_deref()) {
        (Some(url), Some(every), Some(cursor_path)) => {
            aerie_store::triggers::set_poll(
                pool,
                &name,
                url,
                every,
                cursor_path,
                &poll_header,
                aerie_core::now_unix(),
            )
            .await?
        }
        (None, None, None) => trigger,
        _ => {
            return Err(AerieError::Invalid(
                "a connector needs --poll-url, --poll-every, and --poll-cursor together".to_owned(),
            ));
        }
    };
    let master = open_master_key(data_dir)?;
    let secret = aerie_store::triggers::secret(&master, &trigger.id, trigger.secret_version);
    append_audit(
        pool,
        Some(actor),
        trigger.machine_id.as_deref(),
        "trigger.created",
        &json!({"trigger": trigger.name, "trigger_id": trigger.id}),
    )
    .await?;
    // The secret prints once and is never stored, so this is the only
    // chance to keep it. An event trigger has no URL, so it has no secret.
    println!("{}", trigger.name);
    if trigger.on_event.is_some() {
        println!(
            "no secret: this trigger fires on {}",
            trigger.on_event.as_deref().unwrap_or("")
        );
    } else if trigger.poll_url.is_some() {
        println!(
            "no secret: this trigger polls {}",
            trigger.poll_url.as_deref().unwrap_or("")
        );
    } else {
        println!("{secret}");
    }
    Ok(())
}

async fn trigger_list(pool: &sqlx::AnyPool, json: bool) -> Result<()> {
    for trigger in aerie_store::triggers::list(pool).await? {
        if json {
            println!(
                "{}",
                json!({
                    "id": trigger.id,
                    "name": trigger.name,
                    "enabled": trigger.enabled,
                    "machine": trigger.machine_id,
                    "argv": trigger.argv,
                    "cwd": trigger.cwd,
                    "container": trigger.container,
                    "fired": trigger.fired,
                    "last_fired_at": trigger.last_fired_at,
                    "secret_version": trigger.secret_version,
                    "per_minute": trigger.per_minute,
                    "require_keys": trigger.require_keys,
                    "filter": trigger.filter,
                    "on_event": trigger.on_event,
                    "poll_url": trigger.poll_url,
                    "poll_every": trigger.poll_interval_secs,
                    "poll_cursor": trigger.poll_cursor,
                    "credential": trigger.has_credential,
                })
            );
        } else {
            println!(
                "{}\t{}\t{}\tfired {}",
                trigger.name,
                if trigger.enabled { "on" } else { "off" },
                trigger.machine_id.as_deref().unwrap_or("any machine"),
                trigger.fired
            );
        }
    }
    Ok(())
}

async fn trigger_sign(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    name: &str,
    timestamp: i64,
    body: &str,
) -> Result<()> {
    let trigger = aerie_store::triggers::get_by_name(pool, name).await?;
    let master = open_master_key(data_dir)?;
    let secret = aerie_store::triggers::secret(&master, &trigger.id, trigger.secret_version);
    let bytes = if body == "-" {
        use std::io::Read as _;
        let mut buffer = Vec::new();
        std::io::stdin()
            .read_to_end(&mut buffer)
            .map_err(|e| AerieError::Storage(format!("read the body: {e}")))?;
        buffer
    } else {
        std::fs::read(body).map_err(|e| AerieError::Storage(format!("read {body}: {e}")))?
    };
    println!(
        "sha256={}",
        crate::hooks::sign(&secret, &timestamp.to_string(), &bytes)
    );
    Ok(())
}

/// The fields of `trigger credential`, gathered so the arm passes one value.
struct TriggerCredential {
    name: String,
    header: String,
    stdin: bool,
    refresh_url: Option<String>,
    refresh_stdin: bool,
    expires_in: Option<i64>,
}

async fn trigger_credential(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    actor: &str,
    credential: TriggerCredential,
) -> Result<()> {
    let TriggerCredential {
        name,
        header,
        stdin,
        refresh_url,
        refresh_stdin,
        expires_in,
    } = credential;
    if !stdin {
        return Err(AerieError::Invalid(
            "give --stdin: a credential on the command line is in the process list".to_owned(),
        ));
    }
    use std::io::Read as _;
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| AerieError::Storage(format!("read the credential: {e}")))?;
    // One pipe carries both secrets: the credential on the first line and, when
    // a refresh is configured, the refresh token on the second. Neither is on
    // the command line and neither is echoed.
    let mut lines = input.lines().filter(|line| !line.trim().is_empty());
    let value = lines.next().unwrap_or_default().trim().to_owned();
    if value.is_empty() {
        return Err(AerieError::Invalid(
            "the credential read from standard input is empty".to_owned(),
        ));
    }
    let refresh_value = lines.next().unwrap_or_default().trim().to_owned();
    if refresh_stdin && refresh_value.is_empty() {
        return Err(AerieError::Invalid(
            "--refresh-stdin needs the refresh token on the second line".to_owned(),
        ));
    }
    if refresh_url.is_some() && !refresh_stdin {
        return Err(AerieError::Invalid(
            "--refresh-url needs --refresh-stdin: a refresh URL without a token \
             cannot renew anything"
                .to_owned(),
        ));
    }
    if refresh_url.is_none() && refresh_stdin {
        return Err(AerieError::Invalid(
            "--refresh-stdin needs --refresh-url".to_owned(),
        ));
    }
    let master = open_master_key(data_dir)?;
    let store = aerie_store::SecretStore::new(&master)?;
    let sealed = store.seal(&value)?;
    let trigger = aerie_store::triggers::set_credential(pool, &name, &header, &sealed).await?;
    let sealed_refresh = if refresh_stdin {
        Some(store.seal(&refresh_value)?)
    } else {
        None
    };
    let expires_at =
        expires_in.map(|seconds| aerie_core::now_unix() + seconds.clamp(1, 365 * 24 * 60 * 60));
    let trigger = aerie_store::triggers::set_refresh(
        pool,
        &trigger.name,
        refresh_url.as_deref(),
        sealed_refresh.as_deref(),
        expires_at,
    )
    .await?;
    // The audit row records that a credential exists and which header carries
    // it, never the value. A refresh is recorded as a flag, not as its parts.
    append_audit(
        pool,
        Some(actor),
        trigger.machine_id.as_deref(),
        "trigger.credential",
        &json!({
            "trigger": trigger.name,
            "trigger_id": trigger.id,
            "header": header,
            "refresh": refresh_url.is_some(),
            "expires_at": expires_at,
        }),
    )
    .await?;
    println!(
        "{} sends {} from a sealed credential{}",
        trigger.name,
        header,
        if refresh_url.is_some() {
            ", and renews it from the refresh URL"
        } else {
            ""
        }
    );
    Ok(())
}

/// A value the store ignores, for the actions that do not move the window.
fn default_next_run() -> i64 {
    0
}

/// Builds the spec from the flags, refusing both and refusing neither.
fn schedule_spec(
    every: Option<i64>,
    cron: Option<&str>,
    timezone: &str,
) -> Result<aerie_store::schedules::Spec> {
    match (every, cron) {
        (Some(interval_secs), None) => Ok(aerie_store::schedules::Spec::Every { interval_secs }),
        (None, Some(text)) => {
            // Parsed and named here, so a typo fails at the command line and not
            // at the first tick.
            let zone = crate::cron::time_zone(timezone)?;
            let expression = crate::cron::parse(text)?;
            let next = expression.next_after(aerie_core::now_unix(), zone)?;
            tracing::info!(next, %zone, "the cron expression fires next");
            Ok(aerie_store::schedules::Spec::Cron {
                text: text.to_owned(),
                timezone: timezone.to_owned(),
            })
        }
        (Some(_), Some(_)) => Err(AerieError::Invalid(
            "a schedule fires on an interval or on a cron expression, not both".to_owned(),
        )),
        (None, None) => Err(AerieError::Invalid(
            "a schedule needs `--every <seconds>` or `--cron <expression>`".to_owned(),
        )),
    }
}

/// Parses the window, the days, and the jitter.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a window that does not read as
/// `HH:MM-HH:MM`, a day name that is not a weekday, or a jitter above the ceiling.
fn schedule_window(
    window: Option<&str>,
    days: Option<&str>,
    jitter: u32,
) -> Result<aerie_store::schedules::Window> {
    let (start_minute, end_minute) = match window {
        Some(text) => {
            let (start, end) = text.split_once('-').ok_or_else(|| {
                AerieError::Invalid(format!("the window {text} is not written as 09:00-17:00"))
            })?;
            (
                Some(parse_minute(start, text)?),
                Some(parse_minute(end, text)?),
            )
        }
        None => (None, None),
    };
    let days = match days {
        Some(text) => parse_days(text)?,
        None => Vec::new(),
    };
    if let (Some(start), Some(end)) = (start_minute, end_minute)
        && start >= end
    {
        return Err(AerieError::Invalid(
            "the window ends before it starts; a window that crosses midnight needs two \
             schedules, because a run has to be inside one of them"
                .to_owned(),
        ));
    }
    if jitter > 900 {
        return Err(AerieError::Invalid(format!(
            "a jitter of {jitter} seconds is more than the 900 a schedule allows"
        )));
    }
    Ok(aerie_store::schedules::Window {
        start_minute,
        end_minute,
        days,
        jitter_secs: jitter,
    })
}

/// Parses `HH:MM` into a minute of the day.
fn parse_minute(text: &str, whole: &str) -> Result<u32> {
    let (hour, minute) = text.split_once(':').ok_or_else(|| {
        AerieError::Invalid(format!(
            "{whole} holds {text}, which is not written as 09:00"
        ))
    })?;
    let hour: u32 = hour
        .parse()
        .map_err(|_| AerieError::Invalid(format!("{text} is not an hour")))?;
    let minute: u32 = minute
        .parse()
        .map_err(|_| AerieError::Invalid(format!("{text} is not a minute")))?;
    // 24:00 is the end of the day, and only the end.
    if hour > 24 || minute > 59 || (hour == 24 && minute != 0) {
        return Err(AerieError::Invalid(format!(
            "{text} is not a time between 00:00 and 24:00"
        )));
    }
    Ok(hour * 60 + minute)
}

/// Parses a weekday list: names, numbers, and ranges of either.
fn parse_days(text: &str) -> Result<Vec<u8>> {
    let mut days = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(AerieError::Invalid(format!(
                "the day list {text} holds an empty entry"
            )));
        }
        match part.split_once('-') {
            Some((first, last)) => {
                let first = day_number(first)?;
                let last = day_number(last)?;
                if first > last {
                    return Err(AerieError::Invalid(format!(
                        "the day range {part} runs backwards"
                    )));
                }
                for day in first..=last {
                    days.push(day);
                }
            }
            None => days.push(day_number(part)?),
        }
    }
    days.sort_unstable();
    days.dedup();
    Ok(days)
}

/// Returns the number of one weekday, from a name or a digit.
fn day_number(text: &str) -> Result<u8> {
    let lower = text.to_ascii_lowercase();
    let day = match lower.as_str() {
        "sun" | "sunday" => 0,
        "mon" | "monday" => 1,
        "tue" | "tues" | "tuesday" => 2,
        "wed" | "weds" | "wednesday" => 3,
        "thu" | "thur" | "thurs" | "thursday" => 4,
        "fri" | "friday" => 5,
        "sat" | "saturday" => 6,
        other => other.parse::<u8>().map_err(|_| {
            AerieError::Invalid(format!(
                "{text} is not a weekday; use mon, tue, wed, thu, fri, sat, sun, or 0 to 6"
            ))
        })?,
    };
    if day > 6 {
        return Err(AerieError::Invalid(format!(
            "{text} is not a weekday; use 0 to 6, where 0 is Sunday"
        )));
    }
    Ok(day)
}

/// Returns the window as one line, or `always`.
fn window_display(window: &aerie_store::schedules::Window) -> String {
    if window.is_open() {
        return "always".to_owned();
    }
    let mut parts = Vec::new();
    if let (Some(start), Some(end)) = (window.start_minute, window.end_minute) {
        parts.push(format!(
            "{:02}:{:02}-{:02}:{:02}",
            start / 60,
            start % 60,
            end / 60,
            end % 60
        ));
    }
    if !window.days.is_empty() {
        const NAMES: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
        let names: Vec<&str> = window
            .days
            .iter()
            .filter_map(|day| NAMES.get(usize::from(*day)).copied())
            .collect();
        parts.push(names.join(","));
    }
    if window.jitter_secs > 0 {
        parts.push(format!("jitter {}s", window.jitter_secs));
    }
    parts.join(" ")
}

/// Returns the spec as one line a reader can scan.
fn spec_display(spec: &aerie_store::schedules::Spec) -> String {
    match spec {
        aerie_store::schedules::Spec::Every { interval_secs } => format!("every {interval_secs}s"),
        aerie_store::schedules::Spec::Cron { text, timezone } => {
            format!("cron {text} ({timezone})")
        }
    }
}

/// Adds, lists, pauses, resumes, and removes schedules.
///
/// The scheduler itself runs in the serving process; these commands only edit the
/// rows it reads, and each change writes an audit row.
async fn run_schedule(pool: &sqlx::AnyPool, action: ScheduleAction) -> Result<()> {
    let owner = current_owner(pool).await?;
    let actor = owner.user_id.to_string();
    match action {
        ScheduleAction::Add(args) => {
            let ScheduleAdd {
                name,
                every,
                cron,
                timezone,
                machine,
                cwd,
                window,
                days,
                jitter,
                max_runs,
                missed_run,
                container,
                argv,
            } = *args;
            let spec = schedule_spec(every, cron.as_deref(), &timezone)?;
            let window = schedule_window(window.as_deref(), days.as_deref(), jitter)?;
            if !std::path::Path::new(&cwd).is_absolute() {
                return Err(AerieError::Invalid(format!(
                    "the working directory {cwd} is not absolute; a relative path would resolve \
                     against the directory the agent happens to run in"
                )));
            }
            let now = aerie_core::now_unix();
            let next_run_at = crate::scheduler::next_due(&spec, &window, now)?;
            let schedule = aerie_store::schedules::create(
                pool,
                &aerie_store::schedules::NewSchedule {
                    name: &name,
                    // The command line schedules work for the installation; the window schedules it
                    // for a bot, and that is the only difference.
                    bot: "",
                    machine_id: machine.as_deref(),
                    argv: &argv,
                    cwd: &cwd,
                    spec: spec.clone(),
                    window: window.clone(),
                    next_run_at,
                    container: container.as_deref(),
                    max_runs,
                    missed_run: &missed_run,
                },
            )
            .await?;
            append_audit(
                pool,
                Some(&actor),
                schedule.machine_id.as_deref(),
                "schedule.created",
                &serde_json::json!({
                    "schedule": schedule.name,
                    "schedule_id": schedule.id,
                    "spec": spec_display(&schedule.spec),
                    "window": window_display(&schedule.window),
                    "next_run_at": schedule.next_run_at,
                    "max_runs": schedule.max_runs,
                    "missed_run": schedule.missed_run,
                    "argv": schedule.argv,
                    "container": schedule.container,
                }),
            )
            .await?;
            println!("{} {}", schedule.name, schedule.next_run_at);
            Ok(())
        }
        ScheduleAction::List { json } => {
            let schedules = aerie_store::schedules::list(pool).await?;
            for schedule in schedules {
                if json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "id": schedule.id,
                            "name": schedule.name,
                            "machine": schedule.machine_id,
                            "argv": schedule.argv,
                            "cwd": schedule.cwd,
                            "spec": spec_display(&schedule.spec),
                            "window": window_display(&schedule.window),
                            "jitter_secs": schedule.window.jitter_secs,
                            "state": schedule.state,
                            "next_run_at": schedule.next_run_at,
                            "last_run_at": schedule.last_run_at,
                            "runs": schedule.runs,
                            "max_runs": schedule.max_runs,
                            "missed_run": schedule.missed_run,
                            "container": schedule.container,
                            "last_task": schedule.last_task_id,
                        })
                    );
                } else {
                    println!(
                        "{}\t{}\t{}\t{}\tnext {}\truns {}",
                        schedule.name,
                        schedule.state,
                        spec_display(&schedule.spec),
                        schedule.machine_id.as_deref().unwrap_or("any machine"),
                        schedule.next_run_at,
                        schedule.runs
                    );
                }
            }
            Ok(())
        }
        ScheduleAction::Pause { name } => {
            let schedule =
                aerie_store::schedules::set_state(pool, &name, "paused", default_next_run())
                    .await?;
            append_audit(
                pool,
                Some(&actor),
                None,
                "schedule.paused",
                &serde_json::json!({"schedule": schedule.name, "schedule_id": schedule.id}),
            )
            .await?;
            println!("{} paused", schedule.name);
            Ok(())
        }
        ScheduleAction::Resume { name } => {
            let current = aerie_store::schedules::get_by_name(pool, &name).await?;
            let next = crate::scheduler::next_window(&current, aerie_core::now_unix())?;
            let schedule = aerie_store::schedules::set_state(pool, &name, "active", next).await?;
            append_audit(
                pool,
                Some(&actor),
                None,
                "schedule.resumed",
                &serde_json::json!({
                    "schedule": schedule.name,
                    "schedule_id": schedule.id,
                    "next_run_at": schedule.next_run_at,
                }),
            )
            .await?;
            println!("{} active, next {}", schedule.name, schedule.next_run_at);
            Ok(())
        }
        ScheduleAction::Next { name, count } => {
            let schedule = aerie_store::schedules::get_by_name(pool, &name).await?;
            // From now, not from the stored window: an operator asking "when
            // next" wants the answer the scheduler will act on.
            for line in crate::scheduler::preview(&schedule, aerie_core::now_unix(), count)? {
                println!("{line}");
            }
            Ok(())
        }
        ScheduleAction::Run { name } => {
            let schedule = aerie_store::schedules::run_now(pool, &name).await?;
            append_audit(
                pool,
                Some(&actor),
                None,
                "schedule.run_now",
                &serde_json::json!({"schedule": schedule.name, "schedule_id": schedule.id}),
            )
            .await?;
            println!("{} is due at the next tick", schedule.name);
            Ok(())
        }
        ScheduleAction::Remove { name } => {
            aerie_store::schedules::remove(pool, &name).await?;
            append_audit(
                pool,
                Some(&actor),
                None,
                "schedule.removed",
                &serde_json::json!({"schedule": name}),
            )
            .await?;
            println!("{name} removed");
            Ok(())
        }
    }
}

/// Adds, lists, pauses, resumes, and runs routines.
///
/// The timing belongs to the schedule engine, so these commands edit the rows the scheduler already
/// reads. Nothing here fires anything: `run-now` makes the row due and the next tick runs it through
/// the assistant's own loop.
/// Runs one connector action.
async fn run_connector(pool: &sqlx::AnyPool, action: ConnectorAction) -> Result<()> {
    match action {
        ConnectorAction::Add(args) => connector_add(pool, args).await,
        ConnectorAction::Presets { json } => connector_presets(json),
        ConnectorAction::InstallAdapter(args) => connector_install_adapter(pool, args).await,
        ConnectorAction::Adapters { json } => connector_adapters(pool, json).await,
        ConnectorAction::RemoveAdapter { id } => connector_remove_adapter(pool, &id).await,
        ConnectorAction::List { json } => connector_list(pool, json).await,
        ConnectorAction::Assign {
            connector,
            bot,
            write,
        } => {
            aerie_store::connectors::assign(pool, &connector, &bot, true, write, None).await?;
            append_audit(
                pool,
                None,
                None,
                "connector.assigned",
                &json!({"connector": connector, "bot": bot, "read": true, "write": write}),
            )
            .await?;
            println!(
                "{bot}\t{connector}\t{}",
                if write { "read and write" } else { "read only" }
            );
            Ok(())
        }
        ConnectorAction::Deny { kind, value, note } => {
            aerie_store::connectors::deny(pool, &kind, &value, &note).await?;
            append_audit(
                pool,
                None,
                None,
                "connector.denied",
                &json!({"kind": kind, "value": value, "note": note}),
            )
            .await?;
            println!("{kind}\t{value}\tdenied");
            Ok(())
        }
    }
}

async fn connector_add(pool: &sqlx::AnyPool, args: Box<ConnectorAdd>) -> Result<()> {
    let ConnectorAdd {
        name,
        preset,
        kind,
        statement,
        login,
        scope_kind,
        scope_id,
        host,
        port,
        path_prefixes,
        template,
        schema,
        credential,
        write_credential,
        allow_private,
        allow_delete,
        rate_limit,
        rate_window,
    } = *args;
    let kind = kind.trim().to_ascii_lowercase();
    if !aerie_store::connectors::is_known_kind(&kind) {
        return Err(AerieError::Invalid(format!(
            "{kind:?} is not a connector kind; the kinds are {}",
            aerie_store::connectors::KINDS.join(", ")
        )));
    }
    let is_rest = kind == aerie_store::connectors::KIND_REST;
    // A schema with a typo is a sentence here, not a failed request later.
    crate::schema::validate_schema(&schema)?;
    let built_in = match preset.as_deref().map(str::trim) {
        Some(id) if !id.is_empty() => {
            Some(aerie_store::connectors::preset(id).ok_or_else(|| {
                AerieError::Invalid(format!(
                    "{id:?} is not a connector preset; list them with `connector presets`"
                ))
            })?)
        }
        _ => None,
    };
    let name = match name {
        Some(name) if !name.trim().is_empty() => name,
        _ => built_in.map(|preset| preset.id.to_owned()).ok_or_else(|| {
            AerieError::Invalid(
                "connector add needs a name, or `--preset` to take the preset's name".to_owned(),
            )
        })?,
    };
    let scope_kind = match scope_kind {
        Some(scope_kind) if !scope_kind.trim().is_empty() => scope_kind,
        _ => built_in
            .map(|preset| preset.scope_kind.to_owned())
            .unwrap_or_else(|| "project".to_owned()),
    };
    let host = match host {
        Some(host) if !host.trim().is_empty() => host,
        _ => built_in
            .map(|preset| preset.host.to_owned())
            .ok_or_else(|| {
                AerieError::Invalid(
                    "connector add needs `--host`, or a `--preset` that fills it".to_owned(),
                )
            })?,
    };
    let port = match port {
        Some(port) if port > 0 => port,
        _ => built_in.map(|preset| preset.port).ok_or_else(|| {
            AerieError::Invalid(
                "connector add needs `--port`, or a `--preset` that fills it".to_owned(),
            )
        })?,
    };
    let mut path_prefixes = if path_prefixes.is_empty() {
        built_in
            .map(|preset| {
                preset
                    .path_prefixes
                    .iter()
                    .map(|prefix| (*prefix).to_owned())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    } else {
        path_prefixes
    };
    if !is_rest && path_prefixes.is_empty() {
        path_prefixes.push("/".to_owned());
    }
    let operation_rows: Vec<(String, String, String, String)> = built_in
        .map(|preset| {
            preset
                .operations
                .iter()
                .map(|operation| {
                    (
                        operation.name.to_owned(),
                        operation.op.to_owned(),
                        operation.method.to_owned(),
                        operation.template.to_owned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let operations: Vec<aerie_store::connectors::NewOperation<'_>> = operation_rows
        .iter()
        .map(
            |(name, op, method, template)| aerie_store::connectors::NewOperation {
                name,
                op,
                method,
                template,
            },
        )
        .collect();
    let template = match template {
        Some(template) if !template.trim().is_empty() => template,
        _ if !is_rest => "/".to_owned(),
        _ => operation_rows
            .first()
            .map(|(_, _, _, template)| template.clone())
            .ok_or_else(|| {
                AerieError::Invalid(
                    "connector add needs `--template`, or a `--preset` that fills one".to_owned(),
                )
            })?,
    };
    let prefixes = path_prefixes.join("\n");
    let connector = aerie_store::connectors::add(
        pool,
        &aerie_store::connectors::NewConnector {
            name: &name,
            kind: &kind,
            statement: &statement,
            login: &login,
            scope_kind: &scope_kind,
            scope_id: &scope_id,
            host: &host,
            port,
            path_prefixes: &prefixes,
            request_template: &template,
            operations: &operations,
            response_schema: &schema,
            credential: &credential,
            write_credential: &write_credential,
            allow_private,
            allow_delete,
            rate_limit,
            rate_window,
            created_by: None,
        },
    )
    .await?;
    append_audit(
        pool,
        None,
        None,
        "connector.added",
        &json!({
            "connector": connector.name,
            "connector_id": connector.id,
            "preset": preset,
            "scope_kind": connector.scope_kind,
            "scope_id": connector.scope_id,
            "host": connector.host,
            "port": connector.port,
            "operations": connector.operations.iter().map(|operation| operation.name.as_str()).collect::<Vec<_>>(),
        }),
    )
    .await?;
    println!(
        "{}\t{}\t{}:{}\t{}\t{} operations",
        connector.name,
        connector.scope_id,
        connector.host,
        connector.port,
        connector.kind,
        connector.operations.len()
    );
    Ok(())
}

fn connector_presets(json: bool) -> Result<()> {
    for preset in aerie_store::connectors::PRESETS {
        if json {
            println!(
                "{}",
                serde_json::to_string(&crate::connectors::preset_json(preset)).map_err(
                    |error| AerieError::Internal(format!("render the connector preset: {error}"))
                )?
            );
        } else {
            println!(
                "{}\t{}\t{}:{}\t{}\t{}\t{}",
                preset.id,
                preset.scope_kind,
                preset.host,
                preset.port,
                preset.path_prefixes.join(","),
                preset
                    .operations
                    .iter()
                    .map(|operation| operation.name)
                    .collect::<Vec<_>>()
                    .join(","),
                preset.summary
            );
        }
    }
    Ok(())
}

async fn connector_install_adapter(
    pool: &sqlx::AnyPool,
    args: Box<ConnectorInstallAdapter>,
) -> Result<()> {
    let text = std::fs::read_to_string(&args.manifest).map_err(|error| {
        AerieError::Config(format!("cannot read {}: {error}", args.manifest.display()))
    })?;
    let keys = crate::packs::Keyring::new(&args.keys)?;
    let options = crate::connector_adapters::InstallOptions {
        scope_id: &args.scope_id,
        scope_kind: args.scope_kind.as_deref(),
        credential: &args.credential,
        write_credential: &args.write_credential,
        allow_private: args.allow_private,
        allow_delete: args.allow_delete,
        rate_limit: args.rate_limit,
        rate_window: args.rate_window,
    };
    let row = crate::connector_adapters::install_file(
        pool,
        &text,
        &keys,
        &options,
        args.sha256.as_deref(),
    )
    .await?;
    append_audit(
        pool,
        None,
        None,
        "connector.adapter_installed",
        &json!({
            "adapter": row.adapter_id,
            "version": row.version,
            "publisher": row.publisher,
            "connector": row.connector_name,
            "sha256": row.sha256,
            "key_id": row.key_id,
        }),
    )
    .await?;
    println!(
        "{}\t{}\t{}\t{}\t{}",
        row.adapter_id, row.version, row.publisher, row.connector_name, row.sha256
    );
    Ok(())
}

async fn connector_adapters(pool: &sqlx::AnyPool, json: bool) -> Result<()> {
    for row in crate::connector_adapters::list(pool).await? {
        if json {
            println!(
                "{}",
                serde_json::to_string(&json!({
                    "adapter": row.adapter_id,
                    "version": row.version,
                    "publisher": row.publisher,
                    "connector": row.connector_name,
                    "sha256": row.sha256,
                    "key_id": row.key_id,
                    "installed_at": row.installed_at,
                }))
                .map_err(|error| AerieError::Internal(format!("render the adapter: {error}")))?
            );
        } else {
            println!(
                "{}\t{}\t{}\t{}\t{}",
                row.adapter_id, row.version, row.publisher, row.connector_name, row.sha256
            );
        }
    }
    Ok(())
}

async fn connector_remove_adapter(pool: &sqlx::AnyPool, id: &str) -> Result<()> {
    if !crate::connector_adapters::remove(pool, id).await? {
        return Err(AerieError::NotFound(format!("the installed adapter {id}")));
    }
    append_audit(
        pool,
        None,
        None,
        "connector.adapter_removed",
        &json!({"adapter": id}),
    )
    .await?;
    println!("removed\t{id}");
    Ok(())
}

async fn connector_list(pool: &sqlx::AnyPool, json: bool) -> Result<()> {
    for connector in aerie_store::connectors::list(pool).await? {
        if json {
            println!(
                "{}",
                serde_json::to_string(&crate::connectors::connector_json(&connector))
                    .map_err(|e| AerieError::Internal(format!("render the connector: {e}")))?
            );
        } else {
            println!(
                "{}\t{}\t{}:{}\t{}\tdisabled: {}",
                connector.name,
                connector.scope_id,
                connector.host,
                connector.port,
                connector.kind,
                if connector.enabled { "no" } else { "yes" }
            );
        }
    }
    for denied in aerie_store::connectors::denies(pool).await? {
        if json {
            println!(
                "{}",
                serde_json::to_string(&crate::connectors::deny_json(&denied))
                    .map_err(|e| AerieError::Internal(format!("render the deny: {e}")))?
            );
        } else {
            println!("denied\t{}\t{}	{}", denied.kind, denied.value, denied.note);
        }
    }
    Ok(())
}

/// Runs one handoff action.
async fn run_handoff(pool: &sqlx::AnyPool, action: HandoffAction) -> Result<()> {
    match action {
        HandoffAction::Add(args) => {
            let HandoffAdd {
                task,
                from,
                to,
                scope,
                next_action,
                transcript_ref,
                state,
                files,
                commands,
                questions,
                blockers,
            } = *args;
            let state: serde_json::Value = serde_json::from_str(&state)
                .map_err(|e| AerieError::Invalid(format!("the handoff state is not JSON: {e}")))?;
            let id = aerie_store::handoffs::record(
                pool,
                &aerie_store::handoffs::NewHandoff {
                    task: &task,
                    from: &from,
                    to: &to,
                    scope: &scope,
                    state,
                    files: &files,
                    commands: &commands,
                    questions: &questions,
                    blockers: &blockers,
                    next_action: &next_action,
                    transcript_ref: &transcript_ref,
                },
            )
            .await?;
            append_audit(
                pool,
                None,
                None,
                "handoff.recorded",
                &json!({"handoff": id, "task": task, "from": from, "to": to}),
            )
            .await?;
            println!("{id}\t{task}\t{from} → {to}");
            Ok(())
        }
        HandoffAction::List { task, json } => {
            for handoff in aerie_store::handoffs::list(pool, &task).await? {
                if json {
                    println!(
                        "{}",
                        serde_json::to_string(&serde_json::json!({
                            "id": handoff.id,
                            "from": handoff.from,
                            "to": handoff.to,
                            "scope": handoff.scope,
                            "state": handoff.state,
                            "files": handoff.files,
                            "commands": handoff.commands,
                            "questions": handoff.questions,
                            "blockers": handoff.blockers,
                            "next_action": handoff.next_action,
                            "transcript_ref": handoff.transcript_ref,
                            "created_at": handoff.created_at,
                        }))
                        .map_err(|e| AerieError::Internal(format!("render the handoff: {e}")))?
                    );
                } else {
                    println!(
                        "{}\t{} → {}\t{}\tnext: {}\t{}",
                        handoff.created_at,
                        handoff.from,
                        handoff.to,
                        handoff.scope,
                        handoff.next_action,
                        handoff.transcript_ref
                    );
                }
            }
            Ok(())
        }
        HandoffAction::Timeline { task, json } => {
            for event in aerie_store::handoffs::timeline(pool, &task).await? {
                if json {
                    println!(
                        "{}",
                        serde_json::to_string(&serde_json::json!({
                            "at": event.at,
                            "kind": event.kind,
                            "detail": event.detail,
                        }))
                        .map_err(|e| AerieError::Internal(format!("render the timeline: {e}")))?
                    );
                } else {
                    println!("{}\t{}\t{}", event.at, event.kind, event.detail);
                }
            }
            Ok(())
        }
    }
}

/// Returns the person a lab snapshot record names.
///
/// A named operator is used as given. Without one the installation's owner is named, which is the
/// account a single-account install acts as; a snapshot record is a statement about who wrote the
/// value down, so it is never anonymous.
async fn lab_operator(pool: &sqlx::AnyPool, named: Option<&str>) -> Result<String> {
    if let Some(named) = named.map(str::trim).filter(|named| !named.is_empty()) {
        return Ok(named.to_owned());
    }
    let owner = current_owner(pool).await?;
    let user = aerie_store::users::get_by_id(pool, &owner.user_id.to_string())
        .await?
        .ok_or_else(|| AerieError::NotFound("the owner account".to_owned()))?;
    Ok(user.username)
}

async fn run_lab(pool: &sqlx::AnyPool, action: LabAction) -> Result<()> {
    match action {
        LabAction::Add(args) => add_lab_resource(pool, *args).await,
        LabAction::List { json } => print_lab_resources(pool, json).await,
        LabAction::Lock {
            name,
            owner,
            ttl_secs,
        } => lock_lab_resource(pool, &name, &owner, ttl_secs).await,
        LabAction::Unlock { name, owner } => unlock_lab_resource(pool, &name, &owner).await,
        LabAction::Retire { name } => retire_lab_resource(pool, &name).await,
        LabAction::Restore {
            name,
            label,
            operator,
            execute,
        } => restore_lab_resource(pool, &name, label, operator.as_deref(), execute).await,
        LabAction::Snapshot {
            name,
            label,
            hash,
            operator,
            execute,
        } => snapshot_lab_resource(pool, &name, &label, &hash, operator.as_deref(), execute).await,
        LabAction::Delete { name } => delete_lab_resource(pool, &name).await,
        LabAction::Status { name, json } => run_lab_status(pool, name, json).await,
    }
}

/// Records a lab lock and prints it, with the note for a resource that refuses no job.
async fn lock_lab_resource(
    pool: &sqlx::AnyPool,
    name: &str,
    owner: &str,
    ttl_secs: Option<i64>,
) -> Result<()> {
    let ttl = ttl_secs.unwrap_or(aerie_store::lab::DEFAULT_TTL_SECS);
    let lock = aerie_store::lab::lock(pool, name, owner, ttl).await?;
    println!("{}\t{}\t{}", lock.name, lock.owner, lock.until);
    if !lock.enforced {
        tracing::info!(
            resource = %lock.name,
            "the lock is recorded, and it refuses no job: this resource is not a machine"
        );
        println!(
            "note: {} is not an enrolled machine, so this lock refuses no dispatched job; \
             it records who is using the resource and until when",
            lock.name
        );
    }
    Ok(())
}

/// Releases a lab lock, or says that none was set.
async fn unlock_lab_resource(pool: &sqlx::AnyPool, name: &str, owner: &str) -> Result<()> {
    if aerie_store::lab::unlock(pool, name, owner).await? {
        tracing::info!(resource = %name, "lab lock released");
    } else {
        tracing::info!(resource = %name, "no lab lock was set");
        println!("no lock was set on {name}");
    }
    Ok(())
}

/// Retires a lab resource and audits the change.
async fn retire_lab_resource(pool: &sqlx::AnyPool, name: &str) -> Result<()> {
    let changed = aerie_store::lab::set_status(pool, name, "retired").await?;
    append_audit(
        pool,
        None,
        None,
        "lab.retired",
        &json!({"resource": name, "changed": changed}),
    )
    .await?;
    println!(
        "{name}\t{}",
        if changed {
            "retired"
        } else {
            "already retired"
        }
    );
    Ok(())
}

/// Records a restore as the resource's baseline, or marks a resource ready.
async fn restore_lab_resource(
    pool: &sqlx::AnyPool,
    name: &str,
    label: Option<String>,
    operator: Option<&str>,
    execute: bool,
) -> Result<()> {
    if execute {
        return aerie_store::lab::refuse_gateway_operation(pool, name, "restore").await;
    }
    let Some(label) = label else {
        let changed = aerie_store::lab::set_status(pool, name, "ready").await?;
        append_audit(
            pool,
            None,
            None,
            "lab.restored",
            &json!({"resource": name, "changed": changed}),
        )
        .await?;
        println!(
            "{name}\t{}",
            if changed { "ready" } else { "already ready" }
        );
        return Ok(());
    };
    let operator = lab_operator(pool, operator).await?;
    let snapshot = aerie_store::lab::restore_snapshot(pool, name, &label, &operator).await?;
    println!(
        "{}\t{}\t{}",
        snapshot.label, snapshot.hash, snapshot.baseline_at
    );
    println!(
        "note: {} is now the recorded baseline of {}; no hypervisor was called and \
         nothing on the machine changed",
        snapshot.label, name
    );
    Ok(())
}

/// Records a snapshot promise and prints it.
async fn snapshot_lab_resource(
    pool: &sqlx::AnyPool,
    name: &str,
    label: &str,
    hash: &str,
    operator: Option<&str>,
    execute: bool,
) -> Result<()> {
    if execute {
        return aerie_store::lab::refuse_gateway_operation(pool, name, "snapshot").await;
    }
    let operator = lab_operator(pool, operator).await?;
    let id = aerie_store::lab::record_snapshot(
        pool,
        &aerie_store::lab::NewSnapshot {
            resource: name,
            label,
            hash,
            operator: &operator,
        },
    )
    .await?;
    println!("{id}");
    println!(
        "note: {} records {label} for {name}; it took no snapshot and called no hypervisor",
        hash.trim()
    );
    Ok(())
}

/// Refuses a delete: the gateway has no operation to back it.
async fn delete_lab_resource(pool: &sqlx::AnyPool, name: &str) -> Result<()> {
    aerie_store::lab::refuse_gateway_operation(pool, name, "delete").await
}

/// Inventories one lab resource and prints its identifier.
async fn add_lab_resource(pool: &sqlx::AnyPool, args: LabAdd) -> Result<()> {
    let LabAdd {
        name,
        kind,
        owner,
        access_path,
        labels,
        snapshot,
        config_hash,
        status,
        machine,
        secret,
    } = args;
    let labels = labels.join(",");
    let id = aerie_store::lab::add(
        pool,
        &aerie_store::lab::NewResource {
            kind: &kind,
            name: &name,
            labels: &labels,
            owner: &owner,
            access_path: &access_path,
            snapshot_baseline: snapshot.as_deref().unwrap_or_default(),
            config_hash: config_hash.as_deref().unwrap_or_default(),
            status: status.as_deref().unwrap_or_default(),
            machine_id: machine.as_deref().unwrap_or_default(),
            secret_ref: secret.as_deref().unwrap_or_default(),
        },
    )
    .await?;
    println!("{id}");
    tracing::info!(resource = %name, id = %id, "lab resource inventoried");
    Ok(())
}

/// Prints every lab resource, as text or JSON.
async fn print_lab_resources(pool: &sqlx::AnyPool, json: bool) -> Result<()> {
    let now = aerie_core::now_unix();
    for resource in aerie_store::lab::list(pool).await? {
        let state = aerie_store::lab::lock_state(pool, &resource.id, now).await?;
        let gateway = resource.gateway();
        if json {
            let value = serde_json::json!({
                "id": resource.id,
                "name": resource.name,
                "kind": resource.kind,
                "labels": resource.labels,
                "owner": resource.owner,
                "access_path": resource.access_path,
                "snapshot_baseline": resource.snapshot_baseline,
                "config_hash": resource.config_hash,
                "status": resource.status,
                "machine": resource.machine_id,
                "secret": resource.secret_ref,
                "enforced": resource.enforceable(),
                "gateway": {
                    "configured": gateway.configured,
                    "adapter": gateway.adapter,
                    "detail": gateway.detail,
                },
                "lock": state.as_str(),
                "lock_owner": state.owner(),
            });
            println!(
                "{}",
                serde_json::to_string(&value)
                    .map_err(|e| AerieError::Internal(format!("render the lab: {e}")))?
            );
        } else {
            println!(
                "{}\t{}\t{}\t{}\t{}\t{}",
                resource.name,
                resource.kind,
                resource.status,
                state.as_str(),
                state.owner(),
                resource.machine_id
            );
        }
    }
    Ok(())
}

/// Prints one lab resource, or every resource, as text or JSON.
async fn run_lab_status(pool: &sqlx::AnyPool, name: Option<String>, json: bool) -> Result<()> {
    let now = aerie_core::now_unix();
    let rows = match name {
        Some(name) => vec![aerie_store::lab::get(pool, &name).await?],
        None => aerie_store::lab::list(pool).await?,
    };
    for resource in rows {
        let state = aerie_store::lab::lock_state(pool, &resource.id, now).await?;
        let gateway = resource.gateway();
        if json {
            let value = serde_json::json!({
                "name": resource.name,
                "kind": resource.kind,
                "status": resource.status,
                "owner": resource.owner,
                "access_path": resource.access_path,
                "snapshot_baseline": resource.snapshot_baseline,
                "config_hash": resource.config_hash,
                "labels": resource.labels,
                "machine": resource.machine_id,
                "secret": resource.secret_ref,
                "enforced": resource.enforceable(),
                "gateway": {
                    "configured": gateway.configured,
                    "adapter": gateway.adapter,
                    "detail": gateway.detail,
                },
                "lock": state.as_str(),
                "lock_owner": state.owner(),
            });
            println!(
                "{}",
                serde_json::to_string(&value)
                    .map_err(|e| AerieError::Internal(format!("render the lab: {e}")))?
            );
            continue;
        }
        println!("{} ({})", resource.name, resource.kind);
        println!("  status     {}", resource.status);
        println!("  owner      {}", resource.owner);
        println!("  access     {}", resource.access_path);
        println!("  labels     {}", resource.labels);
        println!(
            "  baseline   {}   (recorded; nothing restores it)",
            if resource.snapshot_baseline.is_empty() {
                "-"
            } else {
                &resource.snapshot_baseline
            }
        );
        println!(
            "  config     {}",
            if resource.config_hash.is_empty() {
                "-"
            } else {
                &resource.config_hash
            }
        );
        println!(
            "  machine    {}",
            if resource.machine_id.is_empty() {
                "- (not a machine; a lock refuses no job)"
            } else {
                &resource.machine_id
            }
        );
        println!(
            "  secret     {}",
            if resource.secret_ref.is_empty() {
                "-"
            } else {
                &resource.secret_ref
            }
        );
        println!(
            "  gateway    {} ({})",
            if gateway.configured {
                gateway.adapter
            } else {
                "none"
            },
            gateway.detail
        );
        match state {
            aerie_store::lab::LockState::Unlocked => println!("  lock       unlocked"),
            aerie_store::lab::LockState::Held { owner, until } => {
                println!("  lock       held by {owner} until {until}");
            }
            aerie_store::lab::LockState::Stale { owner, ended } => {
                println!(
                    "  lock       STALE: {owner} took it and it ended at {ended}; it \
                             refuses no job and anybody may release it"
                );
            }
        }
    }
    Ok(())
}

async fn run_routine(pool: &sqlx::AnyPool, action: RoutineAction) -> Result<()> {
    let owner = current_owner(pool).await?;
    let actor = owner.user_id.to_string();
    match action {
        RoutineAction::Add(args) => {
            let RoutineAdd {
                name,
                bot,
                prompt,
                scope,
                write_scope,
                reasoning_effort,
                deliver,
                budget_micros,
                every,
                cron,
                timezone,
                window,
                days,
                jitter,
                missed_run,
            } = *args;
            let spec = schedule_spec(every, cron.as_deref(), &timezone)?;
            let window = schedule_window(window.as_deref(), days.as_deref(), jitter)?;
            let now = aerie_core::now_unix();
            let next_run_at = crate::scheduler::next_due(&spec, &window, now)?;
            let routine = aerie_store::routines::add(
                pool,
                &aerie_store::routines::NewRoutine {
                    name: &name,
                    owner: &actor,
                    bot: &bot,
                    prompt: &prompt,
                    scope: &scope,
                    write_scope: &write_scope,
                    reasoning_effort: &reasoning_effort,
                    deliver: &deliver,
                    budget_micros,
                    spec: spec.clone(),
                    window: window.clone(),
                    missed_run: &missed_run,
                    next_run_at,
                },
            )
            .await?;
            append_audit(
                pool,
                Some(&actor),
                None,
                "routine.created",
                &serde_json::json!({
                    "routine": routine.name,
                    "routine_id": routine.id,
                    "bot": routine.bot,
                    "spec": spec_display(&spec),
                    "window": window_display(&window),
                    "missed_run": missed_run,
                    "budget_micros": routine.budget_micros,
                    "reasoning_effort": routine.reasoning_effort,
                    "deliver": routine.deliver,
                    "read_only": routine.write_scope.trim().is_empty(),
                    "next_run_at": next_run_at,
                }),
            )
            .await?;
            println!("{} {}", routine.name, next_run_at);
            Ok(())
        }
        RoutineAction::List { json } => {
            for routine in aerie_store::routines::list(pool).await? {
                if json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "id": routine.id,
                            "name": routine.name,
                            "bot": routine.bot,
                            "scope": routine.scope,
                            "write_scope": routine.write_scope,
                            "reasoning_effort": routine.reasoning_effort,
                            "deliver": routine.deliver,
                            "read_only": routine.write_scope.trim().is_empty(),
                            "budget_micros": routine.budget_micros,
                            "failures": routine.failures,
                        })
                    );
                } else {
                    println!(
                        "{}\t{}\t{}\treads {}\twrites {}",
                        routine.name,
                        routine.bot,
                        if routine.write_scope.trim().is_empty() {
                            "read-only"
                        } else {
                            "declared write"
                        },
                        routine.budget_micros,
                        if routine.write_scope.trim().is_empty() {
                            "nothing"
                        } else {
                            routine.write_scope.as_str()
                        }
                    );
                }
            }
            Ok(())
        }
        RoutineAction::Pause { name } => {
            let routine =
                aerie_store::routines::set_state(pool, &name, "paused", default_next_run()).await?;
            append_audit(
                pool,
                Some(&actor),
                None,
                "routine.paused",
                &serde_json::json!({"routine": routine.name, "routine_id": routine.id}),
            )
            .await?;
            println!("{} paused", routine.name);
            Ok(())
        }
        RoutineAction::Resume { name } => {
            let routine = aerie_store::routines::get(pool, &name).await?;
            let schedule = aerie_store::schedules::get(pool, &routine.schedule_id).await?;
            let next = crate::scheduler::next_window(&schedule, aerie_core::now_unix())?;
            let resumed = aerie_store::routines::set_state(pool, &name, "active", next).await?;
            append_audit(
                pool,
                Some(&actor),
                None,
                "routine.resumed",
                &serde_json::json!({
                    "routine": resumed.name,
                    "routine_id": resumed.id,
                    "next_run_at": next,
                }),
            )
            .await?;
            println!("{} active, next {}", resumed.name, next);
            Ok(())
        }
        RoutineAction::RunNow { name } => {
            let routine = aerie_store::routines::run_now(pool, &name).await?;
            append_audit(
                pool,
                Some(&actor),
                None,
                "routine.run_now",
                &serde_json::json!({"routine": routine.name, "routine_id": routine.id}),
            )
            .await?;
            println!("{} is due at the next tick", routine.name);
            Ok(())
        }
        RoutineAction::Runs { name, limit, json } => {
            let routine = aerie_store::routines::get(pool, &name).await?;
            for run in aerie_store::routines::runs(pool, &routine.id, limit).await? {
                if json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "id": run.id,
                            "key": run.key,
                            "planned_at": run.planned_at,
                            "started_at": run.started_at,
                            "ended_at": run.ended_at,
                            "state": run.state,
                            "tokens": run.tokens,
                            "cost_micros": run.cost_micros,
                            "actions": run.actions,
                            "result": run.result,
                            "error": run.error,
                            "conversation": run.conversation_id,
                        })
                    );
                } else {
                    println!(
                        "{}\t{}\tstarted {}\ttokens {}\tcost {}µ\tconversation {}\t{}",
                        run.id,
                        run.state,
                        run.started_at,
                        run.tokens,
                        run.cost_micros,
                        run.conversation_id.as_deref().unwrap_or("-"),
                        run.result
                    );
                }
            }
            Ok(())
        }
    }
}

/// Runs an account command.
///
/// The password is read from standard input and never from an argument, because
/// an argument is visible in the process list to every other account on the
/// machine.
/// Runs one team command.
///
/// The acting account is resolved once, before the command (see [`ACTING`]), and
/// every write names it. Inviting or accepting with no account is refused rather
/// than recorded against nobody: a grant that names no grantor is a grant out of
/// nowhere.
async fn run_team(pool: &sqlx::AnyPool, action: TeamAction) -> Result<()> {
    let actor = local_actor().ok_or_else(|| {
        AerieError::Config(
            "a team command acts as an account; run it as the owner or name one with --as"
                .to_owned(),
        )
    })?;
    match action {
        TeamAction::Create { name, slug } => {
            let id = aerie_store::teams::create(pool, &name, &slug, actor).await?;
            println!("{id} {slug}");
            Ok(())
        }
        TeamAction::List { json } => {
            let teams = aerie_store::teams::list(pool).await?;
            for team in teams {
                if json {
                    let row = serde_json::json!({
                        "id": team.id,
                        "name": team.name,
                        "slug": team.slug,
                    });
                    println!("{row}");
                } else {
                    println!("{} {} {}", team.id, team.slug, team.name);
                }
            }
            Ok(())
        }
        TeamAction::Invite {
            team,
            role,
            scope_type,
            scope_id,
            email,
            lifetime,
        } => {
            let id = aerie_store::teams::resolve(pool, &team).await?;
            let scope_id = scope_id.unwrap_or_else(|| id.clone());
            let (_invitation, token) = aerie_store::teams::invite(
                pool,
                &id,
                &role,
                &scope_type,
                &scope_id,
                &email,
                actor,
                lifetime,
            )
            .await?;
            // The token prints once, and nothing else does. It is not in the
            // audit row, which is why the two are separate values.
            println!("{token}");
            Ok(())
        }
        TeamAction::Accept { token_stdin, token } => {
            team_accept(pool, token_stdin, token, actor).await
        }
        TeamAction::Invitations { team } => team_invitations(pool, &team).await,
        TeamAction::Revoke { invitation } => {
            aerie_store::teams::revoke(pool, &invitation, actor).await?;
            println!("revoked {invitation}");
            Ok(())
        }
    }
}

async fn team_accept(
    pool: &sqlx::AnyPool,
    token_stdin: bool,
    token: Option<String>,
    actor: &str,
) -> Result<()> {
    let token = match (token_stdin, token) {
        (true, _) => {
            let mut text = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
                .map_err(|e| AerieError::Invalid(format!("read the token: {e}")))?;
            text.trim().to_owned()
        }
        (false, Some(token)) => token,
        (false, None) => {
            return Err(AerieError::Invalid(
                "give the token with --token-stdin or --token".to_owned(),
            ));
        }
    };
    if token.is_empty() {
        return Err(AerieError::Invalid(
            "the invitation token is empty".to_owned(),
        ));
    }
    let member = aerie_store::teams::accept(pool, &token, actor).await?;
    println!("{member}");
    Ok(())
}

async fn team_invitations(pool: &sqlx::AnyPool, team: &str) -> Result<()> {
    let id = aerie_store::teams::resolve(pool, team).await?;
    for invitation in aerie_store::teams::invitations(pool, &id).await? {
        let state = if invitation.accepted {
            "accepted"
        } else if invitation.revoked {
            "revoked"
        } else {
            "open"
        };
        println!(
            "{} {} {} {} {} {}",
            invitation.id,
            state,
            invitation.role,
            invitation.scope_type,
            invitation.scope_id,
            invitation.expires_at
        );
    }
    Ok(())
}

async fn run_user(pool: &sqlx::AnyPool, action: UserAction) -> Result<()> {
    match action {
        UserAction::Add {
            name,
            password_stdin,
            role,
        } => {
            if !password_stdin {
                return Err(AerieError::Invalid(
                    "pass --password-stdin; a password on the command line leaks to the process list"
                        .to_owned(),
                ));
            }
            let password = read_password_stdin()?;
            let role = aerie_store::users::Role::parse(&role).map_err(|_| {
                AerieError::Invalid(format!("{role} is not owner, admin, or member"))
            })?;
            let user = aerie_store::users::create(pool, &name, &password, role).await?;
            println!("{} {}", user.username, user.role.as_str());
            append_audit(
                pool,
                local_actor(),
                None,
                "user.created",
                &serde_json::json!({ "user": user.username, "role": user.role.as_str() }),
            )
            .await?;
            Ok(())
        }
        UserAction::List { json } => {
            let users = aerie_store::users::list(pool).await?;
            for user in users {
                if json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "id": user.id,
                            "username": user.username,
                            "role": user.role.as_str(),
                            "disabled": user.disabled,
                            "created_at": user.created_at,
                        })
                    );
                } else {
                    println!(
                        "{} {} {}",
                        user.username,
                        user.role.as_str(),
                        if user.disabled { "disabled" } else { "enabled" }
                    );
                }
            }
            Ok(())
        }
        UserAction::Role { name, role } => {
            let role = aerie_store::users::Role::parse(&role).map_err(|_| {
                AerieError::Invalid(format!("{role} is not owner, admin, or member"))
            })?;
            let user = aerie_store::users::set_role(pool, &name, role).await?;
            println!("{} {}", user.username, user.role.as_str());
            append_audit(
                pool,
                local_actor(),
                None,
                "user.role_changed",
                &serde_json::json!({ "user": user.username, "role": user.role.as_str() }),
            )
            .await?;
            Ok(())
        }
        UserAction::Disable { name, enable } => {
            let user = aerie_store::users::set_disabled(pool, &name, !enable).await?;
            println!(
                "{} {}",
                user.username,
                if user.disabled { "disabled" } else { "enabled" }
            );
            append_audit(
                pool,
                local_actor(),
                None,
                "user.disabled",
                &serde_json::json!({ "user": user.username, "disabled": user.disabled }),
            )
            .await?;
            Ok(())
        }
    }
}

/// The account this process acts as, once resolved.
///
/// The audit rows a command writes name the person who ran it, so the identifier
/// is kept here rather than threaded through fifty functions. It is set once,
/// after the store is open and before the command runs. A bootstrap has no
/// account yet, so the slot stays empty and those rows record no actor, which is
/// the truth: `store init` is the act that creates the first account.
static ACTING: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Returns the acting account's identifier, when one is resolved.
fn local_actor() -> Option<&'static str> {
    ACTING.get().map(String::as_str)
}

/// Resolves the account a command acts as.
///
/// A named account must exist and must be able to sign in: a disabled account
/// that still signs a record is a record that names somebody who is not there.
/// Without a name the answer is the oldest enabled owner, which is what a
/// single-account installation has always used.
async fn acting_account(
    pool: &sqlx::AnyPool,
    named: Option<&str>,
) -> Result<aerie_store::users::User> {
    let Some(name) = named else {
        let owner = current_owner(pool).await?;
        return aerie_store::users::get_by_id(pool, &owner.user_id.to_string())
            .await?
            .ok_or_else(|| AerieError::NotFound("the owner account".to_owned()));
    };
    let user = aerie_store::users::get(pool, name)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("an account named {name}")))?;
    if user.disabled {
        return Err(AerieError::Invalid(format!(
            "the account {name} is disabled, so it cannot act"
        )));
    }
    Ok(user)
}

/// Reads a password from standard input, without the newline.
fn read_password_stdin() -> Result<String> {
    use std::io::Read;
    let mut password = String::new();
    std::io::stdin()
        .read_to_string(&mut password)
        .map_err(|e| AerieError::Internal(format!("standard input: {e}")))?;
    let password = password.trim_end_matches(['\r', '\n']).to_owned();
    if password.is_empty() {
        return Err(AerieError::Invalid("the password is empty".to_owned()));
    }
    Ok(password)
}

async fn run_review(pool: &sqlx::AnyPool, action: ReviewAction, actor: &str) -> Result<()> {
    match action {
        ReviewAction::Define {
            project,
            quorum,
            roles,
            steps,
            holdout,
            family_separation,
        } => {
            review_define(
                pool,
                actor,
                &project,
                quorum,
                &roles,
                steps,
                holdout,
                family_separation,
            )
            .await
        }
        ReviewAction::Assign {
            project,
            job,
            member,
            role,
            auto,
            reviewer_model,
            due_at,
        } => {
            review_assign(
                pool,
                ReviewAssign {
                    project,
                    job,
                    member,
                    role,
                    auto,
                    reviewer_model,
                    due_at,
                },
            )
            .await
        }
        ReviewAction::Decide {
            assignment,
            approve,
            evidence,
        } => review_decide(pool, &assignment, approve, &evidence).await,
        ReviewAction::Reviewer {
            member,
            key,
            model,
            remove,
        } => review_reviewer(pool, actor, member, key, model, remove).await,
        ReviewAction::Holdout { project, reviewer } => {
            review_holdout(pool, actor, project, reviewer).await
        }
        ReviewAction::Overdue { json } => review_overdue(pool, json).await,
        ReviewAction::Escalate => review_escalate(pool).await,
        ReviewAction::Status { project, job, json } => {
            review_status(pool, &project, &job, json).await
        }
    }
}

/// Defines a review process, defaulting to one `review` step.
#[allow(clippy::too_many_arguments)]
async fn review_define(
    pool: &sqlx::AnyPool,
    actor: &str,
    project: &str,
    quorum: u32,
    roles: &[String],
    steps: Vec<String>,
    holdout: bool,
    family_separation: bool,
) -> Result<()> {
    let steps = if steps.is_empty() {
        vec!["review".to_owned()]
    } else {
        steps
    };
    let id = aerie_store::reviews::define(
        pool,
        &aerie_store::reviews::NewProcess {
            project_id: project,
            steps: &steps,
            quorum,
            required_roles: roles,
            holdout_required: holdout,
            require_family_separation: family_separation,
            updated_by: actor,
        },
    )
    .await?;
    println!("{id} {project} quorum {quorum}");
    Ok(())
}

/// Records one approval or change request.
async fn review_decide(
    pool: &sqlx::AnyPool,
    assignment: &str,
    approve: bool,
    evidence: &str,
) -> Result<()> {
    let decision = if approve {
        aerie_store::reviews::Decision::Approved
    } else {
        aerie_store::reviews::Decision::ChangesRequested
    };
    aerie_store::reviews::decide(pool, assignment, decision, evidence).await?;
    println!("{assignment} {}", decision.as_str());
    Ok(())
}

/// Prints the reviews past their due time, as text or JSON.
async fn review_overdue(pool: &sqlx::AnyPool, json: bool) -> Result<()> {
    for late in aerie_store::reviews::overdue(pool, aerie_core::now_unix()).await? {
        if json {
            println!(
                "{}",
                json!({
                    "assignment": late.assignment,
                    "project_id": late.project_id,
                    "job_id": late.job_id,
                    "required_role": late.required_role,
                    "assignee_user_id": late.assignee_user_id,
                    "due_at": late.due_at,
                    "level": late.level.as_str(),
                })
            );
        } else {
            println!(
                "{}\t{}\t{}\t{}\t{}",
                late.assignment,
                late.job_id,
                late.required_role,
                late.due_at,
                late.level.as_str()
            );
        }
    }
    Ok(())
}

/// Runs the same escalation sweep the serving hub runs on its timer.
async fn review_escalate(pool: &sqlx::AnyPool) -> Result<()> {
    // One implementation, two callers: the serving hub runs the same sweep on
    // a timer, so a person who checks by hand and a hub that checks by itself
    // cannot disagree about who is told.
    let escalated = crate::escalation::sweep(pool, aerie_core::now_unix()).await?;
    if escalated == 0 {
        println!("no review is past its due time");
    } else {
        println!("{escalated} overdue reviews escalated");
    }
    Ok(())
}

/// Prints the standing of one job's review, as text or JSON.
async fn review_status(pool: &sqlx::AnyPool, project: &str, job: &str, json: bool) -> Result<()> {
    let process = aerie_store::reviews::process_of(pool, project).await?;
    let status = aerie_store::reviews::status(pool, &process.id, job).await?;
    if json {
        let row = serde_json::json!({
            "process": process.id,
            "job": job,
            "quorum": status.quorum,
            "approvals": status.approvals,
            "approved_roles": status.approved_roles,
            "missing_roles": status.missing_roles,
            "satisfied": status.satisfied,
            "holdout_required": process.holdout_required,
        });
        println!("{row}");
    } else {
        println!(
            "{} of {} approvals, roles missing {}, satisfied {}",
            status.approvals,
            status.quorum,
            if status.missing_roles.is_empty() {
                "none".to_owned()
            } else {
                status.missing_roles.join(", ")
            },
            status.satisfied
        );
    }
    Ok(())
}

/// The fields of `review assign`, gathered so the arm passes one value.
struct ReviewAssign {
    project: String,
    job: String,
    member: Option<String>,
    role: String,
    auto: Option<String>,
    reviewer_model: String,
    due_at: Option<i64>,
}

async fn review_assign(pool: &sqlx::AnyPool, assign: ReviewAssign) -> Result<()> {
    let process = aerie_store::reviews::process_of(pool, &assign.project).await?;
    let id = match (assign.member, assign.auto) {
        (Some(member), None) => {
            let member = resolve_member(pool, &process, &member).await?;
            aerie_store::reviews::assign(
                pool,
                &process.id,
                &assign.job,
                &member,
                &assign.role,
                &assign.reviewer_model,
                assign.due_at,
            )
            .await?
        }
        (None, Some(name)) => {
            let strategy = aerie_store::reviews::Strategy::parse(&name).ok_or_else(|| {
                AerieError::Invalid(format!(
                    "{name:?} is not a strategy; use round-robin or least-loaded"
                ))
            })?;
            aerie_store::reviews::assign_auto(
                pool,
                &process.id,
                &assign.job,
                &assign.role,
                &assign.reviewer_model,
                strategy,
                assign.due_at,
            )
            .await?
        }
        _ => {
            return Err(AerieError::Invalid(
                "name a member or ask for a strategy with --auto, not both".to_owned(),
            ));
        }
    };
    println!("{} {} {}", id, assign.job, assign.role);
    Ok(())
}

async fn review_reviewer(
    pool: &sqlx::AnyPool,
    actor: &str,
    member: String,
    key: String,
    model: String,
    remove: bool,
) -> Result<()> {
    if remove {
        let gone = aerie_store::reviewer_bindings::unbind(pool, &member).await?;
        append_audit(
            pool,
            Some(actor),
            None,
            "reviewer.unbound",
            &json!({"member": member, "removed": gone}),
        )
        .await?;
        println!("{member}\t{}", if gone { "unbound" } else { "no binding" });
        return Ok(());
    }
    let binding =
        aerie_store::reviewer_bindings::bind(pool, &member, &key, &model, Some(actor)).await?;
    append_audit(
        pool,
        Some(actor),
        None,
        "reviewer.bound",
        &json!({
            "member": binding.member_id,
            "key": binding.key_id,
            "model": binding.model,
        }),
    )
    .await?;
    println!(
        "{}\t{}\t{}",
        binding.member_id, binding.key_id, binding.model
    );
    Ok(())
}

async fn review_holdout(
    pool: &sqlx::AnyPool,
    actor: &str,
    project: Option<String>,
    reviewer: bool,
) -> Result<()> {
    let project_id = match project.as_deref() {
        Some(name) => Some(aerie_store::projects::get(pool, name).await?.id),
        None => None,
    };
    let record = if reviewer {
        let config = provider_config_or_none()?.ok_or_else(|| {
            AerieError::Config(
                "a reviewer holdout needs a model provider: set AERIE_BASE_URL, AERIE_MODEL, \
                 and a key, or set one up with /setup"
                    .to_owned(),
            )
        })?;
        let broker = crate::broker::Broker::new();
        let context = crate::provider::Context {
            broker: &broker,
            key: crate::broker::InstanceKey::new("holdout", "reviewer"),
            pace: crate::broker::Pace::default(),
            config,
            gate: None,
        };
        crate::holdout::run_reviewer(pool, &context, project_id.as_deref(), Some(actor)).await?
    } else {
        crate::holdout::run(pool, project_id.as_deref(), Some(actor)).await?
    };
    for line in &record.detail {
        println!("{line}");
    }
    append_audit(
        pool,
        Some(actor),
        None,
        "review.holdout",
        &json!({
            "project": project_id,
            "run": record.run.id,
            "cases": record.run.cases,
            "caught": record.run.caught,
            "missed": record.run.missed,
            "verdict": record.run.verdict.as_str(),
            "kind": record.run.kind.as_str(),
        }),
    )
    .await?;
    println!(
        "{} of {} planted {} caught: {}",
        record.run.caught,
        record.run.cases,
        if record.run.kind == aerie_store::holdout::Kind::Reviewer {
            "changes"
        } else {
            "defects"
        },
        record.run.verdict.as_str()
    );
    if record.run.verdict == aerie_store::holdout::Verdict::Failed {
        // A failed holdout is an exit code and not a sentence: a script that
        // runs this before a release has to stop.
        return Err(AerieError::PolicyDenied(format!(
            "the holdout missed {} planted defect(s): {}",
            record.run.missed.len(),
            record.run.missed.join(", ")
        )));
    }
    Ok(())
}

/// Resolves a member identifier, or an account name, to a membership of the
/// process's team.
async fn resolve_member(
    pool: &sqlx::AnyPool,
    process: &aerie_store::reviews::Process,
    member_or_name: &str,
) -> Result<String> {
    let team: Option<String> = sqlx::query_scalar("SELECT team_id FROM projects WHERE id = $1")
        .bind(&process.project_id)
        .fetch_optional(pool)
        .await?;
    let Some(team) = team else {
        return Err(AerieError::Invalid(
            "the project belongs to no team".to_owned(),
        ));
    };
    let found: Option<String> = sqlx::query_scalar(
        "SELECT m.id FROM team_members m JOIN users u ON u.id = m.user_id \
         WHERE m.team_id = $1 AND m.status = 'active' \
         AND (m.id = $2 OR u.username = $2)",
    )
    .bind(&team)
    .bind(member_or_name)
    .fetch_optional(pool)
    .await?;
    found.ok_or_else(|| {
        AerieError::Invalid(format!(
            "{member_or_name:?} is not an active member of this team"
        ))
    })
}

async fn run_machine(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    action: MachineAction,
) -> Result<()> {
    use aerie_store::enrolment;
    let owner = current_owner(pool).await?;
    let actor = owner.user_id.to_string();
    match action {
        MachineAction::Token { lifetime } => {
            let issued = enrolment::issue_token(pool, &owner.user_id, lifetime).await?;
            append_audit(
                pool,
                Some(&actor),
                None,
                "machine.token_issued",
                &json!({"token_id": issued.id, "hint": issued.hint, "expires_at": issued.expires_at}),
            )
            .await?;
            // The token goes to standard output, so a caller can pipe it. It is
            // never logged.
            println!("{}", issued.token);
            tracing::info!(
                token_id = %issued.id,
                hint = %issued.hint,
                expires_at = issued.expires_at,
                "enrolment token issued; it prints once"
            );
            Ok(())
        }
        MachineAction::List { json } => {
            let rows = aerie_store::jobs::list_machines(pool).await?;
            for machine in rows {
                if json {
                    let body = json!({
                        "id": machine.id,
                        "status": machine.status,
                        "hostname": machine.hostname,
                        "os": machine.os,
                        "arch": machine.arch,
                    });
                    println!("{body}");
                } else {
                    println!(
                        "{}\t{}\t{}\t{}\t{}",
                        machine.id, machine.status, machine.hostname, machine.os, machine.arch
                    );
                }
            }
            Ok(())
        }
        MachineAction::Quarantine { id, reason } => {
            let machine_id = aerie_core::MachineId::parse(&id)?;
            if reason.trim().is_empty() {
                return Err(AerieError::Invalid(
                    "a quarantine needs a reason".to_owned(),
                ));
            }
            let previous =
                aerie_store::jobs::set_machine_status(pool, &machine_id.to_string(), "quarantined")
                    .await?;
            append_audit(
                pool,
                Some(&actor),
                None,
                "machine.quarantined",
                &json!({"machine_id": machine_id.to_string(), "reason": reason, "previous": previous}),
            )
            .await?;
            tracing::warn!(machine_id = %machine_id, previous = %previous, "machine quarantined");
            Ok(())
        }
        MachineAction::Unquarantine { id } => {
            let machine_id = aerie_core::MachineId::parse(&id)?;
            let previous =
                aerie_store::jobs::set_machine_status(pool, &machine_id.to_string(), "active")
                    .await?;
            if previous != "quarantined" {
                tracing::warn!(machine_id = %machine_id, previous = %previous, "the machine was not quarantined; it is active now");
            }
            append_audit(
                pool,
                Some(&actor),
                None,
                "machine.released",
                &json!({"machine_id": machine_id.to_string(), "previous": previous}),
            )
            .await?;
            tracing::info!(machine_id = %machine_id, "machine released");
            Ok(())
        }
        MachineAction::Revoke { id } => {
            let machine_id = aerie_core::MachineId::parse(&id)?;
            enrolment::revoke_machine(pool, &machine_id).await?;
            // A revocation means the machine is not trusted, so the work it is
            // running stops with it. The cancel travels to the agent through the
            // session that is still open, which is the only part of a revocation
            // that reaches a machine already connected.
            let cancelled =
                aerie_store::fleet::cancel_running_machine(pool, &machine_id.to_string()).await?;
            append_audit(
                pool,
                Some(&actor),
                None,
                "machine.revoked",
                &json!({"machine_id": id, "cancelled": cancelled}),
            )
            .await?;
            // The registry lives in the serving process, so a hub that is running
            // is asked to close the socket. A hub that is not running has no
            // session to close, and a failure here does not undo the revocation:
            // the command reports it and continues.
            match crate::admin::call(
                data_dir,
                &crate::admin::Request::MachineEvict {
                    machine: machine_id.to_string(),
                },
            )
            .await
            {
                Ok(_) => tracing::info!(machine_id = %id, "the open session was closed"),
                Err(error) => tracing::info!(
                    error = %error,
                    machine_id = %id,
                    "no session was closed; the revocation stands and the machine is refused on                      its next hello"
                ),
            }
            tracing::info!(machine_id = %id, cancelled, "machine revoked");
            Ok(())
        }
        MachineAction::Prune { older_than } => {
            let pruned = enrolment::prune_pending(pool, older_than).await?;
            append_audit(
                pool,
                Some(&actor),
                None,
                "machine.pruned",
                &json!({"count": pruned, "older_than_secs": older_than}),
            )
            .await?;
            tracing::info!(count = pruned, "pending machines revoked");
            Ok(())
        }
        MachineAction::Capability { action } => run_machine_capability(pool, &actor, action).await,
        MachineAction::Rotate { id } => {
            let machine_id = aerie_core::MachineId::parse(&id)?;
            let secret = enrolment::rotate_secret(pool, &machine_id).await?;
            append_audit(
                pool,
                Some(&actor),
                None,
                "machine.secret_rotated",
                &json!({"machine_id": id}),
            )
            .await?;
            // The new secret prints once, for the agent to write to its file.
            println!("{secret}");
            tracing::info!(machine_id = %id, "machine secret rotated; it prints once");
            Ok(())
        }
    }
}

/// Runs a desktop command.
///
/// The hub records what the agent reports. It never names an image and never
/// claims a display, because the agent owns both. An image that the hub does not
/// know is stored as an empty string.
async fn run_desktop(
    pool: &sqlx::AnyPool,
    action: DesktopAction,
    actor: &aerie_store::users::User,
) -> Result<()> {
    match action {
        DesktopAction::Open {
            machine,
            display: display_id,
            input,
        } => {
            // The agent owns the image, so the hub stores what it knows: nothing.
            let session =
                aerie_store::desktop::open(pool, &machine, "", &display_id, &actor.username, input)
                    .await?;
            append_audit(
                pool,
                Some(&actor.id),
                None,
                "desktop.opened",
                &json!({
                    "session": &session.id,
                    "machine": &machine,
                    "display": &display_id,
                    "input": input,
                    "viewer": &actor.username,
                }),
            )
            .await?;
            println!("{}", session.id);
            tracing::info!(session = %session.id, machine = %machine, display_id = %display_id, input, "desktop opened");
            Ok(())
        }
        DesktopAction::Close { session, reason } => {
            // A stream that ended already wrote the row for the session. Closing
            // it again prints the record but writes nothing, so the history does
            // not say two sessions ended where one did.
            let ended = aerie_store::desktop::finish(pool, &session, &reason).await?;
            let wrote = ended.is_some();
            let session = match ended {
                Some(session) => session,
                None => aerie_store::desktop::get(pool, &session)
                    .await?
                    .ok_or_else(|| {
                        aerie_core::AerieError::NotFound(format!("a desktop session {session}"))
                    })?,
            };
            if wrote {
                append_audit(
                    pool,
                    Some(&actor.id),
                    None,
                    "desktop.closed",
                    &json!({
                        "session": &session.id,
                        "machine": &session.machine_id,
                        "reason": &reason,
                    }),
                )
                .await?;
            }
            println!("{} {}", session.id, session.machine_id);
            tracing::info!(session = %session.id, machine = %session.machine_id, "desktop closed");
            Ok(())
        }
        DesktopAction::List { json: json_rows } => desktop_list(pool, json_rows).await,
        DesktopAction::Ticket { session } => {
            // The account spends for the ticket, so the ticket names it. The
            // token prints once and never reaches the audit chain.
            let ticket = aerie_store::desktop::issue_ticket(
                pool,
                &session,
                &actor.username,
                aerie_store::desktop::TICKET_LIFETIME_SECS,
            )
            .await?;
            append_audit(
                pool,
                Some(&actor.id),
                None,
                "desktop.ticket_issued",
                &json!({
                    "ticket": &ticket.id,
                    "session": &session,
                    "account": &actor.username,
                    "expires_at": ticket.expires_at,
                }),
            )
            .await?;
            eprintln!("This token prints once. The hub keeps no copy of it.");
            println!("{}", ticket.token);
            tracing::info!(ticket = %ticket.id, session = %session, "desktop ticket issued");
            Ok(())
        }
    }
}

async fn desktop_list(pool: &sqlx::AnyPool, json_rows: bool) -> Result<()> {
    let sessions = aerie_store::desktop::recent(pool, 20).await?;
    for session in sessions {
        if json_rows {
            println!(
                "{}",
                json!({
                    "id": session.id,
                    "machine": session.machine_id,
                    "image": session.image,
                    "display": session.display,
                    "viewer": session.viewer,
                    "input": session.input,
                    "started_at": session.started_at,
                    "ended_at": session.ended_at,
                    "ended_reason": session.ended_reason,
                })
            );
        } else {
            let mode = if session.input { "input" } else { "view-only" };
            let ended = session
                .ended_at
                .map_or_else(|| "-".to_owned(), |at| at.to_string());
            println!(
                "{}\t{}\t{}\t{}\t{}\t{}/{}",
                session.id,
                session.machine_id,
                session.display,
                session.viewer,
                mode,
                session.started_at,
                ended
            );
        }
    }
    Ok(())
}

/// Runs a machine capability command and writes an audit row for each change.
async fn run_machine_capability(
    pool: &sqlx::AnyPool,
    actor: &str,
    action: MachineCapabilityAction,
) -> Result<()> {
    use aerie_store::capabilities;
    match action {
        MachineCapabilityAction::Grant { id, name } => {
            let id = aerie_core::MachineId::parse(&id)?.to_string();
            capabilities::grant(pool, &id, &name).await?;
            append_audit(
                pool,
                Some(actor),
                Some(&id),
                "machine.capability_granted",
                &json!({"machine_id": id, "capability": name}),
            )
            .await?;
            eprintln!("warning: granting {name} widens what machine {id} may do");
            Ok(())
        }
        MachineCapabilityAction::Revoke { id, name } => {
            let id = aerie_core::MachineId::parse(&id)?.to_string();
            let removed = capabilities::revoke(pool, &id, &name).await?;
            append_audit(
                pool,
                Some(actor),
                Some(&id),
                "machine.capability_revoked",
                &json!({"machine_id": id, "capability": name, "removed": removed}),
            )
            .await?;
            eprintln!("warning: revoking {name} narrows what machine {id} may do");
            Ok(())
        }
        MachineCapabilityAction::List { id } => {
            let id = aerie_core::MachineId::parse(&id)?.to_string();
            for name in capabilities::list(pool, &id).await? {
                println!("{name}");
            }
            Ok(())
        }
    }
}

/// Runs a project action.
/// Returns the number of criteria a project holds, or the store error.
async fn criteria_count(pool: &sqlx::AnyPool, project: &str) -> Result<usize> {
    Ok(aerie_store::criteria::list_criteria(pool, project)
        .await?
        .len())
}

/// Returns the UTC day a timestamp falls in, as `YYYY-MM-DD`.
pub(crate) fn utc_day(now: i64) -> String {
    let seconds = now.rem_euclid(24 * 60 * 60);
    let days = (now - seconds) / (24 * 60 * 60);
    // 1970-01-01 is day 0, and the civil-from-days conversion is the inverse of the
    // one the scheduler already uses for dates.
    civil_from_days(days)
}

/// Converts days since 1970-01-01 into `YYYY-MM-DD`.
fn civil_from_days(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}-{month:02}-{day:02}")
}

async fn run_project(pool: &sqlx::AnyPool, action: ProjectAction) -> Result<()> {
    match action {
        ProjectAction::Add { name } => {
            let project = aerie_store::projects::create(pool, &name).await?;
            append_audit(
                pool,
                local_actor(),
                None,
                "project.created",
                &json!({"project": project.name, "project_id": project.id}),
            )
            .await?;
            println!("{}\t{}", project.name, project.id);
            Ok(())
        }
        ProjectAction::List => project_list(pool).await,
        ProjectAction::Set {
            name,
            repository,
            calls_per_day,
            tokens_per_day,
            categories,
        } => {
            project_set(
                pool,
                name,
                repository,
                calls_per_day,
                tokens_per_day,
                categories,
            )
            .await
        }
        ProjectAction::Fit { action } => project_fit(pool, action).await,
        ProjectAction::Account { action } => project_account(pool, action).await,
        ProjectAction::Show { name } => project_show(pool, &name).await,
        ProjectAction::Share { name, team } => {
            let project = aerie_store::projects::get(pool, &name).await?;
            let team_id = aerie_store::teams::resolve(pool, &team).await?;
            aerie_store::teams::share_project(pool, &project.id, &team_id).await?;
            append_audit(
                pool,
                local_actor(),
                None,
                "project.shared",
                &json!({"project": project.name, "project_id": project.id, "team_id": team_id}),
            )
            .await?;
            println!("{}\t{}\t{team}", project.name, project.id);
            Ok(())
        }
        ProjectAction::Visibility { name, level } => {
            let project = aerie_store::projects::get(pool, &name).await?;
            let visibility = match level.trim().to_ascii_lowercase().as_str() {
                "team" => aerie_store::teams::Visibility::Team,
                "private" => aerie_store::teams::Visibility::Private,
                other => {
                    return Err(AerieError::Invalid(format!(
                        "{other:?} is not a visibility level; use team or private"
                    )));
                }
            };
            aerie_store::teams::set_project_visibility(pool, &project.id, visibility).await?;
            append_audit(
                pool,
                local_actor(),
                None,
                "project.visibility",
                &json!({
                    "project": project.name,
                    "project_id": project.id,
                    "visibility": visibility.as_str(),
                }),
            )
            .await?;
            println!("{}	{}", project.name, visibility.as_str());
            Ok(())
        }
        ProjectAction::Bind {
            key,
            project,
            clear,
        } => project_bind(pool, key, project, clear).await,
    }
}

async fn project_list(pool: &sqlx::AnyPool) -> Result<()> {
    let day = utc_day(aerie_core::now_unix());
    for project in aerie_store::projects::list(pool).await? {
        let spend = aerie_store::projects::spend_on(pool, &project.id, &day).await?;
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}/{}",
            project.name,
            project.id,
            project.repository.as_deref().unwrap_or("-"),
            project
                .daily_call_budget
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_owned()),
            project
                .daily_token_budget
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_owned()),
            spend.calls,
            spend.tokens
        );
    }
    Ok(())
}

async fn project_set(
    pool: &sqlx::AnyPool,
    name: String,
    repository: Option<String>,
    calls_per_day: Option<i64>,
    tokens_per_day: Option<i64>,
    categories: Vec<String>,
) -> Result<()> {
    if repository.is_none()
        && calls_per_day.is_none()
        && tokens_per_day.is_none()
        && categories.is_empty()
    {
        return Err(AerieError::Invalid(
            "give --repository, --calls-per-day, --tokens-per-day, or --category; a field \
                 left out is cleared"
                .to_owned(),
        ));
    }
    aerie_store::projects::set_scope(
        pool,
        &name,
        repository.as_deref(),
        calls_per_day,
        tokens_per_day,
    )
    .await?;
    let project = aerie_store::projects::set_categories(pool, &name, &categories).await?;
    append_audit(
        pool,
        local_actor(),
        None,
        "project.scoped",
        &json!({
            "project": project.name,
            "project_id": project.id,
            "repository": project.repository,
            "daily_call_budget": project.daily_call_budget,
            "daily_token_budget": project.daily_token_budget,
        }),
    )
    .await?;
    println!(
        "{}\t{}\t{}\t{}\t{}",
        project.name,
        project.repository.as_deref().unwrap_or("-"),
        project
            .daily_call_budget
            .map(|value| value.to_string())
            .unwrap_or_else(|| "-".to_owned()),
        project
            .daily_token_budget
            .map(|value| value.to_string())
            .unwrap_or_else(|| "-".to_owned()),
        criteria_count(pool, &project.name).await.unwrap_or(0)
    );
    Ok(())
}

async fn project_fit(pool: &sqlx::AnyPool, action: ProjectFitAction) -> Result<()> {
    match action {
        ProjectFitAction::Check { project, category } => {
            let fit = aerie_store::project_fit::evaluate(pool, &project, &category).await?;
            println!(
                "{}\t{}\t{}",
                if fit.clear { "clear" } else { "mismatch" },
                project,
                fit.reason
            );
            for alternative in fit.alternatives {
                println!("switch\t{alternative}");
            }
            Ok(())
        }
        ProjectFitAction::Allow {
            project,
            category,
            reason,
        } => {
            aerie_store::project_fit::remember(
                pool,
                &project,
                &category,
                aerie_store::project_fit::Preference::Allow,
                &reason,
                local_actor(),
            )
            .await?;
            println!("{category} is allowed in {project}");
            Ok(())
        }
        ProjectFitAction::Deny {
            project,
            category,
            reason,
        } => {
            aerie_store::project_fit::remember(
                pool,
                &project,
                &category,
                aerie_store::project_fit::Preference::Deny,
                &reason,
                local_actor(),
            )
            .await?;
            println!("{category} is denied in {project}");
            Ok(())
        }
        ProjectFitAction::Forget { project, category } => {
            project_fit_forget(pool, &project, &category).await
        }
        ProjectFitAction::Preferences => project_fit_preferences(pool).await,
        ProjectFitAction::Decisions { project } => {
            project_fit_decisions(pool, project.as_deref()).await
        }
    }
}
async fn project_fit_forget(pool: &sqlx::AnyPool, project: &str, category: &str) -> Result<()> {
    if aerie_store::project_fit::forget(pool, project, category).await? {
        println!("the answer for {category} in {project} is forgotten");
    } else {
        println!("no answer was stored for {category} in {project}");
    }
    Ok(())
}

async fn project_fit_preferences(pool: &sqlx::AnyPool) -> Result<()> {
    let answers = aerie_store::project_fit::preferences(pool).await?;
    if answers.is_empty() {
        println!("no answer is stored");
    }
    for (project, category, preference) in answers {
        println!("{project}\t{category}\t{}", preference.as_str());
    }
    Ok(())
}

async fn project_fit_decisions(pool: &sqlx::AnyPool, project: Option<&str>) -> Result<()> {
    let decisions = aerie_store::project_fit::decisions(pool, project).await?;
    if decisions.is_empty() {
        println!("no decision is recorded");
    }
    for decision in decisions {
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}",
            decision.decided_at,
            decision.project,
            decision.category,
            decision.signal.as_str(),
            decision.verdict,
            decision.action
        );
    }
    Ok(())
}

async fn project_account(pool: &sqlx::AnyPool, action: ProjectAccountAction) -> Result<()> {
    match action {
        ProjectAccountAction::Add {
            project,
            kind,
            account,
            label,
            secret_ref,
        } => {
            let kind = account_kind(&kind)?;
            let row = aerie_store::accounts::add(
                pool,
                &project,
                kind,
                &account,
                &label,
                &secret_ref,
                local_actor(),
            )
            .await?;
            append_audit(
                pool,
                local_actor(),
                None,
                "project.account.added",
                &json!({
                    "project": row.project,
                    "kind": row.kind.as_str(),
                    "account": row.account,
                    "label": row.label,
                }),
            )
            .await?;
            println!(
                "{}\t{}\t{}\t{}",
                row.project,
                row.kind.as_str(),
                row.account,
                row.label
            );
            Ok(())
        }
        ProjectAccountAction::List { project } => {
            let rows = aerie_store::accounts::list(pool, project.as_deref()).await?;
            if rows.is_empty() {
                println!("no account is mapped");
            }
            for row in rows {
                println!(
                    "{}\t{}\t{}\t{}",
                    row.project,
                    row.kind.as_str(),
                    row.account,
                    row.label
                );
            }
            Ok(())
        }
        ProjectAccountAction::Remove {
            project,
            kind,
            account,
        } => {
            let kind = account_kind(&kind)?;
            if aerie_store::accounts::remove(pool, &project, kind, &account).await? {
                append_audit(
                    pool,
                    local_actor(),
                    None,
                    "project.account.removed",
                    &json!({
                        "project": project,
                        "kind": kind.as_str(),
                        "account": account,
                    }),
                )
                .await?;
                println!(
                    "{} no longer maps the {} account {account}",
                    project,
                    kind.as_str()
                );
            } else {
                println!(
                    "{} does not map the {} account {account}",
                    project,
                    kind.as_str()
                );
            }
            Ok(())
        }
    }
}

/// Parses an account kind, or says what the set holds.
fn account_kind(text: &str) -> Result<aerie_store::accounts::Kind> {
    aerie_store::accounts::Kind::parse(text).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{text:?} is not an account kind; use mail or calendar"
        ))
    })
}

/// Parses repeated `kind:account` scope entries.
fn parse_account_scopes(values: &[String]) -> Result<Vec<(aerie_store::accounts::Kind, String)>> {
    let mut parsed = Vec::new();
    for value in values {
        let Some((kind, account)) = value.split_once(':') else {
            return Err(AerieError::Invalid(format!(
                "{value:?} is not kind:account; use mail:name@example.test or \
                 calendar:name@example.test"
            )));
        };
        let kind = account_kind(kind)?;
        let account = account.trim();
        if account.is_empty() {
            return Err(AerieError::Invalid(
                "an account scope entry needs an account name after the colon".to_owned(),
            ));
        }
        if !parsed.iter().any(
            |(has_kind, has_account): &(aerie_store::accounts::Kind, String)| {
                *has_kind == kind && has_account == account
            },
        ) {
            parsed.push((kind, account.to_owned()));
        }
    }
    Ok(parsed)
}

/// Formats account scope keys as `<kind>:<account>` for printing and audit.
fn account_scope_labels(accounts: &[(aerie_store::accounts::Kind, String)]) -> Vec<String> {
    accounts
        .iter()
        .map(|(kind, account)| format!("{}:{account}", kind.as_str()))
        .collect()
}

async fn project_show(pool: &sqlx::AnyPool, name: &str) -> Result<()> {
    let project = aerie_store::projects::get(pool, name).await?;
    let day = utc_day(aerie_core::now_unix());
    let spend = aerie_store::projects::spend_on(pool, &project.id, &day).await?;
    let criteria = criteria_count(pool, &project.name).await.unwrap_or(0);
    println!("name\t{}", project.name);
    println!("id\t{}", project.id);
    println!(
        "repository\t{}",
        project.repository.as_deref().unwrap_or("-")
    );
    println!(
        "calls today\t{} of {}",
        spend.calls,
        project
            .daily_call_budget
            .map(|value| value.to_string())
            .unwrap_or_else(|| "no cap".to_owned())
    );
    println!(
        "tokens today\t{} of {}",
        spend.tokens,
        project
            .daily_token_budget
            .map(|value| value.to_string())
            .unwrap_or_else(|| "no cap".to_owned())
    );
    println!("criteria\t{criteria}");
    Ok(())
}

async fn project_bind(
    pool: &sqlx::AnyPool,
    key: String,
    project: Option<String>,
    clear: bool,
) -> Result<()> {
    if clear && project.is_some() {
        return Err(AerieError::Invalid(
            "give --project to bind or --clear to unbind, not both".to_owned(),
        ));
    }
    if !clear && project.is_none() {
        return Err(AerieError::Invalid(
            "give --project to bind or --clear to unbind".to_owned(),
        ));
    }
    let bound = if clear { None } else { project.as_deref() };
    aerie_store::projects::bind_key(pool, &key, bound).await?;
    append_audit(
        pool,
        local_actor(),
        None,
        "project.bound",
        &json!({"key_id": key, "project": bound}),
    )
    .await?;
    println!("{key} is bound to {}", bound.unwrap_or("no project"));
    Ok(())
}

/// Runs one context action.
///
/// The messages come from a file and never from an argument, so a conversation is not in the
/// process list. Each line is `role: content`; a line without a colon is refused rather than
/// guessed at, because a mis-parsed role changes what the meter measures.
async fn run_context(pool: &sqlx::AnyPool, action: ContextAction) -> Result<()> {
    use aerie_store::context::{self, Decision};
    match action {
        ContextAction::Usage { file, window } => {
            let turns = read_turns(&file)?;
            let used = context::tokens(&turns);
            let advice = context::advice(used, window);
            if window > 0 {
                println!(
                    "{}\t{}\t{}\t{}",
                    used,
                    window,
                    used.saturating_mul(100).saturating_div(window),
                    advice.as_str()
                );
            } else {
                println!("{}\t-\t-\t{}", used, advice.as_str());
            }
            Ok(())
        }
        ContextAction::Compact {
            file,
            budget,
            focus,
            conversation,
            decision,
        } => {
            if budget < 0 {
                return Err(AerieError::Invalid(
                    "a compaction budget is not negative".to_owned(),
                ));
            }
            let turns = read_turns(&file)?;
            let compaction = context::compact(&turns, budget, focus.as_deref());
            println!(
                "{}\t{}\t{}\t{}",
                compaction.tokens_before,
                compaction.tokens_after,
                compaction.dropped,
                compaction.kept.len()
            );
            for turn in &compaction.kept {
                println!("{}\t{}", turn.role, turn.content);
            }
            if let Some(conversation) = conversation {
                let decision = Decision::parse(&decision).ok_or_else(|| {
                    AerieError::Invalid(format!(
                        "{decision:?} is not a decision; use suggested, forced, or manual"
                    ))
                })?;
                let id = context::record(pool, &conversation, decision, &compaction).await?;
                eprintln!("recorded\t{id}\t{conversation}");
            }
            Ok(())
        }
        ContextAction::History {
            conversation,
            limit,
        } => {
            let rows = context::history(pool, &conversation, limit).await?;
            if rows.is_empty() {
                println!("no compaction is recorded for {conversation}");
            }
            for row in rows {
                println!(
                    "{}\t{}\t{}\t{}\t{}",
                    row.created_at,
                    row.decision,
                    row.tokens_before,
                    row.tokens_after,
                    row.focus_hint.as_deref().unwrap_or("-")
                );
            }
            Ok(())
        }
    }
}

/// Runs one message-queue action.
/// Runs one deferred-queue action.
async fn run_deferred(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    action: DeferredAction,
) -> Result<()> {
    match action {
        DeferredAction::Add {
            kind,
            prompt,
            deadline,
            by_time,
            ceiling_micros,
        } => {
            let task = aerie_store::deferred::enqueue(
                pool,
                &aerie_store::deferred::New {
                    kind: &kind,
                    prompt: &prompt,
                    deadline_class: &deadline,
                    by_time,
                    cost_ceiling_micros: ceiling_micros,
                },
            )
            .await?;
            append_audit(
                pool,
                None,
                None,
                "deferred.queued",
                &json!({"task": task.id, "kind": task.kind, "deadline": task.deadline_class}),
            )
            .await?;
            println!("{}\t{}\t{}", task.id, task.kind, task.state);
            Ok(())
        }
        DeferredAction::List { state } => {
            let tasks = aerie_store::deferred::list(pool, state.as_deref()).await?;
            if tasks.is_empty() {
                println!("the deferred queue is empty");
            }
            for task in tasks {
                println!(
                    "{}\t{}\t{}\t{}\t{} micros",
                    task.id, task.kind, task.state, task.deadline_class, task.cost_micros
                );
            }
            Ok(())
        }
        DeferredAction::Run => deferred_run(data_dir, pool).await,
        DeferredAction::Cancel { id } => {
            if aerie_store::deferred::cancel(pool, &id).await? {
                println!("the task {id} is cancelled");
            } else {
                println!("the task {id} was not queued");
            }
            Ok(())
        }
        DeferredAction::Promote { id } => {
            if aerie_store::deferred::promote(pool, &id).await? {
                println!("the task {id} is promoted; run it interactively");
            } else {
                println!("the task {id} was not queued");
            }
            Ok(())
        }
        DeferredAction::Remove { id } => {
            if aerie_store::deferred::remove(pool, &id).await? {
                println!("the task {id} is removed");
            } else {
                println!("no task {id}");
            }
            Ok(())
        }
        DeferredAction::Window => deferred_window_show(pool).await,
        DeferredAction::WindowSet { window, timezone } => {
            deferred_window_set(pool, &window, &timezone).await
        }
        DeferredAction::WindowClear => deferred_window_clear(pool).await,
    }
}

/// Prints the configured paid-work window, or `none`.
async fn deferred_window_show(pool: &sqlx::AnyPool) -> Result<()> {
    match aerie_store::settings::deferred_window(pool).await? {
        Some(window) => println!("{}", window.label()),
        None => println!("none"),
    }
    Ok(())
}

/// Parses, stores, and audits a paid-work window.
async fn deferred_window_set(pool: &sqlx::AnyPool, window: &str, timezone: &str) -> Result<()> {
    let parsed = aerie_store::settings::DeferredWindow::parse(window, timezone)?;
    aerie_store::settings::set_deferred_window(pool, Some(&parsed)).await?;
    append_audit(
        pool,
        None,
        None,
        "deferred.window_changed",
        &json!({
            "window": parsed.label(),
            "start": parsed.start,
            "end": parsed.end,
            "timezone": parsed.timezone,
        }),
    )
    .await?;
    println!("{}", parsed.label());
    Ok(())
}

/// Clears and audits the paid-work window.
async fn deferred_window_clear(pool: &sqlx::AnyPool) -> Result<()> {
    aerie_store::settings::set_deferred_window(pool, None).await?;
    append_audit(
        pool,
        None,
        None,
        "deferred.window_changed",
        &json!({"window": "none"}),
    )
    .await?;
    println!("cleared");
    Ok(())
}

async fn deferred_run(data_dir: &std::path::Path, pool: &sqlx::AnyPool) -> Result<()> {
    match crate::deferred::run_once(pool, data_dir).await? {
        Some(task) => {
            println!("{}\t{}\t{}", task.id, task.kind, task.state);
            Ok(())
        }
        None => {
            println!("nothing ran; the queue is empty or no cheap route is available");
            Ok(())
        }
    }
}

/// Runs one subtask action.
async fn run_subtask(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    action: SubtaskAction,
) -> Result<()> {
    match action {
        SubtaskAction::Run {
            kind,
            input,
            input_file,
            conversation,
            parent,
            budget_micros,
            schema,
            schema_file,
        } => {
            let output_schema = match schema_file {
                Some(path) => std::fs::read_to_string(&path)
                    .map_err(|e| AerieError::Invalid(format!("read {}: {e}", path.display())))?,
                None => schema,
            };
            let input = match input_file {
                Some(path) => std::fs::read_to_string(&path)
                    .map_err(|e| AerieError::Invalid(format!("read {}: {e}", path.display())))?,
                None => input,
            };
            let task = crate::subtask::run(
                pool,
                data_dir,
                &aerie_store::subtasks::New {
                    kind: &kind,
                    input: &input,
                    parent_conversation: conversation.as_deref(),
                    parent_subtask: parent.as_deref(),
                    // The command line has no conversation model to name, so the runner fails a
                    // schema mismatch rather than escalating. A turn carries one.
                    parent_model: None,
                    budget_micros,
                    output_schema: (!output_schema.trim().is_empty())
                        .then_some(output_schema.as_str()),
                },
            )
            .await?;
            match task.status.as_str() {
                "done" => {
                    println!("{}", task.output);
                    eprintln!(
                        "{} · {} · {} tokens · {} micros",
                        task.provider, task.model, task.tokens, task.cost_micros
                    );
                    Ok(())
                }
                _ => {
                    eprintln!("{}", task.error);
                    Err(AerieError::PolicyDenied(format!(
                        "the subtask {} did not finish",
                        task.id
                    )))
                }
            }
        }
        SubtaskAction::List { conversation } => {
            let tasks = aerie_store::subtasks::list(pool, &conversation).await?;
            if tasks.is_empty() {
                println!("no subtask belongs to {conversation}");
            }
            for task in tasks {
                println!(
                    "{}\t{}\t{}\tdepth {}\t{} micros",
                    task.id, task.kind, task.status, task.depth, task.cost_micros
                );
            }
            Ok(())
        }
        SubtaskAction::Delegation => {
            let on = aerie_store::settings::subtask_delegation(pool)
                .await
                .unwrap_or(true);
            println!("{}", if on { "on" } else { "off" });
            Ok(())
        }
        SubtaskAction::DelegationOn => {
            aerie_store::settings::set_subtask_delegation(pool, true).await?;
            println!("delegation is on");
            Ok(())
        }
        SubtaskAction::DelegationOff => {
            aerie_store::settings::set_subtask_delegation(pool, false).await?;
            println!("delegation is off");
            Ok(())
        }
        SubtaskAction::Show { id } => {
            let task = aerie_store::subtasks::get(pool, &id).await?;
            println!("id\t{}", task.id);
            println!("kind\t{}", task.kind);
            println!("status\t{}", task.status);
            println!("depth\t{}", task.depth);
            println!("provider\t{}", task.provider);
            println!("model\t{}", task.model);
            println!("tokens\t{}", task.tokens);
            println!("cost\t{} micros", task.cost_micros);
            if !task.output.is_empty() {
                println!("output\t{}", task.output);
            }
            if !task.error.is_empty() {
                println!("error\t{}", task.error);
            }
            Ok(())
        }
    }
}

/// Runs one memory action.
async fn run_memory(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    action: MemoryAction,
    actor: &str,
) -> Result<()> {
    match action {
        MemoryAction::Embed { limit } => {
            let written = crate::memory_index::embed_pending(pool, data_dir, limit).await?;
            println!("embedded {written} entries");
            Ok(())
        }
        MemoryAction::Reembed { limit } => {
            let (cleared, written) = crate::memory_index::reembed(pool, data_dir, limit).await?;
            println!("cleared {cleared} embeddings and rewrote {written}");
            Ok(())
        }
        MemoryAction::Search {
            query,
            limit,
            kind,
            scope,
            scope_key,
        } => {
            let filter = aerie_store::memory::Filter {
                kind: kind.as_deref(),
                scope: scope.as_deref(),
                scope_key: scope_key.as_deref(),
                limit,
                ..aerie_store::memory::Filter::default()
            };
            let results = crate::memory_index::search(pool, data_dir, &query, &filter).await?;
            if results.is_empty() {
                println!("no memory entry is close to {query:?}");
            }
            for (entry, score) in results {
                println!("{score:.3}\t{}\t{}\t{}", entry.kind, entry.id, entry.text);
            }
            Ok(())
        }
        MemoryAction::Semantic => {
            let on = aerie_store::settings::memory_semantic(pool).await?;
            println!("{}", if on { "on" } else { "off" });
            Ok(())
        }
        MemoryAction::SemanticOn => {
            aerie_store::settings::set_memory_semantic(pool, true).await?;
            println!("semantic memory is on");
            Ok(())
        }
        MemoryAction::SemanticOff => {
            aerie_store::settings::set_memory_semantic(pool, false).await?;
            println!("semantic memory is off");
            Ok(())
        }
        MemoryAction::Publish {
            entry,
            scope_key,
            unshare,
        } => {
            let shared =
                aerie_store::memory::set_shared(pool, &entry, &scope_key, !unshare).await?;
            append_audit(
                pool,
                Some(actor),
                None,
                "memory.published",
                &json!({"entry": entry, "scope_key": scope_key, "shared": !unshare}),
            )
            .await?;
            println!(
                "{entry}\t{}",
                if shared {
                    if unshare { "unshared" } else { "shared" }
                } else {
                    "no change"
                }
            );
            Ok(())
        }
        MemoryAction::Sync {
            peer,
            scope,
            scope_key,
        } => {
            let entries = aerie_store::memory::shared(pool, &scope, &scope_key, 500).await?;
            let body = json!({
                "kind": "memory.share",
                "scope": scope,
                "scope_key": scope_key,
                "entries": entries.iter().map(|entry| json!({
                    "id": entry.id,
                    "text": entry.text,
                    "kind": entry.kind,
                    "source": entry.source,
                    "author": entry.author,
                    "confidence": entry.confidence,
                    "expires_at": entry.expires_at,
                })).collect::<Vec<_>>(),
            })
            .to_string();
            let master = open_master_key(data_dir)?;
            let answer = crate::federation::send(pool, &master, &peer, &body).await?;
            append_audit(
                pool,
                Some(actor),
                None,
                "memory.synced",
                &json!({
                    "peer": peer,
                    "scope": scope,
                    "scope_key": scope_key,
                    "entries": entries.len(),
                    "answer": answer.body,
                }),
            )
            .await?;
            println!("{} entries\t{}", entries.len(), answer.body);
            Ok(())
        }
    }
}

/// Queues one message for a conversation and reports how many now wait.
async fn run_message_send(
    pool: &sqlx::AnyPool,
    conversation: String,
    stdin: bool,
    body: Option<String>,
    user_id: &str,
) -> Result<()> {
    use aerie_store::message_queue;
    let body = match (stdin, body) {
        (true, _) => {
            use std::io::Read as _;
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .map_err(|e| AerieError::Invalid(format!("read standard input: {e}")))?;
            text
        }
        (false, Some(body)) => body,
        (false, None) => {
            return Err(AerieError::Invalid(
                "give --stdin or --body; a message from neither is empty".to_owned(),
            ));
        }
    };
    let id = message_queue::enqueue(pool, &conversation, user_id, &body).await?;
    let waiting = message_queue::waiting(pool, &conversation).await?;
    append_audit(
        pool,
        Some(user_id),
        None,
        "message.queued",
        &json!({"conversation": conversation, "message": id, "waiting": waiting}),
    )
    .await?;
    println!("{id}\twaiting={waiting}");
    Ok(())
}

async fn run_message(pool: &sqlx::AnyPool, action: MessageAction, user_id: &str) -> Result<()> {
    use aerie_store::message_queue;
    match action {
        MessageAction::Send {
            conversation,
            stdin,
            body,
        } => run_message_send(pool, conversation, stdin, body, user_id).await,
        MessageAction::List { conversation, all } => {
            let rows = if all {
                message_queue::all(pool, &conversation, 200).await?
            } else {
                message_queue::open(pool, &conversation).await?
            };
            if rows.is_empty() {
                println!("no message is waiting for {conversation}");
            }
            for row in rows {
                println!(
                    "{}\t{}\t{}\t{}",
                    row.id,
                    row.state.as_str(),
                    row.created_at,
                    row.body.replace('\n', " ")
                );
            }
            Ok(())
        }
        MessageAction::Steer { conversation, id } => {
            message_queue::steer(pool, &conversation, &id).await?;
            append_audit(
                pool,
                Some(user_id),
                None,
                "message.steered",
                &json!({"conversation": conversation, "message": id}),
            )
            .await?;
            println!("{id}\tsteering");
            Ok(())
        }
        MessageAction::Cancel { conversation, id } => {
            message_queue::cancel(pool, &conversation, &id).await?;
            append_audit(
                pool,
                Some(user_id),
                None,
                "message.cancelled",
                &json!({"conversation": conversation, "message": id}),
            )
            .await?;
            println!("{id}\tcancelled");
            Ok(())
        }
        MessageAction::Next { conversation } => {
            match message_queue::take_next(pool, &conversation).await? {
                Some(row) => {
                    println!("{}\t{}\t{}", row.id, row.user_id, row.body);
                    Ok(())
                }
                None => {
                    println!("no message is waiting for {conversation}");
                    Ok(())
                }
            }
        }
        MessageAction::Grant {
            from_squad,
            to_squad,
        } => {
            let grant =
                aerie_store::mailbox_grants::create(pool, &from_squad, &to_squad, user_id).await?;
            println!(
                "{}\t{} -> {}\t{}",
                grant.id, grant.from_squad_name, grant.to_squad_name, grant.state
            );
            Ok(())
        }
        MessageAction::Revoke {
            from_squad,
            to_squad,
        } => {
            let grant =
                aerie_store::mailbox_grants::revoke(pool, &from_squad, &to_squad, user_id).await?;
            println!(
                "{}\t{} -> {}\t{}",
                grant.id, grant.from_squad_name, grant.to_squad_name, grant.state
            );
            Ok(())
        }
        MessageAction::Grants { squad } => {
            let grants = aerie_store::mailbox_grants::list(pool, squad.as_deref()).await?;
            if grants.is_empty() {
                println!("no squad message grants");
            }
            for grant in grants {
                println!(
                    "{}\t{}\t{} -> {}\tby {}\tcreated {}",
                    grant.id,
                    grant.state,
                    grant.from_squad_name,
                    grant.to_squad_name,
                    grant.created_by,
                    grant.created_at
                );
            }
            Ok(())
        }
    }
}

/// Reads a message file: one message per line, as `role: content`.
///
/// A blank line is skipped, and a line with no colon is refused. The file is read as UTF-8 and a
/// line that is not is an error rather than a replacement character, because a lost byte changes
/// the token estimate silently.
fn read_turns(path: &str) -> Result<Vec<aerie_store::context::Turn>> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| AerieError::Invalid(format!("read {path}: {e}")))?;
    let mut turns = Vec::new();
    for (number, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let Some((role, content)) = line.split_once(':') else {
            return Err(AerieError::Invalid(format!(
                "{}:{}: a message is `role: content`",
                path,
                number + 1
            )));
        };
        let role = role.trim();
        if !matches!(role, "system" | "user" | "assistant") {
            return Err(AerieError::Invalid(format!(
                "{}:{}: {role:?} is not a role; use system, user, or assistant",
                path,
                number + 1
            )));
        }
        turns.push(aerie_store::context::Turn::new(role, content.trim_start()));
    }
    Ok(turns)
}

async fn run_api_key(pool: &sqlx::AnyPool, action: ApiKeyAction, actor: &str) -> Result<()> {
    match action {
        ApiKeyAction::New { label, admin, user } => {
            // A key spends for an account, so the account is the one that is named. `--user` names
            // another account; with no `--user` the account is the one this command acts as, which
            // is the owner by default. Reading the owner here instead made `--as rev apikey new`
            // issue a key for the *owner* while the audit row said rev, which is a key that spends
            // for somebody other than the account the operator named.
            let user_id = match user {
                None => actor.to_owned(),
                Some(name) => {
                    let account = aerie_store::users::get(pool, &name)
                        .await?
                        .ok_or_else(|| AerieError::NotFound(format!("an account named {name}")))?;
                    if account.disabled {
                        return Err(AerieError::Invalid(format!(
                            "the account {name} is disabled, so a key would spend for nobody"
                        )));
                    }
                    account.id
                }
            };
            let issued = aerie_store::api_keys::issue_with(pool, &user_id, &label, admin).await?;
            eprintln!("This token prints once. The hub keeps no copy of it.");
            println!("{}", issued.token);
            tracing::info!(key_id = %issued.id, hint = %issued.hint, "API key issued");
            Ok(())
        }
        ApiKeyAction::List => {
            for key in aerie_store::api_keys::list(pool).await? {
                let state = match key.revoked_at {
                    Some(_) => "revoked",
                    None => "active",
                };
                let owner = key.owner.as_deref().unwrap_or("-");
                println!("{}\t{}\t{}\t{state}\t{owner}", key.id, key.label, key.hint);
            }
            Ok(())
        }
        ApiKeyAction::Scope { id, model, machine } => {
            aerie_store::api_keys::set_scopes(pool, &id, &model, &machine).await?;
            append_audit(
                pool,
                local_actor(),
                None,
                "api_key.scoped",
                &json!({"key_id": id, "models": model, "machines": machine}),
            )
            .await?;
            println!(
                "{id}: {} model(s), {} machine(s)",
                model.len(),
                machine.len()
            );
            Ok(())
        }
        ApiKeyAction::Revoke { id } => {
            aerie_store::api_keys::revoke(pool, &id).await?;
            tracing::info!(key_id = %id, "API key revoked");
            Ok(())
        }
    }
}

/// Runs one verified artefact command.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when an input file cannot be read,
/// [`AerieError::Integrity`] when the signature does not verify,
/// [`AerieError::NotFound`] when a forget names no record, and
/// [`AerieError::Storage`] when the store fails.
/// Runs the policy commands.
///
/// Every action here reads and reports. A what-if run writes one audit row and
/// nothing else, so an operator can test a bundle against real history before
/// putting it anywhere near the fleet.
async fn run_policy(pool: &sqlx::AnyPool, action: PolicyAction) -> Result<()> {
    match action {
        PolicyAction::WhatIf {
            limit,
            policy,
            machine,
            json,
        } => {
            let proposed = match policy {
                Some(path) => {
                    let text = std::fs::read_to_string(&path)
                        .map_err(|e| AerieError::Config(format!("read {}: {e}", path.display())))?;
                    aerie_policy::bundle::PolicyBundle::from_json(&text)?
                }
                None => aerie_policy::bundle::PolicyBundle::from_json(DEFAULT_POLICY_BUNDLE)?,
            };
            let report = crate::whatif::replay(pool, limit, machine.as_deref(), &proposed).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report)
                        .map_err(|e| AerieError::Internal(format!("render the report: {e}")))?
                );
            } else {
                for line in crate::whatif::render(&report) {
                    println!("{line}");
                }
            }
            tracing::info!(
                considered = report.considered,
                changes = report.changes.len(),
                proposed = %report.proposed_sha256,
                "policy what-if replayed"
            );
            Ok(())
        }
    }
}

async fn run_artefact(pool: &sqlx::AnyPool, action: ArtefactAction) -> Result<()> {
    match action {
        ArtefactAction::Verify {
            path,
            signature,
            public_key,
        } => {
            let bytes = std::fs::read(&path)
                .map_err(|e| AerieError::Config(format!("read {}: {e}", path.display())))?;
            let signature_text = std::fs::read_to_string(&signature)
                .map_err(|e| AerieError::Config(format!("read {}: {e}", signature.display())))?;
            let key_text = std::fs::read_to_string(&public_key)
                .map_err(|e| AerieError::Config(format!("read {}: {e}", public_key.display())))?;
            // The signature covers the exact file bytes, so check it before
            // the record can claim that the file is good.
            aerie_installer::signature::verify_detached(&bytes, &signature_text, &key_text)?;
            let sha256 = aerie_core::hash::sha256_hex(&bytes);
            aerie_store::artefacts::record(
                pool,
                &path,
                &sha256,
                signature_text.trim(),
                key_text.trim(),
            )
            .await?;
            println!("{sha256}");
            tracing::info!(path = %path.display(), sha256 = %sha256, "artefact verified");
            Ok(())
        }
        ArtefactAction::List => {
            for record in aerie_store::artefacts::list(pool).await? {
                println!("{}\t{}\t{}", record.path, record.sha256, record.verified_at);
            }
            Ok(())
        }
        ArtefactAction::Forget { path } => {
            if !aerie_store::artefacts::forget(pool, &path).await? {
                return Err(AerieError::NotFound(format!("artefact {}", path.display())));
            }
            tracing::info!(path = %path.display(), "artefact record removed");
            Ok(())
        }
    }
}

/// Switches one standing rule on or off and records the change.
///
/// A rule is switched off rather than deleted, so the audit chain keeps naming the rule that made
/// an earlier refusal and a person can see who turned it back on.
async fn set_standing_rule_enabled(
    pool: &sqlx::AnyPool,
    actor: &str,
    name: &str,
    enabled: bool,
) -> Result<()> {
    let rule = aerie_store::rules::set_enabled(pool, name, enabled).await?;
    append_audit(
        pool,
        Some(actor),
        None,
        if rule.enabled {
            "rule.enabled"
        } else {
            "rule.disabled"
        },
        &json!({"name": rule.name}),
    )
    .await?;
    tracing::info!(name = %rule.name, enabled = rule.enabled, "rule changed");
    Ok(())
}

async fn run_standing_rule(
    pool: &sqlx::AnyPool,
    action: StandingRuleAction,
    actor: &str,
) -> Result<()> {
    match action {
        StandingRuleAction::Add {
            name,
            scope,
            scope_id,
            pattern,
            condition,
        } => {
            let rule = aerie_store::rules::add(
                pool,
                &aerie_store::rules::NewRule {
                    name: &name,
                    scope: &scope,
                    scope_id: scope_id.as_deref(),
                    pattern: &pattern,
                    condition: &condition,
                    owner: actor,
                },
            )
            .await?;
            append_audit(
                pool,
                Some(actor),
                None,
                "rule.added",
                &json!({
                    "name": rule.name,
                    "scope": rule.scope,
                    "scope_id": rule.scope_id,
                    "pattern": rule.pattern,
                    "condition": rule.condition,
                }),
            )
            .await?;
            println!("{}", rule.name);
            Ok(())
        }
        StandingRuleAction::List => {
            for rule in aerie_store::rules::list(pool).await? {
                let scope = match rule.scope_id.as_deref() {
                    Some(id) => format!("{}:{}", rule.scope, id),
                    None => rule.scope.clone(),
                };
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    rule.name,
                    scope,
                    rule.pattern,
                    if rule.condition.is_empty() {
                        "*"
                    } else {
                        &rule.condition
                    },
                    if rule.enabled { "on" } else { "off" },
                    rule.owner,
                    rule.created_at
                );
            }
            Ok(())
        }
        StandingRuleAction::Enable { name } => {
            set_standing_rule_enabled(pool, actor, &name, true).await
        }
        StandingRuleAction::Disable { name } => {
            set_standing_rule_enabled(pool, actor, &name, false).await
        }
        StandingRuleAction::Remove { name } => {
            if !aerie_store::rules::remove(pool, &name).await? {
                return Err(AerieError::NotFound(format!(
                    "no standing rule called {name:?}"
                )));
            }
            append_audit(
                pool,
                Some(actor),
                None,
                "rule.removed",
                &json!({"name": name}),
            )
            .await?;
            tracing::info!(name = %name, "rule removed");
            Ok(())
        }
    }
}

/// Runs one pack action, and writes the row it changed into the audit chain.
///
/// The three verbs stay three: `install` writes a proposal and prints the row id a person needs to
/// approve it, `approve` names the account doing it, and `enable` is refused by the store until the
/// row is approved. Nothing here reads a pack to decide anything.
async fn run_pack(pool: &sqlx::AnyPool, action: PackAction, actor: &str) -> Result<()> {
    match action {
        PackAction::List => {
            let rows = aerie_store::packs::list(pool).await?;
            for row in &rows {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    row.id,
                    row.pack_id,
                    row.version,
                    row.source,
                    row.state,
                    if row.enabled { "on" } else { "off" },
                    row.approved_by.as_deref().unwrap_or_default()
                );
            }
            let (_, pack) = crate::packs::built_in(crate::packs::GENERIC)?;
            let installed = rows.iter().any(|row| row.pack_id == pack.id);
            println!(
                "built-in\t{}\t{}\t\t{}\t{}",
                pack.id,
                pack.version,
                if installed {
                    "installed"
                } else {
                    "not installed"
                },
                pack.name
            );
            Ok(())
        }
        PackAction::Install {
            builtin,
            file,
            keys,
            sha256,
        } => {
            let row = match (builtin, file) {
                (Some(id), None) => crate::packs::install_built_in(pool, &id).await?,
                (None, Some(path)) => {
                    let text = std::fs::read_to_string(&path).map_err(|error| {
                        AerieError::Config(format!("read {}: {error}", path.display()))
                    })?;
                    let keyring = crate::packs::Keyring::new(&keys)?;
                    if keyring.is_empty() {
                        return Err(AerieError::Integrity(format!(
                            "the pack file {} is installed only through the key that signed it, \
                             and no --key was named; the key is the only thing that has to arrive \
                             by a channel you already trust",
                            path.display()
                        )));
                    }
                    crate::packs::install_file(pool, &text, &keyring, sha256.as_deref()).await?
                }
                _ => {
                    return Err(AerieError::Invalid(
                        "install takes exactly one of --built-in <id> or --file <path>".to_owned(),
                    ));
                }
            };
            append_audit(
                pool,
                Some(actor),
                None,
                "pack.installed",
                &json!({
                    "pack_id": &row.pack_id,
                    "version": &row.version,
                    "source": &row.source,
                    "sha256": &row.sha256,
                    "key_id": &row.key_id,
                    "state": &row.state,
                    "enabled": row.enabled,
                }),
            )
            .await?;
            println!("{}", row.id);
            eprintln!(
                "the pack {} {} is proposed and off; approve it with `aerie-hub pack approve {}`",
                row.pack_id, row.version, row.id
            );
            Ok(())
        }
        PackAction::Approve { id } => {
            let row = aerie_store::packs::approve(pool, &id, actor).await?;
            append_audit(
                pool,
                Some(actor),
                None,
                "pack.approved",
                &json!({"pack_id": &row.pack_id, "version": &row.version, "row": &row.id}),
            )
            .await?;
            println!("{}", crate::packs::sentence(&row));
            Ok(())
        }
        PackAction::Enable { id } => run_pack_enabled(pool, actor, &id, true).await,
        PackAction::Disable { id } => run_pack_enabled(pool, actor, &id, false).await,
        PackAction::Remove { id } => {
            if !aerie_store::packs::remove(pool, &id).await? {
                return Err(AerieError::NotFound(format!("the pack row {id}")));
            }
            append_audit(
                pool,
                Some(actor),
                None,
                "pack.removed",
                &json!({"row": &id}),
            )
            .await?;
            println!("{id}");
            Ok(())
        }
    }
}

/// Turns one approved pack on or off, and records the change.
async fn run_pack_enabled(
    pool: &sqlx::AnyPool,
    actor: &str,
    id: &str,
    enabled: bool,
) -> Result<()> {
    let row = aerie_store::packs::set_enabled(pool, id, enabled).await?;
    append_audit(
        pool,
        Some(actor),
        None,
        if row.enabled {
            "pack.enabled"
        } else {
            "pack.disabled"
        },
        &json!({"pack_id": &row.pack_id, "version": &row.version, "row": &row.id}),
    )
    .await?;
    println!("{}", crate::packs::sentence(&row));
    Ok(())
}

async fn run_key(data_dir: &std::path::Path, action: KeyAction, store: &Store) -> Result<()> {
    {
        match action {
            KeyAction::Status => key_status(data_dir, store.pool()).await,
            KeyAction::Recover { replace } => {
                let mut text = String::new();
                std::io::stdin()
                    .read_to_string(&mut text)
                    .map_err(|e| AerieError::Invalid(format!("read recovery key: {e}")))?;
                let text = text.trim().to_owned();
                let master = aerie_store::recovery::recover_master(store.pool(), &text).await?;
                write_master_key(data_dir, &master, replace)?;
                let path = data_dir.join("master.key");
                let chain =
                    aerie_store::bundles::applied_policy_bundle(store.pool(), "default").await;
                append_audit(
                    store.pool(),
                    local_actor(),
                    None,
                    "key.recovered",
                    &json!({"policy_bundle": chain.map(|b| b.version).unwrap_or_default()}),
                )
                .await?;
                tracing::info!(path = %path.display(), "master key restored from the recovery key");
                Ok(())
            }
            KeyAction::Challenge { purpose, ttl } => {
                let challenge =
                    aerie_store::passkey::issue_challenge(store.pool(), &purpose, ttl).await?;
                // The browser reads the challenge from standard output.
                println!("{challenge}");
                Ok(())
            }
            KeyAction::TpmEnrol { label } => tpm_enrol(data_dir, store.pool(), &label).await,
            KeyAction::TpmUnlock { replace } => tpm_unlock(data_dir, store.pool(), replace).await,
            KeyAction::KeystoreStore { entry } => {
                keystore_store(data_dir, store.pool(), &entry).await
            }
            KeyAction::KeystoreUnlock { replace } => {
                keystore_unlock(data_dir, store.pool(), replace).await
            }
            KeyAction::PasskeyEnrol { json } => passkey_enrol(data_dir, store.pool(), &json).await,
            KeyAction::PasskeyUnlock { json, challenge } => {
                passkey_unlock(data_dir, store.pool(), &json, &challenge).await
            }
        }
    }
}

/// Creates the master key when it is missing and enrols the recovery key.
///
/// The recovery key is printed once. It is the only way back if the master key
/// file is lost, so the owner must store it off the machine.
async fn enroll_master_key(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    actor: &str,
) -> Result<()> {
    let path = data_dir.join("master.key");
    let key = MasterKey::load_or_create(&path)?;
    if aerie_store::recovery::has_recovery(pool).await? {
        tracing::info!(path = %path.display(), "master key present; recovery key unchanged");
        return Ok(());
    }
    let recovery = RecoveryKey::generate();
    aerie_store::recovery::enrol_recovery(pool, key.expose(), &recovery).await?;
    append_audit(
        pool,
        Some(actor),
        None,
        "key.recovery_enrolled",
        &json!({"method": "recovery"}),
    )
    .await?;

    // Print to standard output, not to the log, so it is not kept in a log file.
    println!("----------------------------------------------------------------");
    println!("Recovery key. Write it down and store it off this machine.");
    println!("It is shown once. It is the only way back if master.key is lost.");
    println!();
    println!("  {}", recovery.display);
    println!();
    println!("----------------------------------------------------------------");
    tracing::info!(
        path = %path.display(),
        "master key created and recovery key enrolled; the recovery key is printed on standard output only"
    );
    Ok(())
}

#[cfg(feature = "tpm")]
async fn tpm_enrol(data_dir: &std::path::Path, pool: &sqlx::AnyPool, label: &str) -> Result<()> {
    let master = MasterKey::load_or_create(&data_dir.join("master.key"))?;
    let id = aerie_store::tpm::enrol_tpm(pool, master.expose(), label).await?;
    append_audit(
        pool,
        local_actor(),
        None,
        "key.tpm_enrolled",
        &json!({"envelope_id": id, "label": label}),
    )
    .await?;
    tracing::info!(envelope_id = id, "master key sealed to the TPM");
    Ok(())
}

#[cfg(feature = "keystore")]
async fn keystore_store(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    entry: &str,
) -> Result<()> {
    let master = MasterKey::load_or_create(&data_dir.join("master.key"))?;
    let id = aerie_store::keystore::enrol_keystore(pool, entry, master.expose()).await?;
    append_audit(
        pool,
        local_actor(),
        None,
        "key.keystore_stored",
        &json!({"envelope_id": id, "entry": entry}),
    )
    .await?;
    tracing::info!(
        envelope_id = id,
        entry,
        "master key copied to the credential store"
    );
    Ok(())
}

#[cfg(not(feature = "keystore"))]
async fn keystore_store(
    _data_dir: &std::path::Path,
    _pool: &sqlx::AnyPool,
    _entry: &str,
) -> Result<()> {
    Err(AerieError::Config(
        "this build has no credential-store backend; build with --features keystore".to_owned(),
    ))
}

#[cfg(feature = "keystore")]
async fn keystore_unlock(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    replace: bool,
) -> Result<()> {
    let master = aerie_store::keystore::unlock_keystore(pool).await?;
    write_master_key(data_dir, &master, replace)?;
    append_audit(pool, local_actor(), None, "key.keystore_unlock", &json!({})).await?;
    tracing::info!("master key restored from the credential store");
    Ok(())
}

#[cfg(not(feature = "keystore"))]
async fn keystore_unlock(
    _data_dir: &std::path::Path,
    _pool: &sqlx::AnyPool,
    _replace: bool,
) -> Result<()> {
    Err(AerieError::Config(
        "this build has no credential-store backend; build with --features keystore".to_owned(),
    ))
}

#[cfg(feature = "tpm")]
async fn tpm_unlock(data_dir: &std::path::Path, pool: &sqlx::AnyPool, replace: bool) -> Result<()> {
    let master = aerie_store::tpm::unlock_tpm(pool).await?;
    write_master_key(data_dir, &master, replace)?;
    append_audit(pool, local_actor(), None, "key.tpm_unlock", &json!({})).await?;
    tracing::info!("master key unsealed from the TPM");
    Ok(())
}

#[cfg(not(feature = "tpm"))]
async fn tpm_unlock(
    _data_dir: &std::path::Path,
    _pool: &sqlx::AnyPool,
    _replace: bool,
) -> Result<()> {
    Err(AerieError::Config(
        "this build has no TPM backend; build with --features tpm inside devcontainer/tpm"
            .to_owned(),
    ))
}

/// Writes the master key to the data directory.
///
/// The file is created with mode `0600`. An existing file is kept unless
/// `replace` is set, and then it is moved aside first.
fn write_master_key(data_dir: &std::path::Path, master: &[u8; 32], replace: bool) -> Result<()> {
    let path = data_dir.join("master.key");
    if path.exists() {
        if !replace {
            return Err(AerieError::Config(format!(
                "{} already exists; pass --replace only when the file is lost",
                path.display()
            )));
        }
        let backup = data_dir.join("master.key.replaced");
        std::fs::rename(&path, &backup)
            .map_err(|e| AerieError::Storage(format!("move old key: {e}")))?;
    }
    MasterKey::from_slice(master.as_slice())?.write_new(&path)
}

#[cfg(not(feature = "tpm"))]
async fn tpm_enrol(_data_dir: &std::path::Path, _pool: &sqlx::AnyPool, _label: &str) -> Result<()> {
    Err(AerieError::Config(
        "this build has no TPM backend; build with --features tpm inside devcontainer/tpm"
            .to_owned(),
    ))
}

async fn key_status(data_dir: &std::path::Path, pool: &sqlx::AnyPool) -> Result<()> {
    let method = aerie_store::master_key::select_from_env(data_dir)?;
    let availability = method.availability();
    let envelopes = aerie_store::passkey::envelopes(pool).await?;
    let recovery = aerie_store::recovery::has_recovery(pool).await?;
    let credentials: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM passkey_credentials WHERE revoked_at IS NULL")
            .fetch_one(pool)
            .await?;
    tracing::info!(
        method = method.as_str(),
        ready = availability.is_ready(),
        detail = match &availability {
            aerie_store::Availability::Ready { detail } => detail.as_str(),
            aerie_store::Availability::Missing { reason, .. } => reason.as_str(),
        },
        recovery_enrolled = recovery,
        passkeys = credentials,
        envelopes = envelopes.len(),
        "key status"
    );
    for envelope in &envelopes {
        tracing::info!(
            method = %envelope.method,
            label = %envelope.label,
            kdf = %envelope.kdf,
            "envelope"
        );
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct EnrolRequest {
    label: String,
    rp_id: String,
    credential_id_hex: String,
    cose_key_hex: String,
    prf_salt_hex: String,
    prf_output_hex: String,
}

#[derive(serde::Deserialize)]
struct UnlockRequest {
    credential_id_hex: String,
    authenticator_data_hex: String,
    client_data_json: String,
    signature_hex: String,
}

async fn passkey_enrol(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    path: &std::path::Path,
) -> Result<()> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| AerieError::Invalid(format!("read enrolment JSON: {e}")))?;
    let request: EnrolRequest = serde_json::from_str(&text)
        .map_err(|e| AerieError::Invalid(format!("enrolment JSON: {e}")))?;
    let salt = aerie_store::secret_store::decode_hex(&request.prf_salt_hex)
        .ok_or_else(|| AerieError::Invalid("prf_salt_hex is not hex".to_owned()))?;
    let prf = aerie_store::secret_store::decode_hex(&request.prf_output_hex)
        .ok_or_else(|| AerieError::Invalid("prf_output_hex is not hex".to_owned()))?;
    let master = MasterKey::load_or_create(&data_dir.join("master.key"))?;
    let id = aerie_store::passkey::enrol_passkey(
        pool,
        &aerie_store::passkey::Enrolment {
            label: &request.label,
            rp_id: &request.rp_id,
            credential_id_hex: &request.credential_id_hex,
            cose_key_hex: &request.cose_key_hex,
            prf_salt: &salt,
            prf_output: &prf,
        },
        master.expose(),
    )
    .await?;
    append_audit(
        pool,
        local_actor(),
        None,
        "key.passkey_enrolled",
        &json!({"envelope_id": id, "label": request.label}),
    )
    .await?;
    tracing::info!(envelope_id = id, "passkey enrolled");
    Ok(())
}

async fn passkey_unlock(
    data_dir: &std::path::Path,
    pool: &sqlx::AnyPool,
    path: &std::path::Path,
    challenge: &str,
) -> Result<()> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| AerieError::Invalid(format!("read assertion JSON: {e}")))?;
    let request: UnlockRequest = serde_json::from_str(&text)
        .map_err(|e| AerieError::Invalid(format!("assertion JSON: {e}")))?;
    let assertion = aerie_store::passkey::Assertion {
        credential_id_hex: request.credential_id_hex,
        authenticator_data_hex: request.authenticator_data_hex,
        client_data_json: request.client_data_json,
        signature_hex: request.signature_hex,
    };
    let rp_id = std::env::var("AERIE_RP_ID")
        .unwrap_or_else(|_| aerie_store::passkey::DEFAULT_RP_ID.to_owned());
    let master =
        aerie_store::passkey::unlock_with_passkey(pool, challenge, &rp_id, &assertion).await?;
    // Verify the unlocked key opens the stored envelopes before it is trusted.
    let key = MasterKey::from_slice(master.as_slice())?;
    let path_master = data_dir.join("master.key");
    if path_master.exists() {
        let existing = MasterKey::load_or_create(&path_master)?;
        if existing.expose() != key.expose() {
            return Err(AerieError::Crypto(
                "the passkey opened a key that differs from master.key; enrolment used another key"
                    .to_owned(),
            ));
        }
    }
    append_audit(
        pool,
        local_actor(),
        None,
        "key.passkey_unlock",
        &json!({"rp_id": rp_id}),
    )
    .await?;
    tracing::info!("passkey unlock succeeded");
    Ok(())
}

/// Registers the policy and prompt bundles that ship with this build.
///
/// The hash comes from the file, so a run can prove which bundle it used.
async fn register_bundles(pool: &sqlx::AnyPool) -> Result<(String, String)> {
    let policy_text = include_str!("../../../bundles/policy/default-1.1.0.json");
    let bundle = PolicyBundle::from_json(policy_text)?;
    let policy_hash = bundle.sha256_hex()?;
    record_policy_bundle(
        pool,
        &bundle.bundle,
        &bundle.version,
        &policy_hash,
        BundleStatus::Applied,
    )
    .await?;

    let prompt_text = include_str!("../../../bundles/prompts/planner-1.0.0.md");
    let prompt_hash = aerie_core::hash::sha256_hex(prompt_text.as_bytes());
    record_prompt_bundle(
        pool,
        "planner",
        "1.0.0",
        &prompt_hash,
        BundleStatus::Applied,
    )
    .await?;
    Ok((policy_hash, prompt_hash))
}

/// Runs one mail command.
///
/// The data goes to standard output and the messages go to standard error. A
/// draft prints its identifier and then the review. The review holds no body
/// text, because the store holds only the body hash.
///
/// A send records and gates a message and makes no network call unless
/// `--submit` names a target. A read fetches one message over IMAP, stores
/// nothing, and prints the body only when the caller asks for it.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the body file cannot be read or a
/// credential is missing, [`AerieError::NotFound`] when there is no owner or
/// the message does not exist, [`AerieError::Invalid`] for a refused draft,
/// confirmation, or send, [`AerieError::Protocol`] when a fetch fails, and
/// [`AerieError::Storage`] when the store fails.
async fn run_mail(pool: &sqlx::AnyPool, action: MailAction) -> Result<()> {
    match action {
        MailAction::Draft {
            account,
            to,
            subject,
            body_file,
            attach,
        } => {
            let body = std::fs::read_to_string(&body_file).map_err(|error| {
                AerieError::Config(format!("read {}: {error}", body_file.display()))
            })?;
            let attachments = parse_attachments(&attach)?;
            let (draft, review) =
                aerie_store::mail::draft(pool, &account, &to, &subject, &body, &attachments)
                    .await?;
            println!("{}", draft.id);
            print_review(&review);
            tracing::info!(message_id = %draft.id, "mail draft recorded");
            Ok(())
        }
        MailAction::Show { id } => {
            let review = aerie_store::mail::review(pool, &id).await?;
            print_review(&review);
            Ok(())
        }
        MailAction::Confirm { id } => {
            let owner = current_owner(pool).await?;
            let confirmation =
                aerie_store::mail::confirm(pool, &id, &owner.user_id.to_string()).await?;
            println!("{confirmation}");
            tracing::info!(message_id = %id, confirmation = %confirmation, "mail draft confirmed");
            Ok(())
        }
        MailAction::Send {
            id,
            remote_id,
            duplicate_override,
            submit,
            submit_user,
            message_file,
            from,
        } => {
            // Everything that the submission needs is read and checked before
            // either a network call or a write, so a local mistake leaves the
            // confirmation unused and no row that claims anything happened.
            let prepared = match submit {
                None => None,
                Some(target) => {
                    let message_file = message_file.ok_or_else(|| {
                        AerieError::Config("--submit needs --message-file".to_owned())
                    })?;
                    let message = std::fs::read(&message_file).map_err(|error| {
                        AerieError::Config(format!("read {}: {error}", message_file.display()))
                    })?;
                    let credentials = submit_credentials(submit_user.as_deref())?;
                    Some((target, message, credentials, from))
                }
            };
            // The gates run first and write nothing. A refused gate makes no
            // network call and leaves the message where it was.
            let draft = aerie_store::mail::ready_to_send(pool, &id, duplicate_override).await?;

            let Some((target, message, credentials, from)) = prepared else {
                let receipt =
                    aerie_store::mail::mark_sent(pool, &id, &remote_id, duplicate_override).await?;
                println!("{}\t{}", receipt.message_id, receipt.message_id_remote);
                eprintln!(
                    "not_transmitted: the send of outbound message {} is recorded, and no \
                     message left this host",
                    receipt.message_id
                );
                tracing::info!(
                    message_id = %receipt.message_id,
                    remote_id = %receipt.message_id_remote,
                    "mail send recorded"
                );
                return Ok(());
            };

            let from = from.unwrap_or_else(|| draft.account.clone());
            let submitted = crate::smtp::submit(
                &target,
                credentials.as_ref(),
                &from,
                &draft.recipients,
                &message,
                crate::smtp::Limits::default(),
            )
            .await;
            match submitted {
                Ok(remote_id) => {
                    // The record is written after the server accepted the
                    // message, so `sent` means that and nothing more.
                    let receipt =
                        aerie_store::mail::mark_sent(pool, &id, &remote_id, duplicate_override)
                            .await?;
                    println!("{}\t{}", receipt.message_id, receipt.message_id_remote);
                    tracing::info!(
                        message_id = %receipt.message_id,
                        remote_id = %receipt.message_id_remote,
                        "mail submitted"
                    );
                    Ok(())
                }
                Err(error) => {
                    // The message never left, and the record says so. No
                    // `mail.sent` row exists for it, because none is written
                    // until a server answers.
                    let reason = error.to_string();
                    if let Err(refusal_error) = aerie_store::mail::refuse(pool, &id, &reason).await
                    {
                        tracing::warn!(%refusal_error, message_id = %id, "cannot record the refusal");
                    }
                    eprintln!("submission_failed: outbound message {id} is refused: {error}");
                    Err(error)
                }
            }
        }
        MailAction::List { state } => {
            let messages =
                aerie_store::mail::messages(pool, state.map(MailState::to_store)).await?;
            for message in messages {
                println!(
                    "{}\t{}\t{}\t{}\t{}",
                    message.id,
                    message.state.as_str(),
                    message.account,
                    message.recipients.len(),
                    message.body_sha256
                );
            }
            Ok(())
        }
        MailAction::Read {
            target,
            mailbox,
            uid,
            submit_user,
            body,
        } => {
            let credentials = read_credentials(submit_user.as_deref())?;
            let fetched = crate::imap::fetch(
                &target,
                &credentials,
                &mailbox,
                uid,
                crate::imap::Limits::default(),
            )
            .await?;
            let message = &fetched.message;
            println!("from\t{}", message.from);
            println!("subject\t{}", message.subject);
            println!("sha256\t{}", message.body_sha256);
            println!("chars\t{}", message.body_chars);
            println!("attachments\t{}", message.attachments);
            for label in &message.labels {
                println!("label\t{label}");
            }
            // The body is data. The caller asked for it, so it goes to
            // standard output and to no log line and no record.
            if body {
                print!("{}", fetched.body);
            }
            tracing::info!(
                mailbox = %mailbox,
                uid,
                from = %message.from,
                subject = %message.subject,
                body_sha256 = %message.body_sha256,
                attachments = message.attachments,
                "mail read"
            );
            Ok(())
        }
    }
}

/// Builds the credentials for one read from the environment.
///
/// The secret is read from `AERIE_IMAP_SECRET`, so it never appears in an
/// argument list or in the process list. The value is never logged. Without a
/// user name the read continues unauthenticated and the server decides.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when `--submit-user` is given and the
/// variable is absent or empty. The error names the variable and not a value.
fn read_credentials(user: Option<&str>) -> Result<crate::imap::Credentials> {
    let Some(user) = user else {
        return Ok(crate::imap::Credentials {
            user: String::new(),
            secret: aerie_core::SecretValue::new(String::new()),
        });
    };
    let secret = std::env::var("AERIE_IMAP_SECRET").unwrap_or_default();
    if secret.is_empty() {
        return Err(AerieError::Config(
            "--submit-user needs a secret in AERIE_IMAP_SECRET".to_owned(),
        ));
    }
    Ok(crate::imap::Credentials {
        user: user.to_owned(),
        secret: aerie_core::SecretValue::new(secret),
    })
}

/// Builds the credentials for one submission from the environment.
///
/// The secret is read from `AERIE_SMTP_SECRET`, so it never appears in an
/// argument list or in the process list. The value is never logged.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when `--submit-user` is given and the
/// variable is absent or empty. The error names the variable and not a value.
fn submit_credentials(user: Option<&str>) -> Result<Option<crate::smtp::Credentials>> {
    let Some(user) = user else {
        return Ok(None);
    };
    let secret = std::env::var("AERIE_SMTP_SECRET").unwrap_or_default();
    if secret.is_empty() {
        return Err(AerieError::Config(
            "--submit-user needs a secret in AERIE_SMTP_SECRET".to_owned(),
        ));
    }
    Ok(Some(crate::smtp::Credentials {
        user: user.to_owned(),
        secret: aerie_core::SecretValue::new(secret),
    }))
}

/// Runs one calendar command.
///
/// Data goes to standard output and a message goes to standard error. A
/// conflict is a refusal, so the command returns an error and the process
/// exits with code 1.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the owner or a proposal does not
/// exist, [`AerieError::Invalid`] for a refusal or an argument out of range,
/// and [`AerieError::Storage`] when the store fails.
async fn run_calendar(pool: &sqlx::AnyPool, action: CalendarAction) -> Result<()> {
    use aerie_store::calendar as calendar_store;

    match action {
        CalendarAction::Add {
            calendar,
            title,
            start,
            end,
            zone,
            attendee,
            allow_overlap,
        } => {
            let owner = current_owner(pool).await?;
            let event = calendar_store::add_event(
                pool,
                &calendar,
                &title,
                start,
                end,
                &zone,
                &attendee,
                &owner.user_id.to_string(),
                false,
                None,
                allow_overlap,
            )
            .await?;
            println!(
                "{}\t{}\t{}\t{}\t{}",
                event.id, event.calendar, event.starts_at, event.ends_at, event.zone
            );
            tracing::info!(event_id = %event.id, calendar = %event.calendar, "calendar event added");
            Ok(())
        }
        CalendarAction::List { calendar } => {
            for event in calendar_store::events(pool, &calendar).await? {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    event.id,
                    event.starts_at,
                    event.ends_at,
                    event.zone,
                    event.title,
                    event.attendees.join(","),
                    if event.external {
                        "external"
                    } else {
                        "internal"
                    }
                );
            }
            Ok(())
        }
        CalendarAction::Check {
            calendar,
            start,
            end,
        } => {
            calendar_store::check(
                pool,
                &calendar,
                start,
                end,
                calendar_store::DEFAULT_BUFFER_SECS,
            )
            .await?;
            println!(
                "free\t{calendar}\t{start}\t{end}\t{}",
                calendar_store::DEFAULT_BUFFER_SECS
            );
            Ok(())
        }
        CalendarAction::Propose {
            calendar,
            day_start,
            day_end,
            duration_minutes,
            zone,
            buffer_seconds,
        } => {
            let duration_secs = duration_minutes.checked_mul(60).ok_or_else(|| {
                AerieError::Invalid(format!("duration {duration_minutes} minutes is too large"))
            })?;
            let buffer_secs = buffer_seconds.unwrap_or(calendar_store::DEFAULT_BUFFER_SECS);
            let proposal = calendar_store::propose(
                pool,
                &calendar,
                day_start,
                day_end,
                duration_secs,
                buffer_secs,
                calendar_store::DEFAULT_WINDOW,
                &zone,
            )
            .await?;
            println!("proposal\t{}", proposal.id);
            for slot in &proposal.slots {
                println!(
                    "{}\t{}\t{}\t{}",
                    slot.starts_at, slot.ends_at, slot.zone, slot.reason
                );
            }
            tracing::info!(
                proposal_id = %proposal.id,
                slots = proposal.slots.len(),
                "calendar slots proposed"
            );
            Ok(())
        }
        CalendarAction::Hold {
            proposal,
            slot,
            reason,
        } => {
            let hold = calendar_store::hold(pool, &proposal, slot, &reason).await?;
            println!(
                "{}\t{}\t{}\t{}\t{}",
                hold.id, hold.starts_at, hold.ends_at, hold.zone, hold.expires_at
            );
            tracing::info!(hold_id = %hold.id, proposal_id = %proposal, "calendar hold taken");
            Ok(())
        }
        CalendarAction::Holds { calendar } => {
            for hold in calendar_store::live_holds(pool, &calendar).await? {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    hold.id, hold.starts_at, hold.ends_at, hold.zone, hold.expires_at, hold.reason
                );
            }
            Ok(())
        }
        CalendarAction::Expire => {
            let released = calendar_store::expire(pool).await?;
            println!("{released}");
            eprintln!("released {released} calendar holds past their time");
            Ok(())
        }
        CalendarAction::Sync {
            target,
            path,
            user,
            calendar,
        } => {
            let credentials = caldav_credentials(user.as_deref())?;
            let events = crate::caldav::fetch(
                &target,
                &credentials,
                &path,
                crate::caldav::Limits::default(),
            )
            .await?;
            let mut imported = 0_usize;
            let mut skipped = 0_usize;
            let mut held = std::collections::HashSet::new();
            for event in &events {
                // The remote identifier is what a server keeps stable across a
                // rename or a move, so the skip is exact. A set of what this
                // import has already seen covers a server that returns the same
                // event twice in one response.
                let seen = !held.insert(event.uid.clone())
                    || calendar_store::has_uid(pool, &calendar, &event.uid).await?;
                if seen {
                    skipped += 1;
                    continue;
                }
                let new = event.as_new_event(&calendar);
                calendar_store::add_event_from(
                    pool,
                    new.calendar,
                    new.title,
                    new.starts_at,
                    new.ends_at,
                    new.zone,
                    new.attendees,
                    "caldav",
                    new.external,
                    new.series_id,
                    new.allow_overlap,
                    Some(&event.uid),
                )
                .await?;
                imported += 1;
            }
            println!("imported\t{imported}\tskipped\t{skipped}");
            tracing::info!(
                imported,
                skipped,
                calendar = %calendar,
                "calendar events imported"
            );
            Ok(())
        }
    }
}

/// Runs a reservation command.
///
/// The person is the acting account, because every action here is something a
/// person does: open a reservation, link the session they used, say that the
/// checkout finished, or give up. `confirm` records the assertion and not a
/// payment; the hub has no way to see one.
async fn run_reservation(
    pool: &sqlx::AnyPool,
    action: ReservationAction,
    actor: &aerie_store::users::User,
) -> Result<()> {
    use aerie_store::reservation as reservation_store;

    match action {
        ReservationAction::Open {
            hold,
            merchant,
            item,
            total_minor,
            currency,
            url,
        } => {
            let reservation = reservation_store::open(
                pool,
                &reservation_store::New {
                    actor: &actor.id.to_string(),
                    hold_id: &hold,
                    person: &actor.username,
                    merchant: &merchant,
                    item: &item,
                    total_minor,
                    currency: &currency,
                    vendor_url: &url,
                },
            )
            .await?;
            println!(
                "{}\t{}\t{}\t{}\t{}\t{}",
                reservation.id,
                reservation.state.as_str(),
                reservation.starts_at,
                reservation.expires_at,
                reservation.merchant,
                reservation.total_minor
            );
            tracing::info!(
                reservation = %reservation.id,
                hold = %reservation.hold_id,
                "reservation opened"
            );
            Ok(())
        }
        ReservationAction::Session {
            reservation,
            session,
        } => {
            let linked = reservation_store::attach_session(
                pool,
                &reservation,
                &session,
                &actor.id.to_string(),
            )
            .await?;
            println!("{}\t{}", linked.id, linked.state.as_str());
            tracing::info!(
                reservation = %linked.id,
                session = %session,
                "reservation linked to a desktop session"
            );
            Ok(())
        }
        ReservationAction::Confirm {
            reservation,
            reference,
        } => {
            let confirmed = reservation_store::confirm(
                pool,
                &reservation,
                &actor.username,
                &reference,
                &actor.id.to_string(),
            )
            .await?;
            println!(
                "{}\t{}\t{}",
                confirmed.id,
                confirmed.state.as_str(),
                confirmed.confirmed_by
            );
            // The caller reads this line and may quote it to a person. It says
            // what the record means, because the row cannot prove a payment.
            eprintln!(
                "recorded that {} completed the checkout of reservation {}; the hub saw no payment",
                confirmed.confirmed_by, confirmed.id
            );
            tracing::info!(reservation = %confirmed.id, "reservation confirmed by a person");
            Ok(())
        }
        ReservationAction::Cancel {
            reservation,
            reason,
        } => {
            let cancelled =
                reservation_store::cancel(pool, &reservation, &reason, &actor.id.to_string())
                    .await?;
            println!("{}\t{}", cancelled.id, cancelled.state.as_str());
            tracing::info!(reservation = %cancelled.id, "reservation cancelled");
            Ok(())
        }
        ReservationAction::Show { reservation } => {
            let stored = reservation_store::get(pool, &reservation).await?;
            println!(
                "reservation\t{}\nstate\t{}\nperson\t{}\nmerchant\t{}\nitem\t{}\ntotal\t{}\t{}\n\
                 slot\t{}\t{}\t{}\ndeadline\t{}\nconfirmed_by\t{}\nconfirmed_at\t{}\n\
                 confirmation\t{}",
                stored.id,
                stored.state.as_str(),
                stored.person,
                stored.merchant,
                stored.item,
                stored.total_minor,
                stored.currency,
                stored.starts_at,
                stored.ends_at,
                stored.zone,
                stored.expires_at,
                stored.confirmed_by,
                stored
                    .confirmed_at
                    .map_or_else(|| "-".to_owned(), |at| at.to_string()),
                stored.confirmation,
            );
            for evidence in reservation_store::sessions(pool, &stored.id).await? {
                let ended = evidence
                    .ended_at
                    .map_or_else(|| "-".to_owned(), |at| at.to_string());
                println!(
                    "session\t{}\t{}\t{}\t{}\t{}",
                    evidence.session_id,
                    evidence.machine_id,
                    evidence.viewer,
                    evidence.started_at,
                    ended
                );
            }
            Ok(())
        }
        ReservationAction::List { state, limit } => {
            let state = match state.as_deref() {
                Some(name) => Some(reservation_store::State::from_stored(name.trim())?),
                None => None,
            };
            for stored in reservation_store::list(pool, state, limit).await? {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    stored.id,
                    stored.state.as_str(),
                    stored.person,
                    stored.merchant,
                    stored.total_minor,
                    stored.starts_at,
                    stored.expires_at
                );
            }
            Ok(())
        }
        ReservationAction::Expire => {
            let expired = reservation_store::expire(pool).await?;
            println!("{expired}");
            eprintln!("expired {expired} reservations whose hold had passed");
            Ok(())
        }
    }
}

/// Builds the credentials for one CalDAV read from the environment.
///
/// The secret is read from `AERIE_CALDAV_SECRET`, so it never appears in an
/// argument list or in the process list. The value is never logged. Without a
/// user name the read continues unauthenticated, and the server decides. A
/// secret without a user name is a refusal, because the pair is not usable.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when `--user` is given and the variable is
/// absent or empty, and when the variable is set and `--user` is absent. The
/// error names the variable and not a value.
fn caldav_credentials(user: Option<&str>) -> Result<crate::caldav::Credentials> {
    let secret = std::env::var("AERIE_CALDAV_SECRET").unwrap_or_default();
    let Some(user) = user else {
        if secret.is_empty() {
            return Ok(crate::caldav::Credentials {
                user: String::new(),
                secret: aerie_core::SecretValue::new(String::new()),
            });
        }
        return Err(AerieError::Config(
            "AERIE_CALDAV_SECRET needs --user, because a secret alone is not a credential"
                .to_owned(),
        ));
    };
    if secret.is_empty() {
        return Err(AerieError::Config(
            "--user needs a secret in AERIE_CALDAV_SECRET".to_owned(),
        ));
    }
    Ok(crate::caldav::Credentials {
        user: user.to_owned(),
        secret: aerie_core::SecretValue::new(secret),
    })
}

/// Parses one `NAME=SHA256` attachment value per argument.
///
/// The store checks the name and the digest. This function checks only the
/// shape of the argument.
fn parse_attachments(values: &[String]) -> Result<Vec<aerie_store::mail::Attachment>> {
    values
        .iter()
        .map(|value| {
            let (name, sha256) = value.split_once('=').ok_or_else(|| {
                AerieError::Invalid(format!("attachment {value} needs the form NAME=SHA256"))
            })?;
            Ok(aerie_store::mail::Attachment {
                name: name.to_owned(),
                sha256: sha256.to_owned(),
            })
        })
        .collect()
}

/// Prints the review fields and each warning on its own line.
fn print_review(review: &aerie_store::mail::Review) {
    println!("account\t{}", review.account);
    println!("subject\t{}", review.subject);
    println!("body_sha256\t{}", review.body_sha256);
    println!("body_chars\t{}", review.body_chars);
    for recipient in &review.recipients {
        println!("recipient\t{recipient}");
    }
    for attachment in &review.attachments {
        println!("attachment\t{}\t{}", attachment.name, attachment.sha256);
    }
    for warning in &review.warnings {
        println!("warning\t{warning}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    #[cfg(unix)]
    /// A fake admin socket that answers one terminal request with `lines`, then closes.
    ///
    /// It exists so the client's own handling of the *last* event can be tested without a hub, an
    /// agent, or a terminal: the flake this covers was a client that called silence success.
    async fn fake_admin(
        dir: &std::path::Path,
        lines: Vec<String>,
        keep_reading: std::time::Duration,
    ) -> tokio::task::JoinHandle<()> {
        use tokio::io::AsyncBufReadExt as _;
        let path = crate::admin::socket_path(dir);
        // The socket's directory is the data directory, and it must exist.
        let listener = tokio::net::UnixListener::bind(&path).expect("a fake admin socket");
        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let (read, mut write) = stream.into_split();
            let mut reader = tokio::io::BufReader::new(read);
            let mut request = String::new();
            let _ = reader.read_line(&mut request).await;
            use tokio::io::AsyncWriteExt as _;
            for line in lines {
                let _ = write.write_all(line.as_bytes()).await;
                let _ = write.write_all(b"\n").await;
            }
            // Some tests need the socket to stay open so the client's control writer is what
            // closes it; others want the hub's word to be the last thing on the wire.
            tokio::time::sleep(keep_reading).await;
            let _ = read; // dropped here, which closes the connection
        })
    }

    fn terminal_argv() -> Vec<String> {
        vec!["/usr/bin/touch".to_owned(), "/tmp/probe".to_owned()]
    }

    #[test]
    fn message_grant_actions_take_the_two_squads_and_a_list_may_name_one() {
        let grant = Cli::try_parse_from([
            "aerie-hub",
            "message",
            "grant",
            "--from-squad",
            "alpha",
            "--to-squad",
            "beta",
        ])
        .unwrap();
        match grant.command {
            Command::Message {
                action:
                    MessageAction::Grant {
                        from_squad,
                        to_squad,
                    },
            } => {
                assert_eq!(from_squad, "alpha");
                assert_eq!(to_squad, "beta");
            }
            other => panic!("expected a grant, got {other:?}"),
        }
        let revoke = Cli::try_parse_from([
            "aerie-hub",
            "message",
            "revoke",
            "--from-squad",
            "alpha",
            "--to-squad",
            "beta",
        ])
        .unwrap();
        assert!(matches!(
            revoke.command,
            Command::Message {
                action: MessageAction::Revoke { .. }
            }
        ));
        let grants =
            Cli::try_parse_from(["aerie-hub", "message", "grants", "--squad", "alpha"]).unwrap();
        match grants.command {
            Command::Message {
                action: MessageAction::Grants { squad },
            } => assert_eq!(squad.as_deref(), Some("alpha")),
            other => panic!("expected a list, got {other:?}"),
        }
        // Both squads are required: a grant that names one is not a pair.
        assert!(
            Cli::try_parse_from(["aerie-hub", "message", "grant", "--from-squad", "alpha"])
                .is_err()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_terminal_that_closes_without_an_answer_is_not_a_success() {
        // A refusal, a crash, and a dropped event are the same thing from here. Reporting `Ok`
        // made a refused command look like it had run, which is what made the smoke flake
        // (issue #44).
        let dir = tempfile::tempdir().unwrap();
        let server = fake_admin(dir.path(), Vec::new(), std::time::Duration::from_millis(50)).await;
        let result = run_pty(dir.path(), "m-1", "/tmp", None, &terminal_argv()).await;
        let _ = server.await;
        let error = result.expect_err("a terminal that said nothing was reported as success");
        assert!(
            error.message().contains("did not run"),
            "the error did not say the command never ran: {}",
            error.message()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_terminal_that_reports_a_failed_command_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let server = fake_admin(
            dir.path(),
            vec![r#"{"event":"closed","exit_code":3}"#.to_owned()],
            std::time::Duration::from_millis(50),
        )
        .await;
        let result = run_pty(dir.path(), "m-1", "/tmp", None, &terminal_argv()).await;
        let _ = server.await;
        let error = result.expect_err("exit status 3 was reported as success");
        assert!(error.message().contains('3'), "{}", error.message());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_refusal_reaches_the_client_before_the_connection_closes() {
        // The client asks to close the terminal the moment its input ends, and that write can fail
        // once the hub has gone. The reader used to stop there and drop the refusal it had not read
        // yet; it must keep reading to the end of the connection.
        let dir = tempfile::tempdir().unwrap();
        let server = fake_admin(
            dir.path(),
            vec![
                r#"{"event":"rejected","code":"policy_denied","message":"this command needs a per-action approval"}"#
                    .to_owned(),
            ],
            std::time::Duration::from_millis(200),
        )
        .await;
        let result = run_pty(dir.path(), "m-1", "/tmp", None, &terminal_argv()).await;
        let _ = server.await;
        let error = result.expect_err("a refusal was reported as success");
        assert!(
            error.message().contains("approval"),
            "the refusal was lost: {}",
            error.message()
        );
    }

    #[test]
    fn the_bot_budget_and_scope_commands_parse() {
        let cli = Cli::try_parse_from([
            "aerie-hub",
            "bot",
            "budget",
            "Builder",
            "--daily-tokens",
            "5000",
            "--monthly-cost-micros",
            "250000",
        ])
        .unwrap();
        match cli.command {
            Command::Bot {
                action:
                    BotAction::Budget {
                        name,
                        daily_tokens,
                        monthly_cost_micros,
                    },
            } => {
                assert_eq!(name, "Builder");
                assert_eq!(daily_tokens, 5_000);
                assert_eq!(monthly_cost_micros, 250_000);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // The budget's defaults are zero, which is the store's word for no cap.
        let cli = Cli::try_parse_from(["aerie-hub", "bot", "budget", "Builder"]).unwrap();
        match cli.command {
            Command::Bot {
                action:
                    BotAction::Budget {
                        daily_tokens,
                        monthly_cost_micros,
                        ..
                    },
            } => {
                assert_eq!(daily_tokens, 0);
                assert_eq!(monthly_cost_micros, 0);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // `--project` repeats, and no `--project` is the empty list that clears the scope.
        let cli = Cli::try_parse_from([
            "aerie-hub",
            "bot",
            "scope",
            "Builder",
            "--project",
            "Work",
            "--project",
            "Personal",
        ])
        .unwrap();
        match cli.command {
            Command::Bot {
                action: BotAction::Scope { name, project },
            } => {
                assert_eq!(name, "Builder");
                assert_eq!(project, vec!["Work".to_owned(), "Personal".to_owned()]);
            }
            other => panic!("unexpected command: {other:?}"),
        }
        let cli = Cli::try_parse_from(["aerie-hub", "bot", "scope", "Builder"]).unwrap();
        match cli.command {
            Command::Bot {
                action: BotAction::Scope { project, .. },
            } => assert!(project.is_empty()),
            other => panic!("unexpected command: {other:?}"),
        }

        // The scheduling opt-in is a positional `on` or `off`, and a misspelling is refused.
        let cli = Cli::try_parse_from(["aerie-hub", "bot", "cron", "Builder", "on"]).unwrap();
        match cli.command {
            Command::Bot {
                action: BotAction::Cron { name, state },
            } => {
                assert_eq!(name, "Builder");
                assert_eq!(state, "on");
            }
            other => panic!("unexpected command: {other:?}"),
        }
        assert!(Cli::try_parse_from(["aerie-hub", "bot", "cron", "Builder", "yes"]).is_err());
    }

    #[test]
    fn a_month_is_seven_characters_and_the_month_a_second_falls_in_is_its_first_seven() {
        // The default for `provider ledger` is "this month", and a wrong default would reconcile
        // an empty range and print "no call was charged" under a month that has calls in it.
        assert!(is_month("2026-11"));
        assert!(!is_month("2026-1"));
        assert!(!is_month("2026-13x"));
        assert!(!is_month("202611"));
        // 1_760_000_000 is 2025-10-09T08:53:20Z, which is the value the day test above uses.
        assert_eq!(chrono_month(1_760_000_000), "2025-10");
        assert!(is_month(&chrono_month(0)));
    }

    #[test]
    fn a_day_string_is_the_utc_day_of_a_timestamp() {
        // 2026-10-29T00:00:00Z and the second before it.
        assert_eq!(utc_day(1_793_232_000), "2026-10-29");
        assert_eq!(utc_day(1_793_231_999), "2026-10-28");
        assert_eq!(utc_day(0), "1970-01-01");
        assert_eq!(utc_day(1_793_318_399), "2026-10-29");
    }

    #[tokio::test]
    async fn an_audit_export_is_written_and_verified_against_its_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        append_audit(store.pool(), None, None, "test.one", &json!({ "n": 1 }))
            .await
            .unwrap();
        append_audit(store.pool(), None, None, "test.two", &json!({ "n": 2 }))
            .await
            .unwrap();
        aerie_store::secret_store::MasterKey::from_bytes([21u8; 32])
            .write_new(&dir.path().join("master.key"))
            .unwrap();
        let body = dir.path().join("audit.jsonl");
        export_audit(dir.path(), store.pool(), &body, 0, 100)
            .await
            .unwrap();
        let manifest = manifest_path(&body);
        assert!(body.is_file(), "the export wrote no body");
        assert!(manifest.is_file(), "the export wrote no manifest");

        verify_audit_export(dir.path(), &body, &manifest).unwrap();

        // A second export of the same range is refused, and the body is kept.
        let error = export_audit(dir.path(), store.pool(), &body, 0, 100)
            .await
            .expect_err("an export was overwritten");
        assert_eq!(error.code(), "invalid");
        let kept = std::fs::read_to_string(&body).unwrap();
        assert!(kept.contains("test.two"));
        store.close().await;
    }

    #[tokio::test]
    async fn an_export_with_no_new_rows_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        append_audit(store.pool(), None, None, "test.one", &json!({}))
            .await
            .unwrap();
        aerie_store::secret_store::MasterKey::from_bytes([22u8; 32])
            .write_new(&dir.path().join("master.key"))
            .unwrap();
        let body = dir.path().join("audit.jsonl");
        export_audit(dir.path(), store.pool(), &body, 0, 100)
            .await
            .unwrap();
        let last = aerie_store::audit::rows_after(store.pool(), 0, 100)
            .await
            .unwrap();
        let cursor = last.last().unwrap().id;
        // The second run has nothing to add, so it writes no file and says so
        // instead of failing a scheduled export.
        let again = dir.path().join("audit-2.jsonl");
        export_audit(dir.path(), store.pool(), &again, cursor, 100)
            .await
            .unwrap();
        assert!(!again.exists(), "an empty export wrote a file");
        store.close().await;
    }

    #[tokio::test]
    async fn an_audit_export_without_a_master_key_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        append_audit(store.pool(), None, None, "test.one", &json!({}))
            .await
            .unwrap();
        // The data directory has a database and no key, which is the state a
        // half-copied directory is in.
        let body = dir.path().join("audit.jsonl");
        let error = export_audit(dir.path(), store.pool(), &body, 0, 100)
            .await
            .expect_err("an export was signed without a key");
        assert_eq!(error.code(), "not_found");
        assert!(!body.exists(), "the export wrote a body it did not sign");
        store.close().await;
    }

    #[tokio::test]
    async fn a_policy_what_if_reads_the_command_line_and_changes_no_job() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let machine = "00000000-0000-4000-8000-0000000000aa";
        aerie_store::test_support::insert_machine(store.pool(), machine).await;
        for name in ["proc.exec.read", "proc.exec.write"] {
            aerie_store::capabilities::grant(store.pool(), machine, name)
                .await
                .unwrap();
        }
        aerie_store::jobs::create_job(
            store.pool(),
            &aerie_store::jobs::NewJob {
                machine_id: machine,
                conversation_id: None,
                argv: &["git".to_owned(), "status".to_owned()],
                cwd: "/tmp",
                env_json: "{}",
                risk_class: "R0",
                network_policy: "none",
                requested_by: None,
                container: None,
                secrets_json: "[]",
            },
            "00000000-0000-4000-8000-0000000000bb",
        )
        .await
        .unwrap();

        let cli = Cli::parse_from(["aerie-hub", "policy", "what-if", "--limit", "5", "--json"]);
        let Command::Policy {
            action:
                PolicyAction::WhatIf {
                    limit,
                    policy,
                    machine: only,
                    json,
                },
        } = cli.command
        else {
            panic!("the wrong command was parsed");
        };
        assert_eq!(limit, 5);
        assert!(policy.is_none());
        assert!(only.is_none());
        assert!(json);

        run_policy(
            store.pool(),
            PolicyAction::WhatIf {
                limit,
                policy,
                machine: only,
                json,
            },
        )
        .await
        .unwrap();

        // The command reports; it does not run, deny, or approve anything.
        let (status,): (String,) = sqlx::query_as(
            "SELECT status FROM jobs WHERE id = '00000000-0000-4000-8000-0000000000bb'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(status, "queued");
        store.close().await;
    }

    #[tokio::test]
    async fn init_then_status_then_verify() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        let owner = bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        append_audit(
            store.pool(),
            Some(&owner.user_id.to_string()),
            None,
            "setup",
            &json!({}),
        )
        .await
        .unwrap();
        let report = verify_chain(store.pool()).await.unwrap();
        assert!(report.ok);
        store.close().await;
    }

    #[tokio::test]
    async fn a_model_family_set_is_recorded_and_audited() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        run_model(
            store.pool(),
            ModelAction::Family {
                action: ModelFamilyAction::Set {
                    model: "model-one".to_owned(),
                    family: "alpha".to_owned(),
                },
            },
        )
        .await
        .unwrap();
        assert_eq!(
            aerie_store::families::family_of(store.pool(), "model-one")
                .await
                .unwrap(),
            "alpha"
        );
        let audited: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE action = $1")
                .bind("model.family_recorded")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(audited, 1);
        store.close().await;
    }

    #[test]
    fn a_certificate_file_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.crt.pem");

        write_private(&path, b"certificate").unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"certificate");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn a_private_file_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.key.pem");
        write_private(&path, b"first").unwrap();

        assert!(write_private(&path, b"second").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
    }

    #[test]
    fn the_criteria_commands_parse() {
        let cli = Cli::try_parse_from([
            "aerie-hub",
            "criteria",
            "add",
            "--project",
            "lobby",
            "AC-LOBBY-007",
            "--text",
            "The lobby door opens after a valid badge.",
            "--positive-case",
            "A valid badge opens the door.",
            "--negative-case",
            "No badge keeps the door closed.",
        ])
        .unwrap();
        match cli.command {
            Command::Criteria {
                action:
                    CriteriaAction::Add {
                        id,
                        project,
                        positive_case,
                        negative_case,
                        ..
                    },
            } => {
                assert_eq!(id, "AC-LOBBY-007");
                assert_eq!(project, "lobby");
                assert!(!positive_case.is_empty());
                assert!(!negative_case.is_empty());
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn serve_refuses_an_allow_origin_without_an_api_bind() {
        let error = Cli::try_parse_from([
            "aerie-hub",
            "serve",
            "--allow-origin",
            "http://127.0.0.1:5173",
        ])
        .expect_err("an origin allow-list was accepted with no API listener");
        let message = error.to_string();
        assert!(
            message.contains("--api-bind"),
            "the refusal does not name the missing flag: {message}"
        );

        // Both flags are optional, and either may be given alone except this
        // pair.
        Cli::try_parse_from(["aerie-hub", "serve"]).unwrap();
        Cli::try_parse_from(["aerie-hub", "serve", "--api-bind", "127.0.0.1:8790"]).unwrap();
        Cli::try_parse_from([
            "aerie-hub",
            "serve",
            "--api-bind",
            "127.0.0.1:8790",
            "--allow-origin",
            "http://127.0.0.1:5173",
        ])
        .unwrap();
    }

    #[test]
    fn a_served_api_listener_has_no_window_secret() {
        // ADR 0069: `serve --api-bind` is not the window. Without a per-launch secret a request
        // from 127.0.0.1 is treated like any other caller and gets no owner trust.
        let options = served_api_options(
            &["http://127.0.0.1:5173".to_owned()],
            std::path::Path::new("/var/lib/aerie"),
            crate::session::SessionRegistry::new(),
        );
        assert!(options.owner_secret.is_none());
        assert_eq!(options.allow_origins.len(), 1);
    }

    #[test]
    fn the_criteria_gap_commands_parse() {
        let propose = Cli::try_parse_from([
            "aerie-hub",
            "criteria",
            "gap",
            "propose",
            "--project",
            "lobby",
            "--id",
            "AC-LOBBY-007",
            "--text",
            "The lobby door opens after a valid badge.",
            "--positive-case",
            "A valid badge opens the door.",
            "--negative-case",
            "No badge keeps the door closed.",
            "--reason",
            "No criterion covers the badge rule.",
            "--reporter",
            "bot-1",
        ])
        .unwrap();
        match propose.command {
            Command::Criteria {
                action:
                    CriteriaAction::Gap {
                        action:
                            CriteriaGapAction::Propose {
                                project,
                                id,
                                reason,
                                reporter,
                                ..
                            },
                    },
            } => {
                assert_eq!(project, "lobby");
                assert_eq!(id, "AC-LOBBY-007");
                assert!(!reason.is_empty());
                assert_eq!(reporter, "bot-1");
            }
            other => panic!("unexpected command: {other:?}"),
        }

        for (arguments, is_accept) in [
            (vec!["criteria", "gap", "accept", "--id", "p-1"], true),
            (vec!["criteria", "gap", "reject", "--id", "p-1"], false),
        ] {
            let cli =
                Cli::try_parse_from(std::iter::once("aerie-hub").chain(arguments.iter().copied()))
                    .unwrap();
            match cli.command {
                Command::Criteria {
                    action: CriteriaAction::Gap { action },
                } => match action {
                    CriteriaGapAction::Accept { id } => {
                        assert!(is_accept);
                        assert_eq!(id, "p-1");
                    }
                    CriteriaGapAction::Reject { id } => {
                        assert!(!is_accept);
                        assert_eq!(id, "p-1");
                    }
                    other => panic!("unexpected action: {other:?}"),
                },
                other => panic!("unexpected command: {other:?}"),
            }
        }

        let list =
            Cli::try_parse_from(["aerie-hub", "criteria", "gap", "list", "--project", "lobby"])
                .unwrap();
        match list.command {
            Command::Criteria {
                action:
                    CriteriaAction::Gap {
                        action: CriteriaGapAction::List { project },
                    },
            } => assert_eq!(project, "lobby"),
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_criteria_gap_round_trips_through_the_cli() {
        let store = Store::open_memory().await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let proposal = aerie_store::criteria_gap::propose(
            store.pool(),
            "lobby",
            "AC-LOBBY-007",
            "The lobby door opens after a valid badge.",
            "A valid badge opens the door.",
            "No badge keeps the door closed.",
            "No criterion covers the badge rule.",
            "bot-1",
        )
        .await
        .unwrap();

        run_criteria_gap(
            store.pool(),
            CriteriaGapAction::Accept {
                id: proposal.id.clone(),
            },
        )
        .await
        .unwrap();

        let stored = aerie_store::criteria_gap::get(store.pool(), &proposal.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.state, aerie_store::criteria_gap::State::Accepted);
        let criteria = aerie_store::criteria::list_criteria(store.pool(), "lobby")
            .await
            .unwrap();
        assert_eq!(criteria.len(), 1);
        assert_eq!(criteria[0].id, "AC-LOBBY-007");
    }

    #[test]
    fn the_workflow_commands_parse() {
        let cli = Cli::try_parse_from([
            "aerie-hub",
            "workflow",
            "advance",
            "--id",
            "wf-1",
            "--transition",
            "3",
            "--event",
            "SubmitArtifact.RedChecks",
            "--actor",
            "check_author",
            "--checks-signed-by-author",
        ])
        .unwrap();
        match cli.command {
            Command::Workflow {
                action:
                    WorkflowAction::Advance {
                        id,
                        transition,
                        event,
                        actor,
                        checks_signed_by_author,
                        ..
                    },
            } => {
                assert_eq!(id, "wf-1");
                assert_eq!(transition, 3);
                assert_eq!(event, "SubmitArtifact.RedChecks");
                assert_eq!(actor, "check_author");
                assert!(checks_signed_by_author);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn the_evidence_commands_parse() {
        let cli = Cli::try_parse_from([
            "aerie-hub",
            "evidence",
            "receive",
            "--file",
            "/data/bundle.json",
            "--manifest-hash",
            "abc123",
        ])
        .unwrap();
        match cli.command {
            Command::Evidence {
                action:
                    EvidenceAction::Receive {
                        file,
                        manifest_hash,
                        from_status,
                        source,
                    },
            } => {
                assert_eq!(file, PathBuf::from("/data/bundle.json"));
                assert_eq!(manifest_hash.as_deref(), Some("abc123"));
                assert_eq!(from_status, None);
                assert_eq!(source, "ci");
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // The two ways of naming the expected hash are exclusive: a caller that gave both would be
        // saying two things about one commit.
        assert!(
            Cli::try_parse_from([
                "aerie-hub",
                "evidence",
                "receive",
                "--file",
                "/data/bundle.json",
                "--manifest-hash",
                "abc123",
                "--from-status",
                "ci",
            ])
            .is_err()
        );
        assert!(
            Cli::try_parse_from([
                "aerie-hub",
                "evidence",
                "receive",
                "--file",
                "/data/bundle.json"
            ])
            .is_err()
        );

        let cli = Cli::try_parse_from([
            "aerie-hub",
            "evidence",
            "receive",
            "--file",
            "/data/bundle.json",
            "--from-status",
            "ci",
        ])
        .unwrap();
        match cli.command {
            Command::Evidence {
                action:
                    EvidenceAction::Receive {
                        manifest_hash,
                        from_status,
                        ..
                    },
            } => {
                assert_eq!(manifest_hash, None);
                assert_eq!(from_status.as_deref(), Some("ci"));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "aerie-hub",
            "evidence",
            "status",
            "add",
            "--name",
            "ci",
            "--owner",
            "Ordinatude-Labs",
            "--repo",
            "aerie",
            "--token-stdin",
        ])
        .unwrap();
        match cli.command {
            Command::Evidence {
                action: EvidenceAction::Status { action },
            } => match action {
                // The context has a default, so a caller that gives only the repository still gets
                // the status this installation posts.
                StatusAction::Add {
                    name,
                    host,
                    owner,
                    repo,
                    context,
                    token_stdin,
                } => {
                    assert_eq!(name, "ci");
                    assert_eq!(host, crate::git_host::GITHUB_HOST);
                    assert_eq!(owner, "Ordinatude-Labs");
                    assert_eq!(repo, "aerie");
                    assert_eq!(context, "aerie/bundle");
                    assert!(token_stdin);
                }
                other => panic!("unexpected action: {other:?}"),
            },
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "aerie-hub",
            "evidence",
            "list",
            "--commit",
            "0123456789abcdef0123456789abcdef01234567",
        ])
        .unwrap();
        match cli.command {
            Command::Evidence {
                action: EvidenceAction::List { commit },
            } => assert_eq!(commit, "0123456789abcdef0123456789abcdef01234567"),
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn the_unclassified_commands_parse() {
        let cli = Cli::try_parse_from([
            "aerie-hub",
            "unclassified",
            "enter",
            "--project",
            "lobby",
            "--subject",
            "task-1",
            "--reason",
            "unmodeled_event",
            "--detail",
            "an event arrived",
        ])
        .unwrap();
        match cli.command {
            Command::Unclassified {
                action:
                    UnclassifiedAction::Enter {
                        project,
                        subject,
                        machine,
                        reason,
                        detail,
                    },
            } => {
                assert_eq!(project, "lobby");
                assert_eq!(subject, "task-1");
                assert_eq!(machine, None);
                assert_eq!(reason, UnclassifiedReason::UnmodeledEvent);
                assert_eq!(
                    reason.to_store(),
                    aerie_store::unclassified::Reason::UnmodeledEvent
                );
                assert_eq!(detail, "an event arrived");
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "aerie-hub",
            "unclassified",
            "promote",
            "--id",
            "case-1",
            "--code",
            "F-001",
            "--postmortem",
            "a short postmortem",
            "--recovery",
            "retry",
            "--detector",
            "a check",
        ])
        .unwrap();
        match cli.command {
            Command::Unclassified {
                action:
                    UnclassifiedAction::Promote {
                        id,
                        code,
                        postmortem,
                        recovery,
                        detector,
                    },
            } => {
                assert_eq!(id, "case-1");
                assert_eq!(code, "F-001");
                assert_eq!(postmortem, "a short postmortem");
                assert_eq!(recovery, "retry");
                assert_eq!(detector, "a check");
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn the_plugin_commands_parse() {
        let cli = Cli::try_parse_from([
            "aerie-hub",
            "plugin",
            "install",
            "--manifest",
            "example.json",
            "--key",
            "aa",
            "--known-publisher",
        ])
        .unwrap();
        match cli.command {
            Command::Plugin {
                action:
                    PluginAction::Install {
                        manifest,
                        key,
                        known_publisher,
                    },
            } => {
                assert_eq!(manifest.to_string_lossy(), "example.json");
                assert_eq!(key, "aa");
                assert!(known_publisher);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli =
            Cli::try_parse_from(["aerie-hub", "plugin", "handshake", "--id", "row-1"]).unwrap();
        match cli.command {
            Command::Plugin {
                action: PluginAction::Handshake { id },
            } => assert_eq!(id, "row-1"),
            other => panic!("unexpected command: {other:?}"),
        }

        // An unknown state is not a command, so a typo cannot move a plugin.
        assert!(Cli::try_parse_from(["aerie-hub", "plugin", "disable", "--id", "row-1"]).is_err());
    }

    #[test]
    fn the_standing_rule_commands_parse() {
        let cli = Cli::try_parse_from([
            "aerie-hub",
            "standing-rule",
            "add",
            "--name",
            "never force-push",
            "--pattern",
            "run_host",
            "--condition",
            "*--force*",
        ])
        .unwrap();
        match cli.command {
            Command::StandingRule {
                action:
                    StandingRuleAction::Add {
                        name,
                        scope,
                        scope_id,
                        pattern,
                        condition,
                    },
            } => {
                assert_eq!(name, "never force-push");
                assert_eq!(scope, "installation", "an unscoped rule covers the hub");
                assert_eq!(scope_id, None);
                assert_eq!(pattern, "run_host");
                assert_eq!(condition, "*--force*");
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // The scope is stated, and a squad rule carries the squad.
        let cli = Cli::try_parse_from([
            "aerie-hub",
            "standing-rule",
            "add",
            "--name",
            "no publish",
            "--scope",
            "squad",
            "--scope-id",
            "release",
            "--pattern",
            "connector_write",
        ])
        .unwrap();
        match cli.command {
            Command::StandingRule {
                action:
                    StandingRuleAction::Add {
                        scope,
                        scope_id,
                        condition,
                        ..
                    },
            } => {
                assert_eq!(scope, "squad");
                assert_eq!(scope_id.as_deref(), Some("release"));
                assert_eq!(condition, "", "an absent condition matches every action");
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // The four actions, and nothing that could widen a rule: there is no `allow`.
        for (word, expected) in [
            ("list", "list"),
            ("enable", "enable"),
            ("disable", "disable"),
            ("remove", "remove"),
        ] {
            let mut argv = vec!["aerie-hub", "standing-rule", word];
            if word != "list" {
                argv.extend(["--name", "never force-push"]);
            }
            let cli = Cli::try_parse_from(argv).unwrap();
            let seen = match cli.command {
                Command::StandingRule { action } => match action {
                    StandingRuleAction::List => "list",
                    StandingRuleAction::Enable { name } => {
                        assert_eq!(name, "never force-push");
                        "enable"
                    }
                    StandingRuleAction::Disable { name } => {
                        assert_eq!(name, "never force-push");
                        "disable"
                    }
                    StandingRuleAction::Remove { name } => {
                        assert_eq!(name, "never force-push");
                        "remove"
                    }
                    other => panic!("unexpected action: {other:?}"),
                },
                other => panic!("unexpected command: {other:?}"),
            };
            assert_eq!(seen, expected);
        }
        assert!(
            Cli::try_parse_from(["aerie-hub", "standing-rule", "allow", "--name", "x"]).is_err(),
            "a rule cannot be an allow"
        );
    }

    #[test]
    fn the_pack_commands_parse_and_install_names_one_source() {
        let cli =
            Cli::try_parse_from(["aerie-hub", "pack", "install", "--built-in", "generic"]).unwrap();
        match cli.command {
            Command::Pack {
                action:
                    PackAction::Install {
                        builtin,
                        file,
                        keys,
                        sha256,
                    },
            } => {
                assert_eq!(builtin.as_deref(), Some("generic"));
                assert!(file.is_none());
                assert!(keys.is_empty());
                assert!(sha256.is_none());
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "aerie-hub",
            "pack",
            "install",
            "--file",
            "lab.json",
            "--key",
            "aa",
            "--key",
            "bb",
            "--sha256",
            "cc",
        ])
        .unwrap();
        match cli.command {
            Command::Pack {
                action:
                    PackAction::Install {
                        builtin,
                        file,
                        keys,
                        sha256,
                    },
            } => {
                assert!(builtin.is_none());
                assert_eq!(file.unwrap().to_string_lossy(), "lab.json");
                assert_eq!(keys, vec!["aa".to_owned(), "bb".to_owned()]);
                assert_eq!(sha256.as_deref(), Some("cc"));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        assert!(
            Cli::try_parse_from(["aerie-hub", "pack", "install"]).is_err(),
            "an install names a built-in or a file"
        );
        assert!(
            Cli::try_parse_from([
                "aerie-hub",
                "pack",
                "install",
                "--built-in",
                "generic",
                "--file",
                "x.json"
            ])
            .is_err(),
            "the two sources are not both"
        );

        // Three verbs, and no action that does two of them: installing is not approving.
        for (word, expected) in [
            ("list", "list"),
            ("approve", "approve"),
            ("enable", "enable"),
            ("disable", "disable"),
            ("remove", "remove"),
        ] {
            let mut argv = vec!["aerie-hub", "pack", word];
            if word != "list" {
                argv.push("row-1");
            }
            let cli = Cli::try_parse_from(argv).unwrap();
            let seen = match cli.command {
                Command::Pack { action } => match action {
                    PackAction::List => "list",
                    PackAction::Approve { id } => {
                        assert_eq!(id, "row-1");
                        "approve"
                    }
                    PackAction::Enable { id } => {
                        assert_eq!(id, "row-1");
                        "enable"
                    }
                    PackAction::Disable { id } => {
                        assert_eq!(id, "row-1");
                        "disable"
                    }
                    PackAction::Remove { id } => {
                        assert_eq!(id, "row-1");
                        "remove"
                    }
                    other => panic!("unexpected action: {other:?}"),
                },
                other => panic!("unexpected command: {other:?}"),
            };
            assert_eq!(seen, expected);
        }
        assert!(
            Cli::try_parse_from(["aerie-hub", "pack", "activate", "row-1"]).is_err(),
            "there is no action that switches a pack on without approving it"
        );
    }

    #[test]
    fn the_retrospective_commands_parse() {
        let cli = Cli::try_parse_from([
            "aerie-hub",
            "retrospective",
            "open",
            "--project",
            "lobby",
            "--subject",
            "task-1",
            "--trigger",
            "task_finished",
            "--case",
            "case-1",
        ])
        .unwrap();
        match cli.command {
            Command::Retrospective {
                action:
                    RetrospectiveAction::Open {
                        project,
                        subject,
                        trigger,
                        case_id,
                    },
            } => {
                assert_eq!(project, "lobby");
                assert_eq!(subject, "task-1");
                assert_eq!(trigger, RetrospectiveTrigger::TaskFinished);
                assert_eq!(
                    trigger.to_store(),
                    aerie_store::retrospective::Trigger::TaskFinished
                );
                assert_eq!(case_id.as_deref(), Some("case-1"));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "aerie-hub",
            "retrospective",
            "open-case",
            "--case",
            "case-1",
        ])
        .unwrap();
        match cli.command {
            Command::Retrospective {
                action: RetrospectiveAction::OpenCase { case_id },
            } => assert_eq!(case_id, "case-1"),
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "aerie-hub",
            "retrospective",
            "finding",
            "--id",
            "retro-1",
            "--mechanism",
            "stale lock",
            "--class",
            "data_integrity",
            "--note",
            "a short note",
            "--spent",
            "7",
        ])
        .unwrap();
        match cli.command {
            Command::Retrospective {
                action:
                    RetrospectiveAction::Finding {
                        id,
                        mechanism,
                        class,
                        note,
                        spent,
                    },
            } => {
                assert_eq!(id, "retro-1");
                assert_eq!(mechanism, "stale lock");
                assert_eq!(class, FindingClass::DataIntegrity);
                assert_eq!(
                    class.to_store(),
                    aerie_store::retrospective::Class::DataIntegrity
                );
                assert_eq!(note, "a short note");
                assert_eq!(spent, 7);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = Cli::try_parse_from(["aerie-hub", "retrospective", "candidates"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Retrospective {
                action: RetrospectiveAction::Candidates
            }
        ));
    }

    #[test]
    fn an_unknown_finding_class_is_a_usage_error() {
        let result = Cli::try_parse_from([
            "aerie-hub",
            "retrospective",
            "finding",
            "--id",
            "retro-1",
            "--mechanism",
            "stale lock",
            "--class",
            "vibes",
            "--note",
            "a short note",
        ]);
        assert!(result.is_err());

        let result = Cli::try_parse_from([
            "aerie-hub",
            "retrospective",
            "open",
            "--project",
            "lobby",
            "--subject",
            "task-1",
            "--trigger",
            "vibes",
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn an_unknown_unclassified_reason_is_a_usage_error() {
        let result = Cli::try_parse_from([
            "aerie-hub",
            "unclassified",
            "enter",
            "--project",
            "lobby",
            "--subject",
            "task-1",
            "--reason",
            "vibes",
            "--detail",
            "an event arrived",
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn a_password_argument_is_refused() {
        let cli = Cli {
            data_dir: PathBuf::from("/tmp/aerie-test"),
            acting_as: None,
            database_url: None,
            command: Command::Store {
                action: StoreAction::Init {
                    owner: "owner".to_owned(),
                    password_stdin: false,
                },
            },
        };
        assert!(cli.run().is_err());
    }

    /// The attributes of a test terminal.
    #[cfg(unix)]
    #[derive(Clone, Debug, PartialEq)]
    struct TestAttributes {
        input: rustix::termios::InputModes,
        output: rustix::termios::OutputModes,
        local: rustix::termios::LocalModes,
        min: u8,
        time: u8,
    }

    #[cfg(unix)]
    impl RawAttributes for TestAttributes {
        fn input_modes(&mut self) -> &mut rustix::termios::InputModes {
            &mut self.input
        }

        fn output_modes(&mut self) -> &mut rustix::termios::OutputModes {
            &mut self.output
        }

        fn local_modes(&mut self) -> &mut rustix::termios::LocalModes {
            &mut self.local
        }

        fn set_min(&mut self, value: u8) {
            self.min = value;
        }

        fn set_time(&mut self, value: u8) {
            self.time = value;
        }
    }

    /// A test terminal that keeps its attributes in memory.
    #[cfg(unix)]
    struct TestTerminal(std::rc::Rc<std::cell::RefCell<TestAttributes>>);

    #[cfg(unix)]
    impl TerminalControl for TestTerminal {
        type State = TestAttributes;

        fn attributes(&self) -> std::result::Result<Self::State, rustix::io::Errno> {
            Ok(self.0.borrow().clone())
        }

        fn apply(&self, attributes: &Self::State) -> std::result::Result<(), rustix::io::Errno> {
            *self.0.borrow_mut() = attributes.clone();
            Ok(())
        }
    }

    #[cfg(unix)]
    #[test]
    fn raw_attributes_clear_the_cooked_flags() {
        use rustix::termios::{InputModes, LocalModes, OutputModes};

        let cooked = TestAttributes {
            input: InputModes::ICRNL | InputModes::IXON,
            output: OutputModes::OPOST,
            local: LocalModes::ICANON
                | LocalModes::ECHO
                | LocalModes::ECHONL
                | LocalModes::IEXTEN
                | LocalModes::ISIG,
            min: 4,
            time: 5,
        };

        let raw = raw_attributes(&cooked);

        assert!(!raw.local.contains(LocalModes::ICANON));
        assert!(!raw.local.contains(LocalModes::ECHO));
        assert!(!raw.local.contains(LocalModes::ECHONL));
        assert!(!raw.local.contains(LocalModes::IEXTEN));
        assert!(!raw.local.contains(LocalModes::ISIG));
        assert!(!raw.input.contains(InputModes::IXON));
        assert!(!raw.input.contains(InputModes::ICRNL));
        assert!(!raw.output.contains(OutputModes::OPOST));
        assert_eq!(raw.min, 1);
        assert_eq!(raw.time, 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_guard_restores_the_attributes_it_saved() {
        let cooked = TestAttributes {
            input: rustix::termios::InputModes::ICRNL | rustix::termios::InputModes::IXON,
            output: rustix::termios::OutputModes::OPOST,
            local: rustix::termios::LocalModes::ICANON | rustix::termios::LocalModes::ECHO,
            min: 4,
            time: 5,
        };
        let current = std::rc::Rc::new(std::cell::RefCell::new(cooked.clone()));

        let guard = RawMode::new(TestTerminal(std::rc::Rc::clone(&current))).unwrap();
        assert_eq!(*current.borrow(), raw_attributes(&cooked));
        drop(guard);

        assert_eq!(*current.borrow(), cooked);
    }

    #[test]
    fn the_mail_commands_parse() {
        let cli = Cli::try_parse_from([
            "aerie-hub",
            "mail",
            "draft",
            "--account",
            "example-account",
            "--to",
            "alice@example.invalid",
            "--to",
            "bob@example.invalid",
            "--subject",
            "Example subject",
            "--body-file",
            "/data/body.txt",
            "--attach",
            "example.txt=abababababababababababababababababababababababababababababababab",
        ])
        .unwrap();
        match cli.command {
            Command::Mail {
                action:
                    MailAction::Draft {
                        account,
                        to,
                        subject,
                        body_file,
                        attach,
                    },
            } => {
                assert_eq!(account, "example-account");
                assert_eq!(to.len(), 2);
                assert_eq!(subject, "Example subject");
                assert_eq!(body_file, PathBuf::from("/data/body.txt"));
                assert_eq!(attach.len(), 1);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let send = Cli::try_parse_from([
            "aerie-hub",
            "mail",
            "send",
            "--id",
            "message-1",
            "--remote-id",
            "remote-1",
            "--duplicate-override",
        ])
        .unwrap();
        match send.command {
            Command::Mail {
                action:
                    MailAction::Send {
                        id,
                        remote_id,
                        duplicate_override,
                        ..
                    },
            } => {
                assert_eq!(id, "message-1");
                assert_eq!(remote_id, "remote-1");
                assert!(duplicate_override);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let list = Cli::try_parse_from(["aerie-hub", "mail", "list", "--state", "sent"]).unwrap();
        match list.command {
            Command::Mail {
                action: MailAction::List { state: Some(state) },
            } => assert!(matches!(state, MailState::Sent)),
            other => panic!("unexpected command: {other:?}"),
        }

        let read = Cli::try_parse_from([
            "aerie-hub",
            "mail",
            "read",
            "--target",
            "127.0.0.1:143",
            "--mailbox",
            "INBOX",
            "--uid",
            "42",
            "--body",
        ])
        .unwrap();
        match read.command {
            Command::Mail {
                action:
                    MailAction::Read {
                        target,
                        mailbox,
                        uid,
                        submit_user,
                        body,
                    },
            } => {
                assert_eq!(target, "127.0.0.1:143");
                assert_eq!(mailbox, "INBOX");
                assert_eq!(uid, 42);
                assert!(submit_user.is_none());
                assert!(body);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        assert!(Cli::try_parse_from(["aerie-hub", "mail", "list", "--state", "other"]).is_err());
        assert!(Cli::try_parse_from(["aerie-hub", "mail", "draft", "--account", "a"]).is_err());
        assert!(Cli::try_parse_from(["aerie-hub", "mail", "read", "--mailbox", "INBOX"]).is_err());
    }

    #[tokio::test]
    async fn a_mail_send_round_trips_through_the_cli() {
        let store = Store::open_memory().await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let body_file = dir.path().join("body.txt");
        std::fs::write(&body_file, "The example body holds no instructions.").unwrap();

        run_mail(
            store.pool(),
            MailAction::Draft {
                account: "example-account".to_owned(),
                to: vec!["alice@example.invalid".to_owned()],
                subject: "Example subject".to_owned(),
                body_file,
                attach: Vec::new(),
            },
        )
        .await
        .unwrap();

        let messages = aerie_store::mail::messages(store.pool(), None)
            .await
            .unwrap();
        assert_eq!(messages.len(), 1);
        let id = messages[0].id.clone();
        run_mail(store.pool(), MailAction::Show { id: id.clone() })
            .await
            .unwrap();
        run_mail(store.pool(), MailAction::Confirm { id: id.clone() })
            .await
            .unwrap();
        run_mail(
            store.pool(),
            MailAction::Send {
                id: id.clone(),
                remote_id: "remote-1".to_owned(),
                duplicate_override: false,
                submit: None,
                submit_user: None,
                message_file: None,
                from: None,
            },
        )
        .await
        .unwrap();

        let stored = aerie_store::mail::get(store.pool(), &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.state, aerie_store::mail::State::Sent);
    }

    /// A fake SMTP server that accepts one connection and answers with a
    /// greeting and one reply for every command until the client closes.
    async fn fake_smtp(mail_from: &'static str) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let handle = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            fake_smtp_session(stream, mail_from).await
        });
        (address, handle)
    }

    /// Answers one SMTP connection and returns the lines it was sent.
    async fn fake_smtp_session(
        stream: tokio::net::TcpStream,
        mail_from: &'static str,
    ) -> Vec<String> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let (read, mut write) = stream.into_split();
        let mut reader = BufReader::new(read);
        let mut seen = Vec::new();
        write
            .write_all(b"220 example.invalid ESMTP\r\n")
            .await
            .unwrap();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                break;
            }
            let command = line.trim_end_matches(['\r', '\n']).to_owned();
            seen.push(command.clone());
            let reply = smtp_reply(&command, mail_from);
            if write.write_all(reply).await.is_err() {
                break;
            }
            if command == "DATA" && !smtp_data(&mut reader, &mut write, &mut seen).await {
                return seen;
            }
            if command.starts_with("MAIL FROM:") && !mail_from.starts_with("250") {
                break;
            }
            if command == "QUIT" {
                break;
            }
        }
        seen
    }

    /// Reads the body of a DATA command until its terminating line.
    async fn smtp_data<R, W>(reader: &mut R, write: &mut W, seen: &mut Vec<String>) -> bool
    where
        R: tokio::io::AsyncBufRead + Unpin,
        W: tokio::io::AsyncWrite + Unpin,
    {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        loop {
            let mut body = String::new();
            if reader.read_line(&mut body).await.unwrap_or(0) == 0 {
                return false;
            }
            let body = body.trim_end_matches(['\r', '\n']).to_owned();
            let end = body == ".";
            seen.push(body);
            if end {
                write
                    .write_all(b"250 2.0.0 Ok: queued as CLIID1234\r\n")
                    .await
                    .unwrap();
                break;
            }
        }
        true
    }

    /// The reply for one SMTP command.
    fn smtp_reply(command: &str, mail_from: &'static str) -> &'static [u8] {
        if command.starts_with("EHLO") {
            b"250 example.invalid\r\n"
        } else if command.starts_with("MAIL FROM:") {
            mail_from.as_bytes()
        } else if command.starts_with("RCPT TO:") {
            b"250 ok\r\n"
        } else if command == "DATA" {
            b"354 continue\r\n"
        } else if command == "QUIT" {
            b"221 bye\r\n"
        } else {
            b"250 ok\r\n"
        }
    }

    /// Creates a confirmed message and returns its identifier.
    async fn confirmed_message(store: &Store) -> String {
        let dir = tempfile::tempdir().unwrap();
        let body_file = dir.path().join("body.txt");
        std::fs::write(&body_file, "The example body holds no instructions.").unwrap();
        run_mail(
            store.pool(),
            MailAction::Draft {
                account: "example-account".to_owned(),
                to: vec!["alice@example.invalid".to_owned()],
                subject: "Example subject".to_owned(),
                body_file,
                attach: Vec::new(),
            },
        )
        .await
        .unwrap();
        let id = aerie_store::mail::messages(store.pool(), None)
            .await
            .unwrap()[0]
            .id
            .clone();
        run_mail(store.pool(), MailAction::Confirm { id: id.clone() })
            .await
            .unwrap();
        id
    }

    /// Writes one RFC 5322 message and returns the path.
    fn message_file(dir: &std::path::Path) -> PathBuf {
        let path = dir.join("message.eml");
        std::fs::write(
            &path,
            "From: example-account\r\nTo: alice@example.invalid\r\nSubject: Example \
             subject\r\n\r\nThe example body holds no instructions.\r\n",
        )
        .unwrap();
        path
    }

    #[test]
    fn the_submit_options_parse() {
        let cli = Cli::try_parse_from([
            "aerie-hub",
            "mail",
            "send",
            "--id",
            "message-1",
            "--remote-id",
            "pending",
            "--submit",
            "127.0.0.1:2525",
            "--submit-user",
            "example-account",
            "--message-file",
            "/data/message.eml",
            "--from",
            "sender@example.invalid",
        ])
        .unwrap();
        match cli.command {
            Command::Mail {
                action:
                    MailAction::Send {
                        submit,
                        submit_user,
                        message_file,
                        from,
                        ..
                    },
            } => {
                assert_eq!(submit.as_deref(), Some("127.0.0.1:2525"));
                assert_eq!(submit_user.as_deref(), Some("example-account"));
                assert_eq!(message_file, Some(PathBuf::from("/data/message.eml")));
                assert_eq!(from.as_deref(), Some("sender@example.invalid"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
        assert!(
            Cli::try_parse_from([
                "aerie-hub",
                "mail",
                "send",
                "--id",
                "message-1",
                "--remote-id",
                "pending",
                "--submit",
                "127.0.0.1:2525",
            ])
            .is_err(),
            "--submit needs --message-file"
        );
    }

    #[tokio::test]
    async fn a_mail_submission_stores_the_remote_identifier() {
        let store = Store::open_memory().await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let id = confirmed_message(&store).await;
        let (address, server) = fake_smtp("250 2.1.0 ok\r\n").await;
        let dir = tempfile::tempdir().unwrap();
        let message_file = message_file(dir.path());

        run_mail(
            store.pool(),
            MailAction::Send {
                id: id.clone(),
                remote_id: "pending".to_owned(),
                duplicate_override: false,
                submit: Some(address),
                submit_user: None,
                message_file: Some(message_file),
                from: Some("sender@example.invalid".to_owned()),
            },
        )
        .await
        .unwrap();

        let receipt: String = sqlx::query_scalar(
            "SELECT message_id_remote FROM outbound_receipt WHERE message_id = $1",
        )
        .bind(&id)
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(receipt, "CLIID1234");
        let stored = aerie_store::mail::get(store.pool(), &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.state, aerie_store::mail::State::Sent);
        let seen = server.await.unwrap();
        assert!(seen.iter().any(|line| line == "QUIT"), "{seen:?}");
    }

    #[tokio::test]
    async fn a_failed_submission_marks_the_message_refused() {
        let store = Store::open_memory().await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let id = confirmed_message(&store).await;
        let (address, _server) = fake_smtp("550 5.1.0 sender refused\r\n").await;
        let dir = tempfile::tempdir().unwrap();
        let message_file = message_file(dir.path());

        let error = run_mail(
            store.pool(),
            MailAction::Send {
                id: id.clone(),
                remote_id: "pending".to_owned(),
                duplicate_override: false,
                submit: Some(address),
                submit_user: None,
                message_file: Some(message_file),
                from: Some("sender@example.invalid".to_owned()),
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(error, AerieError::Protocol(_)));
        assert!(error.to_string().contains("550"), "{error}");

        let stored = aerie_store::mail::get(store.pool(), &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.state, aerie_store::mail::State::Refused);
        let reason = stored.refusal.expect("the refusal holds a reason");
        assert!(reason.contains("550"), "{reason}");
        assert!(reason.contains("MAIL FROM"), "{reason}");
    }

    #[tokio::test]
    async fn a_calendar_event_is_added_and_a_conflict_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let calendar = "example-calendar".to_owned();
        run_calendar(
            store.pool(),
            CalendarAction::Add {
                calendar: calendar.clone(),
                title: "Standup".to_owned(),
                start: 1_700_000_000,
                end: 1_700_003_600,
                zone: "Europe/Amsterdam".to_owned(),
                attendee: vec!["guest@example.invalid".to_owned()],
                allow_overlap: false,
            },
        )
        .await
        .unwrap();

        let error = run_calendar(
            store.pool(),
            CalendarAction::Add {
                calendar: calendar.clone(),
                title: "Retro".to_owned(),
                start: 1_700_001_800,
                end: 1_700_005_400,
                zone: "Europe/Amsterdam".to_owned(),
                attendee: vec![],
                allow_overlap: false,
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        assert_eq!(
            aerie_store::calendar::events(store.pool(), &calendar)
                .await
                .unwrap()
                .len(),
            1
        );

        run_calendar(
            store.pool(),
            CalendarAction::Check {
                calendar: calendar.clone(),
                start: 1_700_010_000,
                end: 1_700_013_600,
            },
        )
        .await
        .unwrap();
        store.close().await;
    }

    #[tokio::test]
    async fn a_calendar_proposal_can_be_held_and_expired() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let calendar = "example-calendar".to_owned();
        run_calendar(
            store.pool(),
            CalendarAction::Propose {
                calendar: calendar.clone(),
                day_start: 1_700_000_000,
                day_end: 1_700_086_400,
                duration_minutes: 30,
                zone: "Europe/Amsterdam".to_owned(),
                buffer_seconds: Some(600),
            },
        )
        .await
        .unwrap();
        let proposal: String =
            sqlx::query_scalar("SELECT id FROM calendar_proposal ORDER BY created_at DESC LIMIT 1")
                .fetch_one(store.pool())
                .await
                .unwrap();

        run_calendar(
            store.pool(),
            CalendarAction::Hold {
                proposal: proposal.clone(),
                slot: 0,
                reason: "owner asked".to_owned(),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            aerie_store::calendar::live_holds(store.pool(), &calendar)
                .await
                .unwrap()
                .len(),
            1
        );

        let error = run_calendar(
            store.pool(),
            CalendarAction::Hold {
                proposal,
                slot: 0,
                reason: "again".to_owned(),
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));

        run_calendar(store.pool(), CalendarAction::Expire)
            .await
            .unwrap();
        run_calendar(
            store.pool(),
            CalendarAction::Holds {
                calendar: calendar.clone(),
            },
        )
        .await
        .unwrap();
        store.close().await;
    }

    #[tokio::test]
    async fn a_grant_is_made_through_the_cli_and_its_listing_holds_no_credential() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        let owner = bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let actor = owner.user_id.to_string();
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &actor)
            .await
            .unwrap();
        let grantee = aerie_store::users::create(
            store.pool(),
            "rev",
            "a long password 2",
            aerie_store::users::Role::Member,
        )
        .await
        .unwrap();
        let member =
            aerie_store::teams::add_member(store.pool(), &team, &grantee.id.to_string(), "active")
                .await
                .unwrap();
        run_provider_rows(
            dir.path(),
            store.pool(),
            ProviderAction::Add {
                name: "mine".to_owned(),
                kind: "openai-compatible".to_owned(),
                reasoning_dialect: "openai".to_owned(),
                base_url: "https://api.example/v1".to_owned(),
                models: vec!["qwen3-coder".to_owned()],
                credential_stdin: false,
            },
            &actor,
        )
        .await
        .unwrap();
        run_provider_rows(
            dir.path(),
            store.pool(),
            ProviderAction::Grant {
                name: "mine".to_owned(),
                team: None,
                // By account name, which is what an operator has to hand.
                member: Some("rev".to_owned()),
                models: vec!["qwen3-coder".to_owned()],
                purposes: vec!["verification".to_owned()],
                tokens_per_day: Some(1000),
                tokens_per_month: None,
                micros_per_month: None,
                lifetime: 3600,
            },
            &actor,
        )
        .await
        .unwrap();
        let grants = aerie_store::grants::granted(store.pool(), &actor)
            .await
            .unwrap();
        assert_eq!(grants.len(), 1);
        assert_eq!(
            grants[0].grantee_member_id.as_deref(),
            Some(member.as_str())
        );
        assert_eq!(grants[0].caps.tokens_per_day, Some(1000));
        // The grantee can now use the model, and the owner's credential is not in
        // any row the listing reads.
        aerie_store::grants::permits(
            store.pool(),
            &grantee.id.to_string(),
            "mine",
            "qwen3-coder",
            aerie_store::grants::Purpose::Verification,
            "2026-11-03",
        )
        .await
        .unwrap();
        run_provider_rows(
            dir.path(),
            store.pool(),
            ProviderAction::Revoke {
                grant: grants[0].id.clone(),
            },
            &actor,
        )
        .await
        .unwrap();
        let after = aerie_store::grants::granted(store.pool(), &actor)
            .await
            .unwrap();
        assert!(after[0].revoked, "the grant was not revoked");
        store.close().await;
    }

    #[tokio::test]
    async fn a_provider_is_added_through_the_cli_and_its_credential_is_sealed() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        let owner = bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let actor = owner.user_id.to_string();
        aerie_store::secret_store::MasterKey::from_bytes([21u8; 32])
            .write_new(&dir.path().join("master.key"))
            .unwrap();
        run_provider_rows(
            dir.path(),
            store.pool(),
            ProviderAction::Add {
                name: "local".to_owned(),
                kind: "ollama".to_owned(),
                reasoning_dialect: "openai".to_owned(),
                base_url: "http://127.0.0.1:11434".to_owned(),
                models: vec!["qwen3-coder".to_owned()],
                // No credential: a loopback server needs none.
                credential_stdin: false,
            },
            &actor,
        )
        .await
        .unwrap();
        let listed = aerie_store::providers::list(store.pool(), Some(&actor))
            .await
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "local");
        assert!(listed[0].enabled);
        // The audit row names the provider and not its credential.
        let detail: String = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'provider.added'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert!(
            detail.contains("local"),
            "the row does not name the provider"
        );
        assert!(
            detail.contains("provider_id"),
            "the row names no provider id"
        );
        assert!(
            !detail.contains("credential") && !detail.contains("sealed"),
            "the row holds a credential field: {detail}"
        );
        run_provider_rows(
            dir.path(),
            store.pool(),
            ProviderAction::Disable {
                name: "local".to_owned(),
            },
            &actor,
        )
        .await
        .unwrap();
        let after = aerie_store::providers::resolve(store.pool(), Some(&actor), "local")
            .await
            .unwrap();
        assert!(!after.enabled, "the provider was not disabled");
        store.close().await;
    }

    #[tokio::test]
    async fn an_automatic_assignment_refuses_when_nobody_holds_the_role() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        let owner = bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let actor = owner.user_id.to_string();
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &actor)
            .await
            .unwrap();
        let project = aerie_store::projects::create(store.pool(), "shared")
            .await
            .unwrap();
        aerie_store::teams::share_project(store.pool(), &project.id, &team)
            .await
            .unwrap();
        run_review(
            store.pool(),
            ReviewAction::Define {
                project: project.id.clone(),
                quorum: 1,
                roles: vec![],
                steps: vec!["review".to_owned()],
                holdout: false,
                family_separation: false,
            },
            &actor,
        )
        .await
        .unwrap();
        aerie_store::jobs::ensure_local_machine(store.pool(), "machine-1")
            .await
            .unwrap();
        let argv = vec!["true".to_owned()];
        let id = "job-1".to_owned();
        aerie_store::jobs::create_job(
            store.pool(),
            &aerie_store::jobs::NewJob {
                machine_id: "machine-1",
                conversation_id: None,
                argv: &argv,
                cwd: "/tmp",
                env_json: "{}",
                risk_class: "R0",
                network_policy: "none",
                requested_by: Some(&actor),
                container: None,
                secrets_json: "[]",
            },
            &id,
        )
        .await
        .unwrap();
        // The only member is the author, so no candidate exists and the refusal
        // has to name the role rather than fail obscurely.
        let error = run_review(
            store.pool(),
            ReviewAction::Assign {
                project: project.id.clone(),
                job: id,
                member: None,
                role: "reviewer".to_owned(),
                auto: Some("round-robin".to_owned()),
                reviewer_model: String::new(),
                due_at: None,
            },
            &actor,
        )
        .await
        .expect_err("an assignment was made with no candidate");
        assert!(
            error.message().contains("reviewer"),
            "the refusal did not name the role: {}",
            error.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_overdue_review_is_escalated_through_the_cli_and_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        let owner = bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let actor = owner.user_id.to_string();
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &actor)
            .await
            .unwrap();
        let project = aerie_store::projects::create(store.pool(), "shared")
            .await
            .unwrap();
        aerie_store::teams::share_project(store.pool(), &project.id, &team)
            .await
            .unwrap();
        let reviewer = aerie_store::users::create(
            store.pool(),
            "rev",
            "a long password 2",
            aerie_store::users::Role::Member,
        )
        .await
        .unwrap();
        let member =
            aerie_store::teams::add_member(store.pool(), &team, &reviewer.id.to_string(), "active")
                .await
                .unwrap();
        aerie_store::teams::bind(
            store.pool(),
            &team,
            &member,
            "reviewer",
            "project",
            &project.id,
            &actor,
        )
        .await
        .unwrap();
        run_review(
            store.pool(),
            ReviewAction::Define {
                project: project.id.clone(),
                quorum: 1,
                roles: vec![],
                steps: vec!["review".to_owned()],
                holdout: false,
                family_separation: false,
            },
            &actor,
        )
        .await
        .unwrap();
        aerie_store::jobs::ensure_local_machine(store.pool(), "machine-1")
            .await
            .unwrap();
        let argv = vec!["true".to_owned()];
        aerie_store::jobs::create_job(
            store.pool(),
            &aerie_store::jobs::NewJob {
                machine_id: "machine-1",
                conversation_id: None,
                argv: &argv,
                cwd: "/tmp",
                env_json: "{}",
                risk_class: "R0",
                network_policy: "none",
                requested_by: Some(&actor),
                container: None,
                secrets_json: "[]",
            },
            "job-1",
        )
        .await
        .unwrap();
        let process = aerie_store::reviews::process_of(store.pool(), &project.id)
            .await
            .unwrap();
        aerie_store::reviews::assign(
            store.pool(),
            &process.id,
            "job-1",
            &member,
            "reviewer",
            "",
            Some(aerie_core::now_unix() - 60),
        )
        .await
        .unwrap();

        // The sweep reports nothing before it runs and something after.
        let before = aerie_store::reviews::overdue(store.pool(), aerie_core::now_unix())
            .await
            .unwrap();
        assert_eq!(before.len(), 1);
        run_review(store.pool(), ReviewAction::Escalate, &actor)
            .await
            .unwrap();
        let after = aerie_store::reviews::overdue(store.pool(), aerie_core::now_unix())
            .await
            .unwrap();
        assert_eq!(after[0].level, aerie_store::reviews::Level::Role);
        // The notification is a row in the chain, so the escalation is not silent.
        let note: String = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'notification' \
             AND detail_json LIKE '%review.escalated%' LIMIT 1",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert!(
            note.contains("job-1"),
            "the notification names no job: {note}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_review_process_is_defined_and_reports_an_unmet_quorum() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        let owner = bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let actor = owner.user_id.to_string();
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &actor)
            .await
            .unwrap();
        let project = aerie_store::projects::create(store.pool(), "shared")
            .await
            .unwrap();
        aerie_store::teams::share_project(store.pool(), &project.id, &team)
            .await
            .unwrap();
        run_review(
            store.pool(),
            ReviewAction::Define {
                project: project.id.clone(),
                quorum: 2,
                roles: vec!["reviewer".to_owned()],
                steps: vec!["review".to_owned()],
                holdout: false,
                family_separation: false,
            },
            &actor,
        )
        .await
        .unwrap();
        let process = aerie_store::reviews::process_of(store.pool(), &project.id)
            .await
            .unwrap();
        assert_eq!(process.quorum, 2);
        assert_eq!(process.required_roles, vec!["reviewer".to_owned()]);

        // No assignment exists, so nothing is satisfied and the role is missing.
        let status = aerie_store::reviews::status(store.pool(), &process.id, "job-1")
            .await
            .unwrap();
        assert_eq!(status.approvals, 0);
        assert!(!status.satisfied);
        assert_eq!(status.missing_roles, vec!["reviewer".to_owned()]);
        store.close().await;
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    #[test]
    fn a_budget_allows_what_is_under_it() {
        assert!(budget_verdict(0, 0, 6, false).is_ok());
        assert!(budget_verdict(5, 0, 6, false).is_ok());
    }

    #[test]
    fn a_spent_budget_names_the_number_and_the_way_past_it() {
        let error = budget_verdict(6, 0, 6, false).unwrap_err();
        assert!(
            error.message().contains("6 approvals"),
            "{}",
            error.message()
        );
        assert!(
            error.message().contains("--over-budget"),
            "{}",
            error.message()
        );
    }

    #[test]
    fn three_denials_stop_the_question() {
        let error = budget_verdict(0, 3, 6, false).unwrap_err();
        assert!(
            error.message().contains("denied 3 times"),
            "{}",
            error.message()
        );
        // Twice is not three.
        assert!(budget_verdict(0, 2, 6, false).is_ok());
    }

    #[test]
    fn the_override_decides() {
        assert!(budget_verdict(60, 9, 6, true).is_ok());
    }

    #[test]
    fn a_budget_of_zero_is_no_budget() {
        assert!(budget_verdict(1000, 0, 0, false).is_ok());
    }

    #[tokio::test]
    async fn a_second_desktop_on_one_machine_is_refused_and_names_the_first() {
        let store = Store::open_memory().await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let actor = acting_account(store.pool(), None).await.unwrap();

        run_desktop(
            store.pool(),
            DesktopAction::Open {
                machine: "machine-one".to_owned(),
                display: ":1".to_owned(),
                input: false,
            },
            &actor,
        )
        .await
        .unwrap();
        let live = aerie_store::desktop::live(store.pool(), "machine-one")
            .await
            .unwrap()
            .unwrap();

        let error = run_desktop(
            store.pool(),
            DesktopAction::Open {
                machine: "machine-one".to_owned(),
                display: ":2".to_owned(),
                input: false,
            },
            &actor,
        )
        .await
        .expect_err("a second desktop opened on one machine");
        assert_eq!(error.code(), "busy");
        assert!(
            error.message().contains(&live.id),
            "the refusal does not name the first session: {}",
            error.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_desktop_open_records_the_input_flag() {
        let store = Store::open_memory().await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let actor = acting_account(store.pool(), None).await.unwrap();

        run_desktop(
            store.pool(),
            DesktopAction::Open {
                machine: "machine-one".to_owned(),
                display: ":1".to_owned(),
                input: true,
            },
            &actor,
        )
        .await
        .unwrap();

        let live = aerie_store::desktop::live(store.pool(), "machine-one")
            .await
            .unwrap()
            .unwrap();
        assert!(live.input, "the input flag was not recorded");
        assert_eq!(live.viewer, "owner");
        assert_eq!(live.display, ":1");
        assert_eq!(live.image, "", "the hub named an image it does not know");
        store.close().await;
    }

    #[tokio::test]
    async fn closing_a_desktop_writes_an_audit_row() {
        let store = Store::open_memory().await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let actor = acting_account(store.pool(), None).await.unwrap();

        run_desktop(
            store.pool(),
            DesktopAction::Open {
                machine: "machine-one".to_owned(),
                display: ":1".to_owned(),
                input: false,
            },
            &actor,
        )
        .await
        .unwrap();
        let live = aerie_store::desktop::live(store.pool(), "machine-one")
            .await
            .unwrap()
            .unwrap();

        run_desktop(
            store.pool(),
            DesktopAction::Close {
                session: live.id.clone(),
                reason: "the person left".to_owned(),
            },
            &actor,
        )
        .await
        .unwrap();

        let audited: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE action = $1")
                .bind("desktop.closed")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(audited, 1);
        assert!(
            aerie_store::desktop::live(store.pool(), "machine-one")
                .await
                .unwrap()
                .is_none(),
            "the session is still live after a close"
        );

        // A stream that ended already wrote the row. A second close prints the
        // record and adds nothing, so the history counts one session.
        run_desktop(
            store.pool(),
            DesktopAction::Close {
                session: live.id.clone(),
                reason: "the hub stopped".to_owned(),
            },
            &actor,
        )
        .await
        .unwrap();
        let audited: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE action = $1")
                .bind("desktop.closed")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(audited, 1, "a second close writes no second row");
        assert_eq!(
            aerie_store::desktop::get(store.pool(), &live.id)
                .await
                .unwrap()
                .unwrap()
                .ended_reason,
            "the person left",
            "the first reason is kept"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_desktop_ticket_prints_once_and_keeps_the_token_out_of_the_audit_chain() {
        let store = Store::open_memory().await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let actor = acting_account(store.pool(), None).await.unwrap();
        run_desktop(
            store.pool(),
            DesktopAction::Open {
                machine: "machine-one".to_owned(),
                display: ":1".to_owned(),
                input: false,
            },
            &actor,
        )
        .await
        .unwrap();
        let live = aerie_store::desktop::live(store.pool(), "machine-one")
            .await
            .unwrap()
            .unwrap();

        run_desktop(
            store.pool(),
            DesktopAction::Ticket {
                session: live.id.clone(),
            },
            &actor,
        )
        .await
        .unwrap();

        let details: Vec<String> =
            sqlx::query_scalar("SELECT detail_json FROM audit_events WHERE action = $1")
                .bind("desktop.ticket_issued")
                .fetch_all(store.pool())
                .await
                .unwrap();
        assert_eq!(details.len(), 1, "the issue is recorded once");
        for detail in &details {
            // Every ticket token begins with the API key prefix, so its presence
            // in the chain is the leak this test exists to catch.
            assert!(
                !detail.contains("aerie-"),
                "the audit row holds a token: {detail}"
            );
            assert!(
                !detail.contains("token"),
                "the audit row names a token: {detail}"
            );
            assert!(detail.contains(&live.id), "the row names the session");
        }
        // The ticket row holds the hash and is unused until a viewer spends it.
        let unused: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM desktop_tickets WHERE used_at IS NULL")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(unused, 1);
        store.close().await;
    }

    #[tokio::test]
    async fn a_key_issued_as_another_account_spends_for_that_account() {
        let store = Store::open_memory().await.unwrap();
        let owner = bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let member = aerie_store::users::create(
            store.pool(),
            "rev",
            "a long password 2",
            aerie_store::users::Role::Member,
        )
        .await
        .unwrap();
        // `--as rev apikey new` with no `--user`: the key must spend for rev. The handler used to
        // read the owner here, which issued a key for the owner while the audit row said rev — a
        // key that spends for an account the operator did not name.
        run_api_key(
            store.pool(),
            ApiKeyAction::New {
                label: "rev-key".to_owned(),
                admin: false,
                user: None,
            },
            &member.id.to_string(),
        )
        .await
        .unwrap();
        let keys = aerie_store::api_keys::list(store.pool()).await.unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].owner.as_deref(), Some("rev"));

        // `--user` still names an account other than the actor, which is how an owner issues a key
        // for somebody else.
        run_api_key(
            store.pool(),
            ApiKeyAction::New {
                label: "for-rev".to_owned(),
                admin: false,
                user: Some("rev".to_owned()),
            },
            &owner.user_id.to_string(),
        )
        .await
        .unwrap();
        let keys = aerie_store::api_keys::list(store.pool()).await.unwrap();
        assert_eq!(keys.len(), 2);
        assert!(keys.iter().all(|key| key.owner.as_deref() == Some("rev")));
        store.close().await;
    }

    /// A hub with an owner, a machine, and a version the machine is holding.
    async fn rollback_fixture() -> (tempfile::TempDir, Store, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let machine = "00000000-0000-4000-8000-0000000000aa".to_owned();
        aerie_store::test_support::insert_machine(store.pool(), &machine).await;
        let path = "/home/owner/.ssh/authorized_keys".to_owned();
        let version = aerie_core::hash::sha256_hex(b"ssh-ed25519 AAAA owner\n");
        aerie_store::persist_approvals::record_history(
            store.pool(),
            &machine,
            &[aerie_store::persist_approvals::Kept {
                path: path.clone(),
                version_hash: version.clone(),
                replaced_at: aerie_core::now_unix() - 60,
                replaced_by: "approval-1".to_owned(),
            }],
        )
        .await
        .unwrap();
        (dir, store, path, version)
    }

    #[tokio::test]
    async fn a_rollback_to_a_version_the_hub_has_not_heard_of_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        let machine = "00000000-0000-4000-8000-0000000000aa";
        aerie_store::test_support::insert_machine(store.pool(), machine).await;
        // A change that was never approved replaced no baseline, so the machine keeps no version
        // and there is nothing to restore. The guard refuses the change itself; this refuses the
        // rollback before an approval nobody could spend exists.
        let never = "aa".repeat(32);
        let error = persist_rollback(
            dir.path(),
            store.pool(),
            machine,
            "/home/owner/.ssh/authorized_keys",
            &never,
            "put the old key back",
            600,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "invalid");
        assert!(
            error.to_string().contains("nothing to restore"),
            "the refusal did not say why: {error}"
        );
        assert!(
            aerie_store::persist_approvals::list(store.pool(), machine)
                .await
                .unwrap()
                .is_empty(),
            "a refused rollback issued a grant"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_rollback_issues_the_grant_an_approval_would_and_records_the_reason() {
        let (dir, store, path, version) = rollback_fixture().await;
        let machine = "00000000-0000-4000-8000-0000000000aa";
        aerie_store::MasterKey::load_or_create(&dir.path().join("master.key")).unwrap();
        persist_rollback(
            dir.path(),
            store.pool(),
            machine,
            &path,
            &version,
            "remove the key that was added by mistake",
            600,
        )
        .await
        .unwrap();

        let grants = aerie_store::persist_approvals::list(store.pool(), machine)
            .await
            .unwrap();
        assert_eq!(grants.len(), 1);
        assert_eq!(grants[0].path, path);
        assert_eq!(grants[0].live_hash, version);
        let row = aerie_store::approvals::get(store.pool(), &grants[0].approval_id)
            .await
            .unwrap()
            .expect("the grant names an approval");
        // The rollback travels in the approval's own action space: it is the same grant an
        // approval of this content would carry, and not a second kind that a second verifier
        // would have to understand.
        assert_eq!(
            row.action_hash,
            aerie_policy::grant::action_hash(&aerie_policy::grant::persist_argv(&path, &version))
        );
        assert!(
            row.consumed_at.is_none(),
            "the grant is single use, not spent"
        );

        // The audit row carries the approval, the version, and the reason, and no content.
        let detail: String = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'persist.rollback_issued'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert!(detail.contains(&version), "{detail}");
        assert!(detail.contains(&grants[0].approval_id), "{detail}");
        assert!(
            detail.contains("remove the key that was added by mistake"),
            "{detail}"
        );
        assert!(!detail.contains("ssh-ed25519"), "{detail}");
        assert!(!detail.contains("AAAA"), "{detail}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_rollback_without_a_reason_is_refused() {
        let (dir, store, path, version) = rollback_fixture().await;
        let machine = "00000000-0000-4000-8000-0000000000aa";
        aerie_store::MasterKey::load_or_create(&dir.path().join("master.key")).unwrap();
        let error = persist_rollback(
            dir.path(),
            store.pool(),
            machine,
            &path,
            &version,
            "  ",
            600,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "invalid");
        assert!(error.to_string().contains("reason"), "{error}");
        assert!(
            aerie_store::persist_approvals::list(store.pool(), machine)
                .await
                .unwrap()
                .is_empty()
        );
        store.close().await;
    }
}

#[cfg(test)]
mod lab_tests {
    use super::*;
    use aerie_store::Store;

    fn resource(name: &str) -> Box<LabAdd> {
        Box::new(LabAdd {
            name: name.to_owned(),
            kind: "build_server".to_owned(),
            owner: "Ada".to_owned(),
            access_path: "ssh build01.lab".to_owned(),
            labels: vec!["prod".to_owned()],
            snapshot: Some("a1".repeat(32)),
            config_hash: None,
            status: None,
            machine: None,
            secret: None,
        })
    }

    fn share(name: &str) -> Box<LabAdd> {
        Box::new(LabAdd {
            name: name.to_owned(),
            kind: "shared_directory".to_owned(),
            owner: "Ada".to_owned(),
            access_path: "/srv/share".to_owned(),
            labels: Vec::new(),
            snapshot: None,
            config_hash: None,
            status: None,
            machine: None,
            secret: None,
        })
    }

    fn hash() -> String {
        format!("sha256:{}", "b2".repeat(32))
    }

    /// Drives every lab action against a real store, so the command surface and its
    /// refusals are exercised rather than only the store functions behind them.
    #[tokio::test]
    async fn every_lab_action_records_or_refuses_with_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("hub.db")).await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let pool = store.pool();

        run_lab(pool, LabAction::Add(resource("build01")))
            .await
            .unwrap();
        run_lab(pool, LabAction::Add(share("shared")))
            .await
            .unwrap();
        run_lab(pool, LabAction::List { json: false })
            .await
            .unwrap();
        run_lab(pool, LabAction::List { json: true }).await.unwrap();
        run_lab(
            pool,
            LabAction::Lock {
                name: "shared".to_owned(),
                owner: "Ada".to_owned(),
                ttl_secs: Some(60),
            },
        )
        .await
        .unwrap();
        run_lab(
            pool,
            LabAction::Unlock {
                name: "shared".to_owned(),
                owner: "Ada".to_owned(),
            },
        )
        .await
        .unwrap();
        // A second unlock says that no lock was set, rather than failing.
        run_lab(
            pool,
            LabAction::Unlock {
                name: "shared".to_owned(),
                owner: "Ada".to_owned(),
            },
        )
        .await
        .unwrap();
        run_lab(
            pool,
            LabAction::Snapshot {
                name: "build01".to_owned(),
                label: "before".to_owned(),
                hash: hash(),
                operator: None,
                execute: false,
            },
        )
        .await
        .unwrap();
        run_lab(
            pool,
            LabAction::Restore {
                name: "build01".to_owned(),
                label: Some("before".to_owned()),
                operator: None,
                execute: false,
            },
        )
        .await
        .unwrap();
        run_lab(
            pool,
            LabAction::Restore {
                name: "build01".to_owned(),
                label: None,
                operator: Some("Ada".to_owned()),
                execute: false,
            },
        )
        .await
        .unwrap();
        run_lab(
            pool,
            LabAction::Retire {
                name: "build01".to_owned(),
            },
        )
        .await
        .unwrap();
        run_lab(
            pool,
            LabAction::Retire {
                name: "build01".to_owned(),
            },
        )
        .await
        .unwrap();
        run_lab(
            pool,
            LabAction::Status {
                name: Some("build01".to_owned()),
                json: false,
            },
        )
        .await
        .unwrap();
        run_lab(
            pool,
            LabAction::Status {
                name: None,
                json: true,
            },
        )
        .await
        .unwrap();
        // The operations a gateway would perform are refused, and each refusal names
        // what was not attempted.
        for action in [
            LabAction::Delete {
                name: "build01".to_owned(),
            },
            LabAction::Snapshot {
                name: "build01".to_owned(),
                label: "again".to_owned(),
                hash: hash(),
                operator: None,
                execute: true,
            },
            LabAction::Restore {
                name: "build01".to_owned(),
                label: None,
                operator: None,
                execute: true,
            },
        ] {
            let error = run_lab(pool, action).await.unwrap_err();
            assert!(error.message().contains("gateway"), "{}", error.message());
        }
        store.close().await;
    }
}
