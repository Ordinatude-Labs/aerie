//! The agent listener.
//!
//! The hub never dials an agent. Every connection is outbound from the agent,
//! so a compromised network position cannot open a port that does not exist.
//!
//! The handshake is fixed:
//!
//! 1. The agent presents a credential in the `Authorization` header of the
//!    upgrade request: a one-time enrolment token, or a machine identifier and
//!    its secret.
//! 2. The agent sends `hello` with the machine facts.
//! 3. The hub enrols the machine, or verifies the secret, and refuses on any
//!    failure before it sends anything else.
//! 4. On enrolment the hub sends a receipt frame that holds the new secret, then
//!    `welcome`. A returning agent receives `welcome` only.
//! 5. The agent sends `heartbeat` frames. The hub closes a session that goes
//!    quiet for three intervals.
//!
//! Transport security is the network layer: a plaintext listener stays on
//! loopback unless the caller passes `--allow-remote`, so a plaintext port is
//! never exposed by accident. A TLS listener may bind a remote address, because
//! every agent must then present a certificate that the operator signed.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use aerie_core::{AerieError, MachineId, RequestId, Result};
use aerie_policy::{Capability, CapabilitySet};
use aerie_protocol::enrolment::EnrolmentReceipt;
use aerie_protocol::messages::{
    CertIssued, CertRenew, ContainerJob, ContainerResult, DesktopClipboard, DesktopClosed,
    DesktopFrame, DesktopInput, DesktopOpen, DesktopOpened, FileResult, Heartbeat, JobCancel,
    JobStart, Payload, PtyClose, PtyError, PtyInput, PtyOpen, PtyOpened, PtyOutput, PtyResize,
    RejectReason, Rejected, Welcome,
};
use aerie_protocol::{Envelope, PROTOCOL_VERSION};
use aerie_store::Store;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};

use crate::hub_lease::Drain;
use crate::session::{FrameRefusal, SessionRegistry};

/// The header that carries the credential.
pub const AUTH_HEADER: &str = "authorization";

/// The scheme for a one-time enrolment token.
pub const ENROL_SCHEME: &str = "Aerie-Enrol";

/// The scheme for a returning machine.
pub const MACHINE_SCHEME: &str = "Aerie";

/// How long the hub waits for the first frame.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(15);

/// How many heartbeat intervals a silent session may miss.
const MISSED_HEARTBEATS: u32 = 3;

/// How often a session looks for queued work.
const DISPATCH_INTERVAL: Duration = Duration::from_millis(200);

/// How long the hub waits for a file result from an agent.
const FILE_TIMEOUT: Duration = Duration::from_secs(30);

/// How often a draining hub asks how much work it still holds.
const DRAIN_POLL: Duration = Duration::from_millis(100);

/// The outbound frame channel of each live session, by machine identifier.
///
/// A file request comes from the admin channel, which runs in another task, so
/// it cannot borrow the socket of the session loop. The loop registers a
/// channel here and forwards every frame that the channel carries.
static FILE_CHANNELS: OnceLock<Mutex<HashMap<String, tokio::sync::mpsc::UnboundedSender<String>>>> =
    OnceLock::new();

/// One waiting request: the machine it went to and its answer channel.
type PendingAnswers<T> = Mutex<HashMap<RequestId, (String, tokio::sync::oneshot::Sender<T>)>>;

static FILE_RESULTS: OnceLock<PendingAnswers<FileResult>> = OnceLock::new();

fn file_channels() -> &'static Mutex<HashMap<String, tokio::sync::mpsc::UnboundedSender<String>>> {
    FILE_CHANNELS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn file_results() -> &'static PendingAnswers<FileResult> {
    FILE_RESULTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// How long the hub waits for a container answer from an agent.
///
/// A start runs the runtime and waits for it to write the container's identifier, so this is longer
/// than the file timeout: a slow image pull is a start that is working, not a machine that is gone.
const CONTAINER_TIMEOUT: Duration = Duration::from_secs(120);

/// The pending container answers, by request identifier.
static CONTAINER_RESULTS: OnceLock<PendingAnswers<ContainerResult>> = OnceLock::new();

fn container_results() -> &'static PendingAnswers<ContainerResult> {
    CONTAINER_RESULTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// One event from a live terminal.
// The hub command line and the admin channel carry a terminal in a later row.
// The transport plumbing is here, and its tests prove the whole path.
#[allow(dead_code)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PtyEvent {
    /// The agent opened the terminal.
    Opened,
    /// Terminal output. The bytes are in order within the terminal.
    Output(Vec<u8>),
    /// The terminal ended. Exactly one of the two fields is set.
    Ended {
        /// The exit code, when the process exited on its own.
        exit_code: Option<i32>,
        /// The refusal or failure text. Absent on a normal end.
        message: Option<String>,
    },
}

/// A live terminal on one machine.
///
/// The caller reads [`PtyEvent`] values in order. The stream closes when the
/// session closes, so a caller that waits for an event gets `None` instead of a
/// silent stop.
#[allow(dead_code)]
#[derive(Debug)]
pub struct PtyStream {
    /// The terminal identifier.
    pub terminal_id: String,
    /// The events of the terminal, in order.
    pub events: tokio::sync::mpsc::UnboundedReceiver<PtyEvent>,
}

/// One live terminal stream: the machine that owns it and its sender.
type PtyStreams = Mutex<HashMap<String, (String, tokio::sync::mpsc::UnboundedSender<PtyEvent>)>>;

/// The live terminal streams, by terminal identifier.
static PTY_STREAMS: OnceLock<PtyStreams> = OnceLock::new();

fn pty_streams() -> &'static PtyStreams {
    PTY_STREAMS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Returns the sender of one terminal, or `None` when another machine owns it.
///
/// A terminal belongs to the machine that opened it. The identifier travels in
/// the clear on the fleet link, so without this check one machine could inject
/// output into another machine's terminal, or end its stream.
fn sender_for(
    terminal_id: &str,
    machine_id: &str,
) -> Option<tokio::sync::mpsc::UnboundedSender<PtyEvent>> {
    pty_streams().lock().ok().and_then(|streams| {
        streams.get(terminal_id).and_then(|(owner, sender)| {
            if owner == machine_id {
                Some(sender.clone())
            } else {
                None
            }
        })
    })
}

/// Removes one terminal stream that a machine owns and returns its sender.
fn take_stream(
    terminal_id: &str,
    machine_id: &str,
) -> Option<tokio::sync::mpsc::UnboundedSender<PtyEvent>> {
    let mut streams = pty_streams().lock().ok()?;
    let owned = streams
        .get(terminal_id)
        .is_some_and(|(owner, _)| owner == machine_id);
    if !owned {
        return None;
    }
    streams.remove(terminal_id).map(|(_, sender)| sender)
}

/// Removes every terminal stream of one machine when its session ends.
///
/// A terminal lives inside a session. When the session closes, the agent kills
/// the terminal, so the caller must see the end of the stream instead of a
/// wait that never returns.
struct PtyStreamGuard {
    machine_id: String,
}

impl PtyStreamGuard {
    fn register(machine_id: &str) -> Self {
        Self {
            machine_id: machine_id.to_owned(),
        }
    }
}

impl Drop for PtyStreamGuard {
    fn drop(&mut self) {
        if let Ok(mut streams) = pty_streams().lock() {
            streams.retain(|_, (machine_id, _)| machine_id != &self.machine_id);
        }
    }
}

/// Opens a terminal on a live machine.
///
/// The request travels on the authenticated session of the machine. The agent
/// answers with `pty.opened`, `pty.error`, or both an output stream and
/// `pty.closed`.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the machine has no open session,
/// [`AerieError::Busy`] when a terminal with this identifier is already open,
/// and a protocol error when the frame cannot be sent.
#[allow(dead_code)]
pub async fn pty_open(machine: &str, open: PtyOpen) -> Result<PtyStream> {
    let terminal_id = open.terminal_id.clone();
    let (sender, events) = tokio::sync::mpsc::unbounded_channel();
    {
        let mut streams = pty_streams()
            .lock()
            .map_err(|_| AerieError::Internal("the terminal stream map lock".to_owned()))?;
        if streams.contains_key(&terminal_id) {
            return Err(AerieError::Busy(format!(
                "the terminal {terminal_id} is already open"
            )));
        }
        streams.insert(terminal_id.clone(), (machine.to_owned(), sender));
    }
    if let Err(error) = send_to_machine(machine, Payload::PtyOpen(open), RequestId::new()).await {
        let _ = take_stream(&terminal_id, machine);
        return Err(error);
    }
    Ok(PtyStream {
        terminal_id,
        events,
    })
}

/// Sends input to one terminal.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the machine has no open session, and a
/// protocol error when the frame cannot be sent.
#[allow(dead_code)]
pub async fn pty_input(machine: &str, terminal_id: &str, data: &[u8]) -> Result<()> {
    let payload = Payload::PtyInput(PtyInput {
        terminal_id: terminal_id.to_owned(),
        data_hex: aerie_core::hash::hex_encode(data),
    });
    send_to_machine(machine, payload, RequestId::new()).await
}

/// Resizes one terminal.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the machine has no open session, and a
/// protocol error when the frame cannot be sent.
#[allow(dead_code)]
pub async fn pty_resize(machine: &str, terminal_id: &str, cols: u16, rows: u16) -> Result<()> {
    let payload = Payload::PtyResize(PtyResize {
        terminal_id: terminal_id.to_owned(),
        cols,
        rows,
    });
    send_to_machine(machine, payload, RequestId::new()).await
}

/// Closes one terminal.
///
/// The agent sends `pty.closed` after the process ends, so the caller keeps
/// reading [`PtyEvent`] values until the end event arrives.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the machine has no open session, and a
/// protocol error when the frame cannot be sent.
#[allow(dead_code)]
pub async fn pty_close(machine: &str, terminal_id: &str) -> Result<()> {
    let payload = Payload::PtyClose(PtyClose {
        terminal_id: terminal_id.to_owned(),
    });
    send_to_machine(machine, payload, RequestId::new()).await
}

/// Hands `pty.opened` to the caller.
fn on_pty_opened(opened: &PtyOpened, machine_id: &str) {
    match sender_for(&opened.terminal_id, machine_id) {
        Some(sender) => {
            let _ = sender.send(PtyEvent::Opened);
        }
        None => {
            tracing::warn!(terminal_id = %opened.terminal_id, "unexpected terminal open; dropped");
        }
    }
}

/// Hands `pty.output` to the caller.
fn on_pty_output(output: &PtyOutput, machine_id: &str) {
    let bytes = match aerie_core::hash::hex_decode(&output.data_hex) {
        Ok(bytes) => bytes,
        Err(error) => {
            on_pty_error(
                &PtyError {
                    terminal_id: output.terminal_id.clone(),
                    message: format!("the terminal output is not hex: {error}"),
                },
                machine_id,
            );
            return;
        }
    };
    match sender_for(&output.terminal_id, machine_id) {
        Some(sender) => {
            let _ = sender.send(PtyEvent::Output(bytes));
        }
        None => {
            tracing::warn!(terminal_id = %output.terminal_id, "unexpected terminal output; dropped");
        }
    }
}

/// Hands `pty.error` to the caller and removes the stream.
fn on_pty_error(error: &PtyError, machine_id: &str) {
    if let Some(sender) = take_stream(&error.terminal_id, machine_id) {
        let _ = sender.send(PtyEvent::Ended {
            exit_code: None,
            message: Some(error.message.clone()),
        });
    } else {
        tracing::warn!(terminal_id = %error.terminal_id, message = %error.message, "unexpected terminal error; dropped");
    }
}

/// Hands `pty.closed` to the caller and removes the stream.
fn on_pty_closed(closed: &aerie_protocol::messages::PtyClosed, machine_id: &str) {
    if let Some(sender) = take_stream(&closed.terminal_id, machine_id) {
        let _ = sender.send(PtyEvent::Ended {
            exit_code: closed.exit_code,
            message: None,
        });
    } else {
        tracing::warn!(terminal_id = %closed.terminal_id, "unexpected terminal close; dropped");
    }
}

/// One event from a live desktop.
// The hub command line and the admin channel carry a desktop in a later row.
// The transport plumbing is here, and its tests prove the whole path.
#[allow(dead_code)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DesktopEvent {
    /// The agent opened the desktop, and named what it started.
    Opened {
        /// The container image the machine started.
        image: String,
        /// The display the machine claimed, as `:N`.
        display: String,
    },
    /// One image frame.
    Frame(Vec<u8>),
    /// Input that arrived from the agent.
    Input(Vec<u8>),
    /// A clipboard transfer, as the agent sent it.
    Clipboard(aerie_protocol::messages::DesktopClipboard),
    /// The desktop ended. Exactly one of the two fields is set.
    Ended {
        /// The exit code, when the container exited on its own.
        exit_code: Option<i32>,
        /// The refusal or failure text. Absent on a normal end.
        message: Option<String>,
    },
}

/// A live desktop on one machine.
///
/// The caller reads [`DesktopEvent`] values in order. The stream closes when the
/// session closes, so a caller that waits for an event gets `None` instead of a
/// silent stop.
#[allow(dead_code)]
#[derive(Debug)]
pub struct DesktopStream {
    /// The desktop session identifier.
    pub session_id: String,
    /// The events of the desktop, in order.
    pub events: tokio::sync::mpsc::UnboundedReceiver<DesktopEvent>,
}

/// One live desktop stream: the machine that owns it and its sender.
type DesktopStreams =
    Mutex<HashMap<String, (String, tokio::sync::mpsc::UnboundedSender<DesktopEvent>)>>;

/// The live desktop streams, by session identifier.
static DESKTOP_STREAMS: OnceLock<DesktopStreams> = OnceLock::new();

fn desktop_streams() -> &'static DesktopStreams {
    DESKTOP_STREAMS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Returns the sender of one desktop, or `None` when another machine owns it.
///
/// A desktop belongs to the machine that opened it, and its identifier travels
/// in the clear on the fleet link.
fn desktop_sender_for(
    session_id: &str,
    machine_id: &str,
) -> Option<tokio::sync::mpsc::UnboundedSender<DesktopEvent>> {
    desktop_streams().lock().ok().and_then(|streams| {
        streams.get(session_id).and_then(|(owner, sender)| {
            if owner == machine_id {
                Some(sender.clone())
            } else {
                None
            }
        })
    })
}

/// Removes one desktop stream that a machine owns and returns its sender.
fn take_desktop_stream(
    session_id: &str,
    machine_id: &str,
) -> Option<tokio::sync::mpsc::UnboundedSender<DesktopEvent>> {
    let mut streams = desktop_streams().lock().ok()?;
    let owned = streams
        .get(session_id)
        .is_some_and(|(owner, _)| owner == machine_id);
    if !owned {
        return None;
    }
    streams.remove(session_id).map(|(_, sender)| sender)
}

/// Removes every desktop stream of one machine when its session ends.
struct DesktopStreamGuard {
    machine_id: String,
}

impl DesktopStreamGuard {
    fn register(machine_id: &str) -> Self {
        Self {
            machine_id: machine_id.to_owned(),
        }
    }
}

impl Drop for DesktopStreamGuard {
    fn drop(&mut self) {
        if let Ok(mut streams) = desktop_streams().lock() {
            streams.retain(|_, (machine_id, _)| machine_id != &self.machine_id);
        }
    }
}

/// Opens a desktop on a live machine.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the machine has no open session,
/// [`AerieError::Busy`] when a desktop with this session identifier is already
/// open, and a protocol error when the frame cannot be sent.
#[allow(dead_code)]
pub async fn desktop_open(machine: &str, open: DesktopOpen) -> Result<DesktopStream> {
    let session_id = open.session_id.clone();
    let (sender, events) = tokio::sync::mpsc::unbounded_channel();
    {
        let mut streams = desktop_streams()
            .lock()
            .map_err(|_| AerieError::Internal("the desktop stream map lock".to_owned()))?;
        if streams.contains_key(&session_id) {
            return Err(AerieError::Busy(format!(
                "the desktop {session_id} is already open"
            )));
        }
        streams.insert(session_id.clone(), (machine.to_owned(), sender));
    }
    if let Err(error) = send_to_machine(machine, Payload::DesktopOpen(open), RequestId::new()).await
    {
        let _ = take_desktop_stream(&session_id, machine);
        return Err(error);
    }
    Ok(DesktopStream { session_id, events })
}

/// Sends one clipboard transfer to a machine.
///
/// The text travels as itself, in the message, and never as a command. A paste
/// that looks like a secret is not refused here: the session grant is the
/// protection, and the record is the evidence (ADR 0015).
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the machine has no open session, and a
/// protocol error when the message cannot be sent.
pub async fn desktop_clipboard(
    machine: &str,
    session_id: &str,
    direction: &str,
    text: &str,
) -> Result<()> {
    if direction != "in" && direction != "out" {
        return Err(AerieError::Invalid(format!(
            "a clipboard direction is `in` or `out`, not {direction}"
        )));
    }
    let payload = Payload::DesktopClipboard(DesktopClipboard {
        session_id: session_id.to_owned(),
        direction: direction.to_owned(),
        text: text.to_owned(),
        sensitive_reason: String::new(),
    });
    send_to_machine(machine, payload, RequestId::new()).await
}

/// Sends input to one desktop.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the machine has no open session, and a
/// protocol error when the frame cannot be sent.
#[allow(dead_code)]
pub async fn desktop_input(machine: &str, session_id: &str, bytes: &[u8]) -> Result<()> {
    let payload = Payload::DesktopInput(DesktopInput {
        session_id: session_id.to_owned(),
        data_hex: aerie_core::hash::hex_encode(bytes),
    });
    send_to_machine(machine, payload, RequestId::new()).await
}

/// Ends one desktop.
///
/// The protocol carries no desktop close request, so this sends `desktop.closed`
/// to the machine. The agent reads the same message as a request to end the
/// session and stop the container.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the machine has no open session, and a
/// protocol error when the frame cannot be sent.
#[allow(dead_code)]
pub async fn desktop_close(machine: &str, session_id: &str) -> Result<()> {
    let _ = take_desktop_stream(session_id, machine);
    let payload = Payload::DesktopClosed(DesktopClosed {
        session_id: session_id.to_owned(),
        exit_code: None,
        message: Some("the hub ended the desktop session".to_owned()),
    });
    send_to_machine(machine, payload, RequestId::new()).await
}

/// Hands `desktop.opened` to the caller.
fn on_desktop_opened(opened: &DesktopOpened, machine_id: &str) {
    match desktop_sender_for(&opened.session_id, machine_id) {
        Some(sender) => {
            let _ = sender.send(DesktopEvent::Opened {
                image: opened.container_image.clone(),
                display: opened.display.clone(),
            });
        }
        None => {
            tracing::warn!(session_id = %opened.session_id, "unexpected desktop open; dropped");
        }
    }
}

/// Hands `desktop.frame` to the caller.
fn on_desktop_frame(frame: &DesktopFrame, machine_id: &str) {
    let bytes = match aerie_core::hash::hex_decode(&frame.data_hex) {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!(session_id = %frame.session_id, error = %error, "the desktop frame is not hex; dropped");
            return;
        }
    };
    match desktop_sender_for(&frame.session_id, machine_id) {
        Some(sender) => {
            let _ = sender.send(DesktopEvent::Frame(bytes));
        }
        None => {
            tracing::warn!(session_id = %frame.session_id, "unexpected desktop frame; dropped");
        }
    }
}

/// Hands `desktop.input` to the caller.
fn on_desktop_input(input: &DesktopInput, machine_id: &str) {
    let bytes = match aerie_core::hash::hex_decode(&input.data_hex) {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!(session_id = %input.session_id, error = %error, "the desktop input is not hex; dropped");
            return;
        }
    };
    match desktop_sender_for(&input.session_id, machine_id) {
        Some(sender) => {
            let _ = sender.send(DesktopEvent::Input(bytes));
        }
        None => {
            tracing::warn!(session_id = %input.session_id, "unexpected desktop input; dropped");
        }
    }
}

/// Hands `desktop.clipboard` to the caller.
fn on_desktop_clipboard(clipboard: &DesktopClipboard, machine_id: &str) {
    match desktop_sender_for(&clipboard.session_id, machine_id) {
        Some(sender) => {
            let _ = sender.send(DesktopEvent::Clipboard(clipboard.clone()));
        }
        None => {
            tracing::warn!(session_id = %clipboard.session_id, "unexpected desktop clipboard; dropped");
        }
    }
}

/// Hands `desktop.closed` to the caller and removes the stream.
fn on_desktop_closed(closed: &DesktopClosed, machine_id: &str) {
    if let Some(sender) = take_desktop_stream(&closed.session_id, machine_id) {
        let _ = sender.send(DesktopEvent::Ended {
            exit_code: closed.exit_code,
            message: closed.message.clone(),
        });
    } else {
        tracing::warn!(session_id = %closed.session_id, "unexpected desktop close; dropped");
    }
}

/// Records one clipboard transfer, and never refuses the paste because of it.
///
/// The record is the control: a failed record is logged, and the message still
/// reaches the caller.
async fn record_clipboard(context: &HubContext, clipboard: &DesktopClipboard) {
    let direction = if clipboard.direction == "in" {
        aerie_store::desktop::Direction::In
    } else {
        if clipboard.direction != "out" {
            tracing::warn!(
                session_id = %clipboard.session_id,
                direction = %clipboard.direction,
                "unknown clipboard direction; recorded as out"
            );
        }
        aerie_store::desktop::Direction::Out
    };
    let reason = if clipboard.sensitive_reason.is_empty() {
        None
    } else {
        Some(clipboard.sensitive_reason.as_str())
    };
    if let Err(error) = aerie_store::desktop::record_transfer(
        context.store.pool(),
        &clipboard.session_id,
        aerie_store::desktop::Kind::Clipboard,
        direction,
        "",
        clipboard.text.as_bytes(),
        reason,
    )
    .await
    {
        tracing::warn!(
            session_id = %clipboard.session_id,
            error = %error,
            "the clipboard transfer was not recorded; the paste still goes through"
        );
    }
}

/// Removes the frame channel of a session when the session ends.
///
/// A newer session for the same machine replaces the channel. The guard removes
/// the entry only when it still owns it, so a closing session cannot remove the
/// channel of its replacement.
struct FileChannelGuard {
    machine_id: String,
    sender: tokio::sync::mpsc::UnboundedSender<String>,
}

impl FileChannelGuard {
    fn register(machine_id: &str, sender: tokio::sync::mpsc::UnboundedSender<String>) -> Self {
        if let Ok(mut channels) = file_channels().lock() {
            channels.insert(machine_id.to_owned(), sender.clone());
        }
        Self {
            machine_id: machine_id.to_owned(),
            sender,
        }
    }
}

impl Drop for FileChannelGuard {
    fn drop(&mut self) {
        if let Ok(mut channels) = file_channels().lock() {
            let owned = channels
                .get(&self.machine_id)
                .is_some_and(|sender| sender.same_channel(&self.sender));
            if owned {
                channels.remove(&self.machine_id);
            }
        }
    }
}

/// Sends one file read or write to a live machine and waits for the result.
///
/// The request travels on the authenticated session of the machine and the
/// answer is accepted only from that machine, so one host cannot answer for
/// another host's file.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the machine has no open session,
/// [`AerieError::Busy`] when the agent does not answer within 30 seconds, and a
/// protocol error when the frame cannot be sent.
pub async fn file_request(
    machine: &str,
    payload: Payload,
    request: RequestId,
) -> Result<FileResult> {
    request_answer(
        machine,
        payload,
        request,
        file_results(),
        FILE_TIMEOUT,
        "file request",
    )
    .await
}

/// Sends one container start, stop, or check to a live machine and waits for the result.
///
/// The answer is accepted only from the machine the request went to, so one host cannot answer for
/// another host's computer.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the machine has no open session, [`AerieError::Busy`] when
/// the agent does not answer within [`CONTAINER_TIMEOUT`], and a protocol error when the frame cannot
/// be sent.
pub async fn container_request(
    machine: &str,
    payload: Payload,
    request: RequestId,
) -> Result<ContainerResult> {
    request_answer(
        machine,
        payload,
        request,
        container_results(),
        CONTAINER_TIMEOUT,
        "container request",
    )
    .await
}

/// Sends one request and waits for the answer another task delivers.
async fn request_answer<T: Send + 'static>(
    machine: &str,
    payload: Payload,
    request: RequestId,
    pending: &'static PendingAnswers<T>,
    timeout: Duration,
    what: &str,
) -> Result<T> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    pending
        .lock()
        .map_err(|_| AerieError::Internal("the pending answer map lock".to_owned()))?
        .insert(request, (machine.to_owned(), sender));
    let outcome = send_to_machine(machine, payload, request).await;
    let answer = match outcome {
        Ok(()) => tokio::time::timeout(timeout, receiver).await,
        Err(error) => {
            if let Ok(mut pending) = pending.lock() {
                pending.remove(&request);
            }
            return Err(error);
        }
    };
    if let Ok(mut pending) = pending.lock() {
        pending.remove(&request);
    }
    match answer {
        Ok(Ok(result)) => Ok(result),
        Ok(Err(_)) => Err(AerieError::Protocol(format!(
            "the {what} answer channel closed"
        ))),
        Err(_) => Err(AerieError::Busy(format!(
            "the machine {machine} did not answer the {what} in {} seconds",
            timeout.as_secs()
        ))),
    }
}

/// Sends one request on the session of a machine.
async fn send_to_machine(machine: &str, payload: Payload, request: RequestId) -> Result<()> {
    let frame = Envelope {
        protocol: PROTOCOL_VERSION,
        request_id: request,
        message: payload,
    };
    let text = String::from_utf8_lossy(&frame.to_bytes()?).into_owned();
    let sender = file_channels()
        .lock()
        .map_err(|_| AerieError::Internal("the file channel map lock".to_owned()))?
        .get(machine)
        .cloned();
    let Some(sender) = sender else {
        return Err(AerieError::NotFound(format!(
            "the machine {machine} has no open session"
        )));
    };
    sender
        .send(text)
        .map_err(|_| AerieError::Protocol(format!("the session of the machine {machine} closed")))
}

/// Hands one answer to the task that waits for it.
///
/// A request that this session was not given is either late or from a machine answering for another
/// machine's work, and either way it is not delivered.
fn deliver<T>(
    pending: &PendingAnswers<T>,
    request: RequestId,
    result: T,
    machine_id: &str,
    what: &str,
) {
    let sender = pending.lock().ok().and_then(|mut pending| {
        let owner = pending.get(&request).map(|(owner, _)| owner.clone());
        match owner {
            Some(owner) if owner == machine_id => pending.remove(&request),
            _ => None,
        }
    });
    match sender {
        Some((_, sender)) => {
            let _ = sender.send(result);
        }
        None => {
            tracing::warn!(
                request_id = %request,
                machine_id = %machine_id,
                "unexpected {what} result; dropped"
            );
        }
    }
}

/// Hands one file result to the task that waits for it.
fn on_file_result(result: FileResult, machine_id: &str) {
    let request = result.request;
    deliver(file_results(), request, result, machine_id, "file");
}

/// Hands one container result to the task that waits for it.
fn on_container_result(result: ContainerResult, machine_id: &str) {
    let request = result.request;
    deliver(
        container_results(),
        request,
        result,
        machine_id,
        "container",
    );
}

/// The state that a connection needs.
#[derive(Debug)]
pub struct HubContext {
    /// The store.
    pub store: Store,
    /// The live sessions.
    pub registry: SessionRegistry,
    /// The Ed25519 approval public key, in hex, that the agent pins.
    pub approval_public_key: String,
    /// The identifier of that key, which every grant carries.
    pub approval_key_id: String,
    /// The heartbeat interval that the hub asks for.
    pub heartbeat_interval_secs: u32,
    /// The directory that holds spilled job output.
    pub spill_root: std::path::PathBuf,
    /// The data directory, which holds the admin socket that a trigger queues work
    /// through. An event trigger needs it; an empty value means no events fire.
    pub data_dir: std::path::PathBuf,
    /// The subnets that may open a direct LAN connection. An empty list keeps
    /// the existing behaviour: loopback only for plaintext, any address for TLS.
    pub allowed_subnets: Vec<Subnet>,
    /// Set once the hub starts draining.
    ///
    /// [`dispatch`] reads it, so a hub that is finishing the work it holds starts
    /// nothing new. A session that stays open to finish one job must not pull the
    /// next one from the queue.
    pub draining: std::sync::atomic::AtomicBool,
}

/// The credential that the upgrade request carried.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Credential {
    /// A one-time enrolment token and the attempt identifier of the agent.
    Enrol {
        /// The one-time token.
        token: String,
        /// The identifier that the agent keeps for every retry of this enrolment.
        attempt: String,
    },
    /// A machine identifier and its secret.
    Machine(MachineId, String),
}

impl Credential {
    /// Parses an `Authorization` header value.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the scheme is unknown or a field is
    /// missing. The reason is deliberately coarse: a caller learns that the
    /// credential is wrong, not which part.
    pub fn parse(value: &str) -> Result<Self> {
        let (scheme, rest) = value
            .split_once(' ')
            .ok_or_else(|| AerieError::Invalid("the credential is malformed".to_owned()))?;
        let rest = rest.trim();
        match scheme {
            ENROL_SCHEME => {
                let (token, attempt) = rest
                    .split_once(':')
                    .ok_or_else(|| AerieError::Invalid("the credential is malformed".to_owned()))?;
                Ok(Self::Enrol {
                    token: token.to_owned(),
                    attempt: attempt.to_owned(),
                })
            }
            MACHINE_SCHEME => {
                let (id, secret) = rest
                    .split_once(':')
                    .ok_or_else(|| AerieError::Invalid("the credential is malformed".to_owned()))?;
                let machine_id = MachineId::parse(id)?;
                Ok(Self::Machine(machine_id, secret.to_owned()))
            }
            _ => Err(AerieError::Invalid(
                "the credential is malformed".to_owned(),
            )),
        }
    }
}

/// Completes when the drain signal asks the hub to stop.
///
/// `watch::Receiver::changed` is cancel-safe, so a select that drops this future
/// on every accepted connection still sees a signal sent in between.
async fn drained(drain: &mut tokio::sync::watch::Receiver<Drain>) {
    loop {
        if *drain.borrow() != Drain::Serve {
            return;
        }
        if drain.changed().await.is_err() {
            // The sender is gone, so the signal cannot change again. Waiting
            // forever keeps this branch out of the select instead of spinning.
            std::future::pending::<()>().await;
        }
    }
}

/// How a hub that drains ends, and how long it may take.
///
/// The holder is the lease holder that dispatched the jobs this hub is finishing.
/// A caller that names no holder has nothing to wait for, which is the state of a
/// test that starts a listener alone.
#[derive(Clone, Debug, Default)]
pub struct DrainBudget {
    /// The lease holder, as the jobs this hub dispatched name it.
    pub holder: Option<String>,
    /// How long the hub may wait for the jobs it holds.
    pub grace: Duration,
}

impl DrainBudget {
    /// Returns a budget that waits for nothing.
    #[cfg(test)]
    #[must_use]
    pub fn immediate() -> Self {
        Self::default()
    }
}

/// Serves agent connections until the listener stops or the hub drains.
///
/// When `tls` is present, each accepted socket completes a TLS handshake before
/// the WebSocket upgrade runs on the encrypted stream. Without it the listener
/// stays plaintext.
///
/// `drain` is how a hub that lost its lease stops. The listener stops accepting,
/// every live session is closed, and the function returns, so the caller drops
/// the admin socket and the hub answers nothing. Refusing to serve is the point:
/// the other hub has the queue, and a stale view of it is worse than no answer.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the socket cannot be accepted. A single
/// failed connection is logged and does not stop the listener.
#[cfg(test)]
pub async fn serve(
    listener: TcpListener,
    context: Arc<HubContext>,
    tls: Option<Arc<ServerConfig>>,
) -> Result<()> {
    // A caller with nothing to drain passes no signal. The sender is dropped on
    // purpose: `drained` reads a dropped sender as "no signal will ever come".
    let (_sender, drain) = tokio::sync::watch::channel(Drain::Serve);
    serve_until(listener, context, tls, drain).await
}

/// Serves agent connections until the drain signal is set, stopping at once.
///
/// This is the form a test uses: it starts a listener and stops it, and the grace
/// a handover needs is not part of what the test is about.
///
/// # Errors
///
/// As [`serve`].
#[cfg(test)]
pub async fn serve_until(
    listener: TcpListener,
    context: Arc<HubContext>,
    tls: Option<Arc<ServerConfig>>,
    drain: tokio::sync::watch::Receiver<Drain>,
) -> Result<()> {
    serve_until_with(listener, context, tls, drain, DrainBudget::immediate()).await
}

/// Serves agent connections until the drain signal is set, then drains.
///
/// Two kinds of stop, and they are not interchangeable. [`Drain::Stop`] stops at
/// once, because a hub that lost its lease must not answer with a stale view of
/// the queue. [`Drain::Finish`] takes no new work and waits up to the budget for
/// the jobs this hub dispatched, so the work ends with an exit code instead of
/// being settled by the hub that takes over. New dispatch stops in both cases, at
/// the moment the signal is read.
///
/// # Errors
///
/// As [`serve`].
pub async fn serve_until_with(
    listener: TcpListener,
    context: Arc<HubContext>,
    tls: Option<Arc<ServerConfig>>,
    mut drain: tokio::sync::watch::Receiver<Drain>,
    budget: DrainBudget,
) -> Result<()> {
    let acceptor = tls.map(TlsAcceptor::from);
    loop {
        let (stream, peer) = tokio::select! {
            () = drained(&mut drain) => {
                let asked = *drain.borrow();
                context
                    .draining
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                let held = if asked == Drain::Finish {
                    finish_held(&context, &budget).await
                } else {
                    0
                };
                let closed = context.registry.close_all().unwrap_or_default();
                tracing::warn!(
                    closed,
                    held,
                    asked = ?asked,
                    "the hub is draining; the listener stopped"
                );
                return Ok(());
            }
            accepted = listener.accept() => accepted
                .map_err(|e| AerieError::Storage(format!("accept: {e}")))?,
        };
        let context = Arc::clone(&context);
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            if !context.allowed_subnets.is_empty()
                && !context
                    .allowed_subnets
                    .iter()
                    .any(|subnet| subnet.contains(peer.ip()))
            {
                tracing::warn!(peer = %peer, "peer outside the allowed subnets; refused");
                return;
            }
            let result = match acceptor {
                Some(acceptor) => match acceptor.accept(stream).await {
                    Ok(stream) => handle(stream, context).await,
                    Err(error) => Err(AerieError::Protocol(format!("tls handshake: {error}"))),
                },
                None => handle(stream, context).await,
            };
            if let Err(error) = result {
                tracing::warn!(peer = %peer, error = %error, "agent connection ended");
            }
        });
    }
}

/// Waits for the jobs this hub holds, and returns how many it left.
///
/// The count is read from the store and not from this process, because the exit
/// that ends a job arrives on a session and is written by a different task. A read
/// error is not a reason to keep waiting: the lease may be the thing that failed,
/// and the caller closes the sessions either way.
async fn finish_held(context: &Arc<HubContext>, budget: &DrainBudget) -> i64 {
    let Some(holder) = budget.holder.as_deref() else {
        return 0;
    };
    if budget.grace.is_zero() {
        return aerie_store::jobs::held_by(context.store.pool(), holder)
            .await
            .unwrap_or(0);
    }
    let deadline = tokio::time::Instant::now() + budget.grace;
    loop {
        let held = match aerie_store::jobs::held_by(context.store.pool(), holder).await {
            Ok(held) => held,
            Err(error) => {
                tracing::error!(error = %error, "the jobs this hub holds could not be read");
                0
            }
        };
        if held == 0 {
            return 0;
        }
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            tracing::warn!(
                held,
                "the drain grace ended with jobs still running; a takeover settles them"
            );
            return held;
        }
        tokio::time::sleep(DRAIN_POLL.min(left)).await;
    }
}

/// Builds the capability names for the `welcome` frame.
///
/// The set starts from the baseline, and only the stored names are added. A
/// read failure keeps the baseline, because a session with no extra capability
/// is the safe direction.
fn welcome_capabilities(stored: Result<Vec<String>>) -> Vec<String> {
    let mut capabilities = CapabilitySet::baseline();
    match stored {
        Ok(names) => {
            for name in names {
                match Capability::from_name(&name) {
                    Ok(capability) => capabilities.insert(capability),
                    Err(_) => {
                        tracing::warn!(capability = %name, "ignoring an unknown stored capability");
                    }
                }
            }
        }
        Err(error) => {
            tracing::warn!(%error, "could not read machine capabilities; sending the baseline");
        }
    }
    capabilities.names()
}

/// Reads the stored capabilities of one machine and builds the welcome list.
async fn machine_capabilities(pool: &sqlx::AnyPool, machine_id: &MachineId) -> Vec<String> {
    let machine_id = machine_id.to_string();
    welcome_capabilities(aerie_store::capabilities::list(pool, &machine_id).await)
}

// The upgrade callback signature is fixed by the library, so the size of its
// error type is not ours to choose.
#[allow(clippy::result_large_err)]
async fn handle<S>(stream: S, context: Arc<HubContext>) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let seen: Arc<Mutex<Option<Credential>>> = Arc::new(Mutex::new(None));
    let capture = Arc::clone(&seen);
    let callback = move |request: &Request,
                         response: Response|
          -> std::result::Result<Response, ErrorResponse> {
        let value = request
            .headers()
            .get(AUTH_HEADER)
            .and_then(|value| value.to_str().ok());
        let Some(value) = value else {
            return Err(refuse("missing credential"));
        };
        match Credential::parse(value) {
            Ok(credential) => {
                if let Ok(mut slot) = capture.lock() {
                    *slot = Some(credential);
                }
                Ok(response)
            }
            Err(_) => Err(refuse("malformed credential")),
        }
    };

    let mut socket = tokio_tungstenite::accept_hdr_async(stream, callback)
        .await
        .map_err(|e| AerieError::Protocol(format!("upgrade: {e}")))?;

    let credential = seen
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .ok_or_else(|| AerieError::Invalid("missing credential".to_owned()))?;

    let first = tokio::time::timeout(FIRST_FRAME_TIMEOUT, socket.next())
        .await
        .map_err(|_| AerieError::Protocol("no hello frame".to_owned()))?;
    let Some(Ok(Message::Text(text))) = first else {
        return Err(AerieError::Protocol(
            "the first frame is not text".to_owned(),
        ));
    };
    let envelope = match Envelope::from_bytes(text.as_bytes()) {
        Ok(envelope) => envelope,
        Err(error) => {
            reject(
                &mut socket,
                RejectReason::VersionIncompatible,
                &error.to_string(),
            )
            .await?;
            return Ok(());
        }
    };
    let Payload::Hello(hello) = envelope.message.clone() else {
        reject(
            &mut socket,
            RejectReason::UnknownMachine,
            "the first message must be hello",
        )
        .await?;
        return Ok(());
    };

    let Some(admitted) = admit(&mut socket, &context, credential, &hello).await? else {
        return Ok(());
    };
    let Admitted {
        machine_id,
        receipt,
        returning,
    } = admitted;

    if let Some(receipt) = receipt {
        socket
            .send(Message::Text(receipt.to_frame()?.into()))
            .await
            .map_err(|e| AerieError::Protocol(format!("send receipt: {e}")))?;
    }

    let (handle, mut closed) = context.registry.attach_with_close(&machine_id)?;
    if handle.evicted {
        tracing::info!(machine_id = %machine_id, "an earlier session was replaced");
    }
    // An enrolment connection leaves the row `pending` until the agent comes
    // back with its secret. That is what lets a failed enrolment be reclaimed
    // instead of leaving an orphan.
    if returning {
        aerie_store::jobs::touch_machine(context.store.pool(), &machine_id).await?;
    }

    let welcome = Envelope {
        protocol: PROTOCOL_VERSION,
        request_id: envelope.request_id,
        message: Payload::Welcome(Welcome {
            hub_version: env!("CARGO_PKG_VERSION").to_owned(),
            protocol: PROTOCOL_VERSION,
            machine_id,
            heartbeat_interval_secs: context.heartbeat_interval_secs,
            approval_public_key: context.approval_public_key.clone(),
            approval_key_id: context.approval_key_id.clone(),
            capabilities: machine_capabilities(context.store.pool(), &machine_id).await,
        }),
    };
    socket
        .send(Message::Text(
            String::from_utf8_lossy(&welcome.to_bytes()?)
                .into_owned()
                .into(),
        ))
        .await
        .map_err(|e| AerieError::Protocol(format!("send welcome: {e}")))?;
    tracing::info!(machine_id = %machine_id, epoch = handle.epoch, "agent session open");
    // A machine arriving is an event a trigger can watch. The work it starts runs on
    // another machine, and a failure to start it never fails this session.
    start_event(&context, "machine.online", &machine_id);

    let quiet = Duration::from_secs(
        u64::from(context.heartbeat_interval_secs) * u64::from(MISSED_HEARTBEATS),
    );
    let outcome = session_loop(socket, &context, &handle, quiet, &mut closed).await;
    let owned = context.registry.detach(&handle)?;
    // A capture is a fact about a live session, so the banner goes when the session does. An
    // agent that dies mid-capture must not leave the interface saying that a machine is reading
    // somebody's screen. An evicted session does not own the slot any more, so its cleanup must
    // not forget what the session that replaced it has already reported.
    if owned {
        crate::captures::forget(&machine_id.to_string());
    }
    tracing::info!(machine_id = %machine_id, epoch = handle.epoch, "agent session closed");
    start_event(&context, "machine.offline", &machine_id);
    outcome
}

/// A credential and hello accepted as one machine.
struct Admitted {
    machine_id: MachineId,
    receipt: Option<EnrolmentReceipt>,
    returning: bool,
}

/// Checks one credential against its hello, returning `None` when it was refused.
async fn admit<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
    context: &Arc<HubContext>,
    credential: Credential,
    hello: &aerie_protocol::messages::Hello,
) -> Result<Option<Admitted>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut returning = true;
    match credential {
        Credential::Enrol { token, attempt } => {
            let enrolled = aerie_store::enrolment::enrol_machine(
                context.store.pool(),
                &token,
                &attempt,
                &aerie_store::enrolment::EnrolRequest {
                    hostname: hello.hostname.clone(),
                    os: hello.os.clone(),
                    arch: hello.arch.clone(),
                    agent_version: hello.agent_version.clone(),
                    integrity_hash: None,
                },
            )
            .await;
            let Ok(enrolled) = enrolled else {
                reject(
                    socket,
                    RejectReason::BadEnrolmentToken,
                    "the enrolment token is expired, spent, or unknown",
                )
                .await?;
                return Ok(None);
            };
            aerie_store::append_audit(
                context.store.pool(),
                None,
                None,
                "machine.enrolled",
                &serde_json::json!({
                    "machine_id": enrolled.machine_id.to_string(),
                    "hostname": hello.hostname,
                }),
            )
            .await?;
            returning = false;
            if enrolled.reclaimed {
                tracing::info!(
                    machine_id = %enrolled.machine_id,
                    "an earlier enrolment was reclaimed by a retry"
                );
            }
            Ok(Some(Admitted {
                machine_id: enrolled.machine_id,
                receipt: Some(EnrolmentReceipt {
                    machine_id: enrolled.machine_id,
                    secret: enrolled.secret,
                }),
                returning,
            }))
        }
        Credential::Machine(machine_id, secret) => {
            let ok = aerie_store::enrolment::verify_machine_secret(
                context.store.pool(),
                &machine_id,
                &secret,
            )
            .await?;
            if !ok {
                reject(
                    socket,
                    RejectReason::UnknownMachine,
                    "the machine is unknown, revoked, or the secret is wrong",
                )
                .await?;
                return Ok(None);
            }
            // The credential names a machine and the hello names a machine, and
            // a copy of an image with a duplicated `agent.json` presents one of
            // each. A mismatch means two hosts believe they are the same
            // machine, so the session is refused rather than letting them
            // share an identity and take each other's jobs.
            if let Some(claimed) = hello.machine_id
                && claimed != machine_id
            {
                tracing::warn!(
                    credential = %machine_id,
                    claimed = %claimed,
                    "the agent credential and the hello name different machines"
                );
                reject(
                    socket,
                    RejectReason::UnknownMachine,
                    "the credential and the hello name different machines",
                )
                .await?;
                return Ok(None);
            }
            Ok(Some(Admitted {
                machine_id,
                receipt: None,
                returning,
            }))
        }
    }
}

/// Starts the triggers that watch one machine event.
///
/// The work runs in its own task, because an event arrives on the session's own path
/// and the session must not wait for a job to be queued — or for a job to fail. A
/// trigger cannot approve anything, so this adds no authority to the session.
fn start_event(context: &Arc<HubContext>, event: &'static str, machine_id: &aerie_core::MachineId) {
    let context = Arc::clone(context);
    let machine = machine_id.to_string();
    let data_dir = context.data_dir.clone();
    tokio::spawn(async move {
        crate::hooks::fire_event(&data_dir, &context, event, &machine).await;
    });
}

async fn session_loop<S>(
    socket: tokio_tungstenite::WebSocketStream<S>,
    context: &Arc<HubContext>,
    handle: &crate::session::SessionHandle,
    quiet: Duration,
    closed: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut sink, mut incoming) = socket.split();
    let (file_sender, mut file_requests) = tokio::sync::mpsc::unbounded_channel::<String>();
    let _file_channel = FileChannelGuard::register(&handle.machine_id, file_sender);
    let _terminals = PtyStreamGuard::register(&handle.machine_id);
    let _desktops = DesktopStreamGuard::register(&handle.machine_id);
    let mut ticker = tokio::time::interval(DISPATCH_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_frame = std::time::Instant::now();

    loop {
        tokio::select! {
            // A machine that was revoked is closed here rather than at its next
            // frame, so the socket does not outlive the credential.
            _ = closed.changed() => {
                if *closed.borrow() {
                    tracing::info!(
                        machine_id = %handle.machine_id,
                        "the session was closed by the hub"
                    );
                    return Ok(());
                }
            }
            frame = incoming.next() => {
                let Some(frame) = frame else {
                    return Ok(());
                };
                let frame = frame.map_err(|e| AerieError::Protocol(format!("read frame: {e}")))?;
                last_frame = std::time::Instant::now();
                match frame {
                    Message::Text(text) => {
                        let envelope = match Envelope::from_bytes(text.as_bytes()) {
                            Ok(envelope) => envelope,
                            Err(error) => {
                                tracing::warn!(error = %error, "malformed frame dropped");
                                continue;
                            }
                        };
                        match context.registry.check_frame(handle, envelope.request_id) {
                            Ok(()) => {}
                            Err(FrameRefusal::Stale) => return Ok(()),
                            Err(FrameRefusal::Replay) => {
                                tracing::warn!(request_id = %envelope.request_id, "replayed frame dropped");
                                continue;
                            }
                        }
                        match envelope.message {
                            Payload::Heartbeat(heartbeat) => {
                                on_heartbeat(context, handle, &heartbeat).await?;
                            }
                            Payload::JobStarted(started) => {
                                tracing::info!(job_id = %started.job_id, pid = started.pid, "job started on the agent");
                            }
                            Payload::JobOutput(chunk) => {
                                on_output(context, handle, &chunk).await?;
                            }
                            Payload::JobExit(exit) => {
                                on_exit(context, handle, &exit).await?;
                            }
                            Payload::FileResult(result) => {
                                on_file_result(result, &handle.machine_id);
                            }
                            Payload::ContainerResult(result) => {
                                on_container_result(result, &handle.machine_id);
                            }
                            Payload::PtyOpened(opened) => {
                                on_pty_opened(&opened, &handle.machine_id);
                            }
                            Payload::PtyOutput(output) => {
                                on_pty_output(&output, &handle.machine_id);
                            }
                            Payload::PtyError(error) => {
                                on_pty_error(&error, &handle.machine_id);
                            }
                            Payload::PtyClosed(closed) => {
                                on_pty_closed(&closed, &handle.machine_id);
                            }
                            Payload::DesktopOpened(opened) => {
                                on_desktop_opened(&opened, &handle.machine_id);
                            }
                            Payload::DesktopFrame(frame) => {
                                on_desktop_frame(&frame, &handle.machine_id);
                            }
                            Payload::DesktopInput(input) => {
                                on_desktop_input(&input, &handle.machine_id);
                            }
                            Payload::DesktopClipboard(clipboard) => {
                                record_clipboard(context, &clipboard).await;
                                on_desktop_clipboard(&clipboard, &handle.machine_id);
                            }
                            Payload::DesktopClosed(closed) => {
                                on_desktop_closed(&closed, &handle.machine_id);
                            }
                            Payload::Hello(_) => {
                                tracing::warn!("a second hello in one session; dropped");
                            }
                            Payload::CertRenew(request) => {
                                on_cert_renew(context, &mut sink, handle, &request).await?;
                            }
                            Payload::PersistStatus(report) => {
                                on_persist_status(context, &mut sink, handle, &report).await?;
                            }
                            Payload::SecretRequest(request) => {
                                on_secret_request(context, &mut sink, handle, &request).await?;
                            }
                            Payload::CaptureState(state) => {
                                crate::captures::announce(&handle.machine_id, state);
                            }
                            Payload::SecretUsed(used) => {
                                if let Err(error) = crate::secret_leases::used(
                                    context.store.pool(),
                                    &handle.machine_id,
                                    &used.lease_id,
                                )
                                .await
                                {
                                    tracing::warn!(%error, "a secret use could not be recorded");
                                }
                            }
                            other => {
                                tracing::warn!(family = ?std::mem::discriminant(&other), "message family not handled yet");
                            }
                        }
                    }
                    Message::Ping(_) | Message::Pong(_) | Message::Binary(_) => {}
                    Message::Close(_) => return Ok(()),
                    Message::Frame(_) => {}
                }
            }
            Some(text) = file_requests.recv() => {
                sink.send(Message::Text(text.into()))
                    .await
                    .map_err(|e| AerieError::Protocol(format!("send file request: {e}")))?;
            }
            _ = ticker.tick() => {
                if last_frame.elapsed() > quiet {
                    tracing::warn!(machine_id = %handle.machine_id, "session went quiet");
                    return Ok(());
                }
                dispatch(context, &mut sink, handle).await?;
                send_cancels(context, &mut sink, handle).await?;
                send_secret_answers(context, &mut sink, handle).await?;
            }
        }
    }
}

/// Answers one secret request: a lease, and the decision when there is one already.
///
/// The answer is `pending` in the ordinary case, because a person has to look at it. The value
/// follows on the dispatcher tick through [`send_secret_answers`], on the same session, with the
/// lease identifier the agent is holding a job for.
async fn on_secret_request<S>(
    context: &Arc<HubContext>,
    sink: &mut futures_util::stream::SplitSink<tokio_tungstenite::WebSocketStream<S>, Message>,
    handle: &crate::session::SessionHandle,
    request: &aerie_protocol::messages::SecretRequest,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let lease = match crate::secret_leases::accept(
        context.store.pool(),
        &handle.machine_id,
        &request.job_id.to_string(),
        &request.reference,
        &request.scope,
        &request.field,
        &request.purpose,
        request.subtask_id.as_deref(),
    )
    .await
    {
        Ok(lease) => lease,
        Err(error) => {
            // A refusal here is about the request and not the session: the job cannot start,
            // and the agent is told why so the person reading the output learns it too.
            let answer = aerie_protocol::messages::SecretAnswer {
                reply_to: request.reply_to,
                lease_id: String::new(),
                state: "denied".to_owned(),
                value: None,
                expires_at: None,
                reason: Some(error.to_string()),
            };
            return send_secret_answer(sink, answer).await;
        }
    };
    let answer = aerie_protocol::messages::SecretAnswer {
        reply_to: request.reply_to,
        lease_id: lease.id.clone(),
        state: "pending".to_owned(),
        value: None,
        expires_at: None,
        reason: None,
    };
    send_secret_answer(sink, answer).await?;
    tracing::info!(
        lease_id = %lease.id,
        job_id = %lease.job_id,
        scope = lease.scope.as_str(),
        "a secret was requested and the owner is being asked"
    );
    Ok(())
}

/// Sends the granted secret answers that this machine has not been given yet.
async fn send_secret_answers<S>(
    context: &Arc<HubContext>,
    sink: &mut futures_util::stream::SplitSink<tokio_tungstenite::WebSocketStream<S>, Message>,
    handle: &crate::session::SessionHandle,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let answers =
        crate::secret_leases::answers(context.store.pool(), &context.data_dir, &handle.machine_id)
            .await?;
    for answer in answers {
        send_secret_answer(sink, answer).await?;
    }
    Ok(())
}

/// Sends one secret answer.
async fn send_secret_answer<S>(
    sink: &mut futures_util::stream::SplitSink<tokio_tungstenite::WebSocketStream<S>, Message>,
    answer: aerie_protocol::messages::SecretAnswer,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let frame = Envelope::new(Payload::SecretAnswer(answer));
    sink.send(Message::Text(
        String::from_utf8_lossy(&frame.to_bytes()?)
            .into_owned()
            .into(),
    ))
    .await
    .map_err(|e| AerieError::Protocol(format!("send secret answer: {e}")))?;
    Ok(())
}

/// Records the protected files an agent reported and answers with the grants it may use.
///
/// The report is stored so an operator can see a pending change without logging into the
/// machine, and so `aerie-hub persist approve` can name the hash the machine sent. The answer is
/// every unspent persistence grant for this machine: the agent matches one by computing the
/// action hash of a path and its live content, so the hub does not have to guess which one it
/// will use.
async fn on_persist_status<S>(
    context: &Arc<HubContext>,
    sink: &mut futures_util::stream::SplitSink<tokio_tungstenite::WebSocketStream<S>, Message>,
    handle: &crate::session::SessionHandle,
    report: &aerie_protocol::messages::PersistStatus,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let rows: Vec<aerie_store::persist_approvals::Reported> = report
        .pending
        .iter()
        .map(|entry| {
            (
                entry.path.clone(),
                entry.baseline_hash.clone(),
                entry.live_hash.clone(),
                entry.summary.clone(),
            )
        })
        .collect();
    if let Err(error) = aerie_store::persist_approvals::record_report(
        context.store.pool(),
        &handle.machine_id,
        &rows,
    )
    .await
    {
        // A report that cannot be stored is not a reason to end a session: the grants
        // below are read from their own table.
        tracing::warn!(%error, "the persistence report could not be stored");
    }
    // The kept history is a snapshot too, and it holds no content: hashes and the approval that
    // replaced each baseline (ADR 0035).
    let kept: Vec<aerie_store::persist_approvals::Kept> = report
        .history
        .iter()
        .map(|entry| aerie_store::persist_approvals::Kept {
            path: entry.path.clone(),
            version_hash: entry.version_hash.clone(),
            replaced_at: entry.replaced_at,
            replaced_by: entry.replaced_by.clone(),
        })
        .collect::<Vec<_>>();
    if let Err(error) = aerie_store::persist_approvals::record_history(
        context.store.pool(),
        &handle.machine_id,
        &kept,
    )
    .await
    {
        tracing::warn!(%error, "the persistence history could not be stored");
    }
    let mut grants = Vec::new();
    for grant in
        aerie_store::persist_approvals::usable(context.store.pool(), &handle.machine_id).await?
    {
        match aerie_store::approvals::get(context.store.pool(), &grant.approval_id).await? {
            Some(row) => match aerie_store::approvals::grant_for(&row) {
                Ok(grant) => grants.push(grant),
                Err(error) => {
                    tracing::warn!(%error, approval_id = %grant.approval_id, "a persistence grant cannot be read back")
                }
            },
            None => {
                tracing::warn!(
                    approval_id = %grant.approval_id,
                    "a persistence grant names an approval that is gone"
                );
            }
        }
    }
    let reply = Envelope::new(Payload::PersistGrants(
        aerie_protocol::messages::PersistGrants { grants },
    ));
    sink.send(Message::Text(
        String::from_utf8_lossy(&reply.to_bytes()?)
            .into_owned()
            .into(),
    ))
    .await
    .map_err(|e| AerieError::Protocol(format!("send persistence grants: {e}")))?;
    Ok(())
}

/// Sends one `job.cancel` for each job with a pending request.
async fn send_cancels<S>(
    context: &Arc<HubContext>,
    sink: &mut futures_util::stream::SplitSink<tokio_tungstenite::WebSocketStream<S>, Message>,
    handle: &crate::session::SessionHandle,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    for (id, reason) in
        aerie_store::jobs::pending_cancel_reasons(context.store.pool(), &handle.machine_id).await?
    {
        let Ok(job_id) = aerie_core::JobId::parse(&id) else {
            continue;
        };
        let cancel = Envelope::new(Payload::JobCancel(JobCancel {
            job_id,
            reason: reason.as_str().to_owned(),
        }));
        let bytes = cancel.to_bytes()?;
        sink.send(Message::Text(
            String::from_utf8_lossy(&bytes).into_owned().into(),
        ))
        .await
        .map_err(|e| AerieError::Protocol(format!("send cancel: {e}")))?;
        aerie_store::jobs::clear_cancel(context.store.pool(), &id).await?;
        tracing::info!(job_id = %id, machine_id = %handle.machine_id, "cancel sent");
    }
    Ok(())
}

/// Returns true when the hub and this machine may take a new job.
async fn ready_to_dispatch(
    context: &Arc<HubContext>,
    handle: &crate::session::SessionHandle,
) -> Result<bool> {
    // A hub that is draining takes no new work. The sessions stay open so the
    // jobs already dispatched can report their exit, and a session that pulled
    // the next job from the queue would give the takeover work to orphan.
    if context.draining.load(std::sync::atomic::Ordering::SeqCst) {
        tracing::debug!(machine_id = %handle.machine_id, "the hub is draining; no dispatch");
        return Ok(false);
    }
    // A hold stops the whole fleet. Cancels still travel, because a hold is a
    // stop and not a pause that leaves a running job alive.
    if aerie_store::fleet::hold(context.store.pool())
        .await?
        .is_some()
    {
        return Ok(false);
    }
    // A machine hold stops this machine only. It is checked after the global
    // hold, so a global release never resumes a machine that is held on its own.
    if aerie_store::fleet::machine_hold(context.store.pool(), &handle.machine_id)
        .await?
        .is_some()
    {
        tracing::debug!(machine_id = %handle.machine_id, "the machine is on hold");
        return Ok(false);
    }
    // A quarantined machine takes no new job. The session stays open, so the
    // hub can still ask it to cancel and can still read its heartbeat.
    match aerie_store::jobs::machine_status(context.store.pool(), &handle.machine_id).await {
        Ok(status) if status == "active" => Ok(true),
        Ok(status) => {
            tracing::debug!(machine_id = %handle.machine_id, status = %status, "no dispatch to this machine");
            Ok(false)
        }
        Err(error) => {
            tracing::warn!(machine_id = %handle.machine_id, error = %error, "cannot read the machine status");
            Ok(false)
        }
    }
}

/// Names the risk class of one queued job.
fn risk_class(text: &str) -> aerie_policy::RiskClass {
    match text {
        "R1" => aerie_policy::RiskClass::R1,
        "R2" => aerie_policy::RiskClass::R2,
        "R3" => aerie_policy::RiskClass::R3,
        _ => aerie_policy::RiskClass::R0,
    }
}

/// Names the network policy of one queued job.
fn dispatch_network(egress: bool, policy: &str) -> aerie_policy::NetworkPolicy {
    if egress {
        return aerie_policy::NetworkPolicy::Full;
    }
    match policy {
        "hub" => aerie_policy::NetworkPolicy::Hub,
        "allowlist" => aerie_policy::NetworkPolicy::Allowlist,
        _ => aerie_policy::NetworkPolicy::None,
    }
}

/// Returns the grant that covers one job, or `None` when it was never approved.
async fn job_grant(
    context: &Arc<HubContext>,
    handle: &crate::session::SessionHandle,
    job: &aerie_store::jobs::QueuedJob,
) -> Result<Option<aerie_policy::grant::ApprovalGrant>> {
    let approval_id = aerie_store::jobs::approval_id(context.store.pool(), &job.id).await?;
    let action_hash = aerie_policy::grant::action_hash(&job.argv);
    match approval_id {
        Some(id) => match aerie_store::approvals::get(context.store.pool(), &id).await? {
            Some(row)
                if row.machine_id == handle.machine_id
                    && row.action_hash == action_hash
                    && aerie_store::approvals::row_is_signed(&row) =>
            {
                Ok(Some(aerie_store::approvals::grant_for(&row)?))
            }
            Some(_) => {
                tracing::warn!(
                    job_id = %job.id,
                    "the approval does not cover this machine, command, or signature"
                );
                Ok(None)
            }
            None => {
                tracing::warn!(job_id = %job.id, "the job names an approval that is gone");
                Ok(None)
            }
        },
        None => Ok(None),
    }
}

/// Sends the oldest queued job to the agent, when there is one.
async fn dispatch<S>(
    context: &Arc<HubContext>,
    sink: &mut futures_util::stream::SplitSink<tokio_tungstenite::WebSocketStream<S>, Message>,
    handle: &crate::session::SessionHandle,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    if !ready_to_dispatch(context, handle).await? {
        return Ok(());
    }
    let Some(job) =
        aerie_store::jobs::next_queued(context.store.pool(), &handle.machine_id).await?
    else {
        return Ok(());
    };
    let job_id = match aerie_core::JobId::parse(&job.id) {
        Ok(job_id) => job_id,
        Err(error) => {
            tracing::error!(job_id = %job.id, error = %error, "queued job has a bad identifier");
            return Ok(());
        }
    };
    let risk = risk_class(job.risk_class.as_str());
    // A container has no in-between: no interface, or the runtime's own. The flag on the row is that
    // second choice, because the policy column's three words are rules a container cannot be given.
    let container_job = job.container.is_some();
    let egress =
        container_job && aerie_store::jobs::network_egress(context.store.pool(), &job.id).await?;
    let network = dispatch_network(egress, &job.network_policy);
    // An approved job carries the grant that the agent verifies. The grant
    // repeats the facts of the row that was spent for this job, so a job that
    // was never approved has no grant and the agent refuses it.
    let grant = job_grant(context, handle, &job).await?;
    let start = Envelope::new(Payload::JobStart(JobStart {
        job_id,
        argv: job.argv.clone(),
        cwd: job.cwd.clone(),
        env: std::collections::BTreeMap::new(),
        timeout_secs: 300,
        network_policy: network,
        risk_class: risk,
        grant,
        // The hub asks; the agent decides. An empty image means "the image this
        // agent is configured with".
        container: job.container.as_ref().map(|image| ContainerJob {
            image: (!image.is_empty()).then(|| image.clone()),
        }),
        // The declaration, never a value: the agent asks for each of these and the owner
        // decides, so a job cannot carry a secret the hub did not approve.
        secrets: job
            .secrets
            .iter()
            .map(|secret| aerie_protocol::messages::JobSecret {
                reference: secret.reference.clone(),
                scope: secret.scope.clone(),
                field: secret.field.clone(),
                purpose: secret.purpose.clone(),
            })
            .collect(),
        // The attribution a subtask job carries. The agent copies the identifier into its
        // secret requests; the hub checks it against this row before a person is asked.
        subtask: job
            .subtask
            .as_ref()
            .map(|subtask| aerie_protocol::messages::SubtaskJob {
                id: subtask.id.clone(),
                depth: subtask.depth,
                budget_micros: subtask.budget_micros,
            }),
    }));
    let bytes = start.to_bytes()?;
    sink.send(Message::Text(
        String::from_utf8_lossy(&bytes).into_owned().into(),
    ))
    .await
    .map_err(|e| AerieError::Protocol(format!("send job: {e}")))?;
    // The job names the hub that dispatched it, so a takeover can tell the work it
    // inherits from the work whose hub is gone, and a draining hub can count what
    // it still holds.
    let served_by = aerie_store::term::current().map(|term| term.hub_id);
    // A job that is already running was marked by another writer, which is not
    // a reason to end the session.
    match aerie_store::jobs::mark_running_by(context.store.pool(), &job.id, served_by.as_deref())
        .await
    {
        Ok(()) => {}
        Err(aerie_core::AerieError::NotFound(_)) => {
            tracing::debug!(job_id = %job.id, "job was already marked running");
        }
        Err(error) => return Err(error),
    }
    // A job queued under one term and dispatched under another is a failover,
    // and that is allowed: the standby owns the queue when it takes the term.
    // What is not allowed is for the difference to be invisible, so it is said.
    if let (Some(queued), Some(current)) = (job.epoch, aerie_store::term::current())
        && queued != current.epoch
    {
        tracing::warn!(
            job_id = %job.id,
            machine_id = %handle.machine_id,
            queued_epoch = queued,
            epoch = current.epoch,
            "the job was queued under another term"
        );
    }
    tracing::info!(job_id = %job.id, machine_id = %handle.machine_id, "job dispatched");
    Ok(())
}

async fn on_output(
    context: &Arc<HubContext>,
    handle: &crate::session::SessionHandle,
    chunk: &aerie_protocol::messages::JobOutput,
) -> Result<()> {
    let bytes = aerie_core::hash::hex_decode(&chunk.data_hex)
        .map_err(|e| AerieError::Protocol(format!("output chunk: {e}")))?;
    let stream = match chunk.stream {
        aerie_protocol::messages::Stream::Stdout => aerie_store::jobs::Stream::Stdout,
        aerie_protocol::messages::Stream::Stderr => aerie_store::jobs::Stream::Stderr,
    };
    let job_id = chunk.job_id.to_string();
    // An agent is trusted for its own jobs only. Without this check one machine
    // could write into another machine's job and hide what that job printed.
    if let Err(error) =
        aerie_store::jobs::require_owner(context.store.pool(), &job_id, &handle.machine_id).await
    {
        tracing::error!(
            job_id = %job_id,
            machine_id = %handle.machine_id,
            error = %error,
            "output refused: the job does not belong to this machine"
        );
        return Ok(());
    }
    let spill_root = context.spill_root.clone();
    let appended = aerie_store::jobs::append_output(
        context.store.pool(),
        &spill_root,
        &job_id,
        i64::try_from(chunk.seq).unwrap_or(i64::MAX),
        stream,
        &bytes,
    )
    .await;
    if let Err(error) = appended {
        // A refused chunk is a gap: the agent numbered the stream and this half
        // did not receive the number before it. Mark the job and keep the
        // session, because one lost chunk must not take the fleet link down.
        aerie_store::jobs::mark_output_gap(context.store.pool(), &job_id).await?;
        tracing::error!(
            job_id = %job_id,
            machine_id = %handle.machine_id,
            seq = chunk.seq,
            error = %error,
            "output gap; the job is marked incomplete"
        );
        return Ok(());
    }
    tracing::debug!(job_id = %job_id, machine_id = %handle.machine_id, "output chunk stored");
    Ok(())
}

async fn on_exit(
    context: &Arc<HubContext>,
    handle: &crate::session::SessionHandle,
    exit: &aerie_protocol::messages::JobExit,
) -> Result<()> {
    // A signal means the process was stopped. The agent distinguishes a cancel
    // from a timeout on its own row; the hub records the visible fact.
    let job_id = exit.job_id.to_string();
    // An agent answers for its own jobs only, and it settles a job once. A
    // second report must not overwrite the exit code that a task already read.
    if let Err(error) =
        aerie_store::jobs::require_owner(context.store.pool(), &job_id, &handle.machine_id).await
    {
        tracing::error!(
            job_id = %job_id,
            machine_id = %handle.machine_id,
            error = %error,
            "exit refused: the job does not belong to this machine"
        );
        return Ok(());
    }
    let (status, _) = match aerie_store::jobs::job_status(context.store.pool(), &job_id).await {
        Ok(found) => found,
        Err(error) => {
            tracing::error!(job_id = %job_id, error = %error, "exit refused");
            return Ok(());
        }
    };
    if aerie_store::jobs::is_terminal(&status) {
        tracing::warn!(
            job_id = %job_id,
            status = %status,
            "a second exit for a job that already finished; dropped"
        );
        return Ok(());
    }
    // A chunk that arrived out of order was already refused and marked, so the
    // stored rows can look contiguous while the stream is not.
    let mut complete = !aerie_store::jobs::output_gap(context.store.pool(), &job_id).await?;
    for stream in [
        aerie_store::jobs::Stream::Stdout,
        aerie_store::jobs::Stream::Stderr,
    ] {
        let missing =
            aerie_store::jobs::missing_seqs(context.store.pool(), &job_id, stream).await?;
        if !missing.is_empty() {
            complete = false;
            tracing::error!(
                job_id = %job_id,
                stream = stream.as_str(),
                first = missing.first().copied().unwrap_or_default(),
                count = missing.len(),
                "the job output is incomplete"
            );
        }
    }
    if !complete {
        aerie_store::jobs::mark_output_gap(context.store.pool(), &job_id).await?;
    }

    let status = if exit.signal.is_some() {
        aerie_store::jobs::JobStatus::Cancelled
    } else if exit.exit_code == Some(0) && complete {
        aerie_store::jobs::JobStatus::Exited
    } else {
        aerie_store::jobs::JobStatus::Failed
    };
    // The reason a machine gave is recorded before the job is settled, so a
    // reader that sees `failed` can see why in the same row.
    if let Some(reason) = exit.reason.as_deref()
        && let Err(error) =
            aerie_store::jobs::set_failure_reason(context.store.pool(), &job_id, reason).await
    {
        tracing::warn!(job_id = %job_id, error = %error, "cannot record the reason");
    }
    aerie_store::jobs::finish_job(
        context.store.pool(),
        &job_id,
        status,
        exit.exit_code,
        exit.signal,
    )
    .await?;
    // The job row is the state; the audit row is the record, and without it
    // nothing downstream can see that a job ended. A rule over audit actions is
    // the first thing that needs it, and an operator reading the log is the
    // second. The row names the status, the exit code, and the reason the machine
    // gave, and never the argument vector.
    if let Err(error) = aerie_store::append_audit(
        context.store.pool(),
        None,
        Some(&handle.machine_id.to_string()),
        "job.finished",
        &serde_json::json!({
            "job_id": exit.job_id.to_string(),
            "status": status.as_str(),
            "exit_code": exit.exit_code,
            "reason": exit.reason,
        }),
    )
    .await
    {
        // A missing audit row is worth a loud line and not a failed session.
        tracing::error!(%error, job_id = %exit.job_id, "the audit row for job.finished failed");
    }
    tracing::info!(
        job_id = %exit.job_id,
        machine_id = %handle.machine_id,
        exit_code = ?exit.exit_code,
        "job finished"
    );
    // A job that a peer asked for owes that peer an answer. The call does nothing for the
    // jobs this installation started itself, and it sends from a task of its own so a peer
    // that is slow cannot hold the session that just ended the job.
    crate::federation::announce(
        context.store.pool(),
        &context.data_dir,
        &exit.job_id.to_string(),
        status.as_str(),
        exit.exit_code,
        exit.signal,
        exit.reason.as_deref(),
    )
    .await;
    Ok(())
}

async fn on_heartbeat(
    context: &Arc<HubContext>,
    handle: &crate::session::SessionHandle,
    heartbeat: &Heartbeat,
) -> Result<()> {
    let machine_id = MachineId::parse(&handle.machine_id)?;
    let pool = context.store.pool();
    aerie_store::jobs::touch_machine(pool, &machine_id).await?;
    if heartbeat.integrity_hash.is_empty() {
        return Ok(());
    }
    let recorded = aerie_store::jobs::machine_integrity(pool, &handle.machine_id).await?;
    if recorded.is_empty() {
        aerie_store::jobs::record_integrity(pool, &handle.machine_id, &heartbeat.integrity_hash)
            .await?;
        return Ok(());
    }
    if recorded != heartbeat.integrity_hash {
        let previous =
            aerie_store::jobs::set_machine_status(pool, &handle.machine_id, "quarantined").await?;
        if previous != "quarantined" {
            tracing::warn!(
                machine_id = %handle.machine_id,
                recorded = %recorded,
                reported = %heartbeat.integrity_hash,
                "binary integrity mismatch; the machine is quarantined"
            );
        }
    }
    Ok(())
}

/// Answers a certificate renewal request.
///
/// Only an active machine gets a new certificate, and the certificate of the
/// machine must not be revoked. The new certificate binds the machine
/// identifier, not a name that the agent supplies.
async fn on_cert_renew<S>(
    context: &Arc<HubContext>,
    sink: &mut futures_util::stream::SplitSink<tokio_tungstenite::WebSocketStream<S>, Message>,
    handle: &crate::session::SessionHandle,
    request: &CertRenew,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let pool = context.store.pool();
    let active = aerie_store::jobs::machine_status(pool, &handle.machine_id)
        .await
        .is_ok_and(|status| status == "active");
    if !active {
        send_renewal_refusal(
            sink,
            request.reply_to,
            "the machine is not active; a renewal is refused",
        )
        .await?;
        return Ok(());
    }
    match crate::tls::renew(pool, &handle.machine_id, &handle.machine_id).await {
        Ok((cert_pem, key_pem, not_after)) => {
            let envelope = Envelope {
                protocol: PROTOCOL_VERSION,
                request_id: request.reply_to,
                message: Payload::CertIssued(CertIssued {
                    reply_to: request.reply_to,
                    cert_pem,
                    key_pem,
                    not_after,
                }),
            };
            send_envelope(sink, &envelope).await?;
            aerie_store::append_audit(
                pool,
                None,
                Some(&handle.machine_id),
                "machine.cert_renewed",
                &serde_json::json!({ "not_after": not_after }),
            )
            .await?;
            tracing::info!(machine_id = %handle.machine_id, "certificate renewed");
        }
        Err(error) => {
            send_renewal_refusal(
                sink,
                request.reply_to,
                &format!("the renewal is refused: {error}"),
            )
            .await?;
        }
    }
    Ok(())
}

/// Sends a refusal for a renewal request, with the request identifier.
async fn send_renewal_refusal<S>(
    sink: &mut futures_util::stream::SplitSink<tokio_tungstenite::WebSocketStream<S>, Message>,
    reply_to: aerie_core::RequestId,
    message: &str,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let envelope = Envelope {
        protocol: PROTOCOL_VERSION,
        request_id: reply_to,
        message: Payload::Rejected(Rejected {
            reason: RejectReason::RevokedMachine,
            message: message.to_owned(),
        }),
    };
    send_envelope(sink, &envelope).await
}

/// Sends one envelope on the session sink.
async fn send_envelope<S>(
    sink: &mut futures_util::stream::SplitSink<tokio_tungstenite::WebSocketStream<S>, Message>,
    envelope: &Envelope,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let bytes = envelope.to_bytes()?;
    sink.send(Message::Text(
        String::from_utf8_lossy(&bytes).into_owned().into(),
    ))
    .await
    .map_err(|e| AerieError::Protocol(format!("send frame: {e}")))
}

async fn reject<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
    reason: RejectReason,
    message: &str,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let envelope = Envelope::new(Payload::Rejected(Rejected {
        reason,
        message: message.to_owned(),
    }));
    let _ = socket
        .send(Message::Text(
            String::from_utf8_lossy(&envelope.to_bytes()?)
                .into_owned()
                .into(),
        ))
        .await;
    let _ = socket.close(None).await;
    Ok(())
}

fn refuse(reason: &str) -> ErrorResponse {
    let mut response = ErrorResponse::new(Some(reason.to_owned()));
    *response.status_mut() = tokio_tungstenite::tungstenite::http::StatusCode::UNAUTHORIZED;
    response
}

/// A CIDR subnet that may open a direct LAN connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Subnet {
    network: std::net::IpAddr,
    prefix: u8,
}

impl Subnet {
    /// Parses `a.b.c.d/n` or `::/n`.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when the address or the prefix is not
    /// valid for the address family.
    pub fn parse(text: &str) -> Result<Self> {
        let (address, prefix) = text
            .split_once('/')
            .ok_or_else(|| AerieError::Config(format!("a subnet needs a prefix: {text}")))?;
        let address: std::net::IpAddr = address
            .trim()
            .parse()
            .map_err(|_| AerieError::Config(format!("bad subnet address: {text}")))?;
        let prefix: u8 = prefix
            .trim()
            .parse()
            .map_err(|_| AerieError::Config(format!("bad subnet prefix: {text}")))?;
        let maximum = if address.is_ipv4() { 32 } else { 128 };
        if prefix > maximum {
            return Err(AerieError::Config(format!(
                "the subnet prefix is larger than {maximum}: {text}"
            )));
        }
        let network = match address {
            std::net::IpAddr::V4(address) => {
                let mask = if prefix == 0 {
                    0
                } else {
                    u32::MAX << (32 - prefix)
                };
                std::net::IpAddr::V4(std::net::Ipv4Addr::from(u32::from(address) & mask))
            }
            std::net::IpAddr::V6(address) => {
                let mask = if prefix == 0 {
                    0
                } else {
                    u128::MAX << (128 - prefix)
                };
                std::net::IpAddr::V6(std::net::Ipv6Addr::from(u128::from(address) & mask))
            }
        };
        Ok(Self { network, prefix })
    }

    /// Parses every entry, and refuses the first bad one.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] for the first entry that does not parse.
    pub fn parse_all(entries: &[String]) -> Result<Vec<Self>> {
        entries.iter().map(|entry| Self::parse(entry)).collect()
    }

    /// Returns true when `address` is inside this subnet.
    #[must_use]
    pub fn contains(&self, address: std::net::IpAddr) -> bool {
        match (self.network, address) {
            (std::net::IpAddr::V4(network), std::net::IpAddr::V4(address)) => {
                let mask = if self.prefix == 0 {
                    0
                } else {
                    u32::MAX << (32 - self.prefix)
                };
                u32::from(network) & mask == u32::from(address) & mask
            }
            (std::net::IpAddr::V6(network), std::net::IpAddr::V6(address)) => {
                let mask = if self.prefix == 0 {
                    0
                } else {
                    u128::MAX << (128 - self.prefix)
                };
                u128::from(network) & mask == u128::from(address) & mask
            }
            _ => false,
        }
    }
}

/// Binds the listener.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when a non-loopback address is requested
/// without `allow_remote`.
pub async fn bind(address: &str, allow_remote: bool) -> Result<TcpListener> {
    let parsed: std::net::SocketAddr = address
        .parse()
        .map_err(|e| AerieError::Config(format!("bad listen address: {e}")))?;
    if !parsed.ip().is_loopback() && !allow_remote {
        return Err(AerieError::Config(
            "a plaintext listener must stay on loopback; use the guided installer for a remote bind"
                .to_owned(),
        ));
    }
    TcpListener::bind(parsed)
        .await
        .map_err(|e| AerieError::Storage(format!("bind {address}: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_capability_is_added_to_the_baseline() {
        let names = welcome_capabilities(Ok(vec!["proc.pty".to_owned()]));
        assert!(names.contains(&"proc.pty".to_owned()));
        let baseline = CapabilitySet::baseline().names();
        for name in &baseline {
            assert!(names.contains(name));
        }
        assert_eq!(names.len(), baseline.len() + 1);
    }

    #[test]
    fn a_storage_error_keeps_the_baseline() {
        let names = welcome_capabilities(Err(AerieError::Storage("boom".to_owned())));
        assert_eq!(names, CapabilitySet::baseline().names());
    }

    #[test]
    fn an_enrolment_credential_parses() {
        assert_eq!(
            Credential::parse("Aerie-Enrol abc:a1").unwrap(),
            Credential::Enrol {
                token: "abc".to_owned(),
                attempt: "a1".to_owned(),
            }
        );
    }

    #[test]
    fn a_machine_credential_parses() {
        let id = MachineId::new();
        let parsed = Credential::parse(&format!("Aerie {id}:deadbeef")).unwrap();
        assert_eq!(parsed, Credential::Machine(id, "deadbeef".to_owned()));
    }

    #[test]
    fn a_malformed_credential_is_refused() {
        assert!(Credential::parse("Bearer abc").is_err());
        assert!(Credential::parse("Aerie-no-space").is_err());
        assert!(Credential::parse("Aerie not-a-uuid:secret").is_err());
        assert!(Credential::parse("Aerie no-colon").is_err());
        assert!(Credential::parse("Aerie-Enrol abc").is_err());
    }

    #[tokio::test]
    async fn a_remote_plaintext_bind_is_refused() {
        let error = bind("0.0.0.0:0", false).await.err();
        assert!(error.is_some());
    }

    #[tokio::test]
    async fn a_loopback_bind_is_allowed() {
        assert!(bind("127.0.0.1:0", false).await.is_ok());
    }

    #[test]
    fn a_subnet_matches_an_address_inside_it() {
        let subnet = Subnet::parse("192.168.1.0/24").unwrap();
        assert!(subnet.contains("192.168.1.7".parse().unwrap()));
        assert!(
            Subnet::parse("::/0")
                .unwrap()
                .contains("2001:db8::1".parse().unwrap())
        );
        assert!(
            Subnet::parse("2001:db8::/32")
                .unwrap()
                .contains("2001:db8::1".parse().unwrap())
        );
    }

    #[test]
    fn a_subnet_refuses_an_address_outside_it() {
        let subnet = Subnet::parse("10.0.0.0/8").unwrap();
        assert!(!subnet.contains("192.168.1.1".parse().unwrap()));
        assert!(!subnet.contains("::1".parse().unwrap()));
    }

    #[test]
    fn a_bad_subnet_entry_is_refused() {
        assert!(Subnet::parse("192.168.1.0").is_err());
        assert!(Subnet::parse("192.168.1.0/33").is_err());
        assert!(Subnet::parse("not-an-address/24").is_err());
        assert!(Subnet::parse_all(&["10.0.0.0/8".to_owned(), "bad".to_owned()]).is_err());
    }
}

#[cfg(test)]
mod integration {
    use super::*;
    use aerie_core::UserId;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    /// The attempt identifier that a retrying agent keeps.
    const ATTEMPT: &str = "attempt-for-tests";

    async fn context() -> (Arc<HubContext>, Store, UserId) {
        let store = Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
                .await
                .unwrap();
        let context = Arc::new(HubContext {
            store: store.clone(),
            registry: SessionRegistry::new(),
            approval_public_key: String::new(),
            approval_key_id: String::new(),
            heartbeat_interval_secs: 5,
            spill_root: std::env::temp_dir(),
            data_dir: std::path::PathBuf::new(),
            allowed_subnets: Vec::new(),
            draining: std::sync::atomic::AtomicBool::new(false),
        });
        (context, store, owner.user_id)
    }

    fn text(envelope: &Envelope) -> Message {
        let bytes = envelope.to_bytes().unwrap();
        Message::Text(String::from_utf8_lossy(&bytes).into_owned().into())
    }

    fn heartbeat() -> Envelope {
        Envelope::new(Payload::Heartbeat(Heartbeat {
            sent_at: aerie_core::now_unix(),
            integrity_hash: "00".repeat(32),
            load1: 0.1,
        }))
    }

    fn hello() -> Envelope {
        Envelope::new(Payload::Hello(aerie_protocol::messages::Hello {
            agent_version: "0.0.0".to_owned(),
            machine_id: None,
            hostname: "host-a".to_owned(),
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            capabilities: vec![],
        }))
    }

    async fn connect(
        address: std::net::SocketAddr,
        credential: &str,
    ) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>
    {
        let mut request = format!("ws://{address}/agent")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert(AUTH_HEADER, credential.parse().unwrap());
        let (socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        socket
    }

    async fn next_text(
        socket: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> String {
        let frame = socket.next().await.unwrap().unwrap();
        frame.into_text().unwrap().to_string()
    }

    async fn enrolled(address: std::net::SocketAddr, token: &str) -> (MachineId, String) {
        let mut socket = connect(address, &format!("Aerie-Enrol {token}:{ATTEMPT}")).await;
        socket.send(text(&hello())).await.unwrap();
        let receipt = EnrolmentReceipt::from_frame(&next_text(&mut socket).await).unwrap();
        let welcome = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        assert!(matches!(welcome.message, Payload::Welcome(_)));
        (receipt.machine_id, receipt.secret)
    }

    #[tokio::test]
    async fn a_drain_stops_the_listener_and_closes_the_sessions() {
        // The hub that loses its lease must not answer with a stale view of the
        // queue, so the drain has to do two things: stop accepting, and close the
        // sockets that are already open.
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (drain, signal) = tokio::sync::watch::channel(Drain::Serve);
        let server = tokio::spawn(serve_until(listener, Arc::clone(&context), None, signal));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let welcome = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        assert!(matches!(welcome.message, Payload::Welcome(_)));
        assert_eq!(context.registry.len().unwrap(), 1, "the session is live");

        drain.send(Drain::Stop).unwrap();
        let served = tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .expect("the listener must stop when the hub drains")
            .unwrap();
        assert!(served.is_ok());
        assert!(
            tokio::net::TcpStream::connect(address).await.is_err(),
            "a drained hub must not accept a connection"
        );
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(frame) = socket.next().await {
                if frame.is_err() {
                    break;
                }
            }
        })
        .await;
        assert!(
            ended.is_ok(),
            "a drained hub must close the session it was serving"
        );
        store.close().await;
    }

    /// Queues one job for a machine and, when `holder` names one, starts it.
    async fn start_job(store: &Store, machine: &str, holder: Option<&str>) -> String {
        let argv = vec!["uname".to_owned()];
        let job_id = aerie_core::JobId::new().to_string();
        aerie_store::jobs::create_job(
            store.pool(),
            &aerie_store::jobs::NewJob {
                machine_id: machine,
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
            &job_id,
        )
        .await
        .unwrap();
        if let Some(holder) = holder {
            aerie_store::jobs::mark_running_by(store.pool(), &job_id, Some(holder))
                .await
                .unwrap();
        }
        job_id
    }

    /// Connects one agent and returns its live socket.
    async fn live_session(
        address: std::net::SocketAddr,
        store: &Store,
        owner: aerie_core::UserId,
    ) -> (
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        String,
    ) {
        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let welcome = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        assert!(matches!(welcome.message, Payload::Welcome(_)));
        (socket, machine_id.to_string())
    }

    #[tokio::test]
    async fn a_graceful_drain_finishes_the_job_it_holds_before_it_closes_the_session() {
        // The property the stage exists for: a hub that hands the term over keeps
        // the session open while a job it dispatched is still running, so the job
        // ends with its own exit code and no takeover has to settle it.
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let budget = DrainBudget {
            holder: Some("hub-test".to_owned()),
            grace: std::time::Duration::from_secs(10),
        };
        let (drain, signal) = tokio::sync::watch::channel(Drain::Serve);
        let server = tokio::spawn(serve_until_with(
            listener,
            Arc::clone(&context),
            None,
            signal,
            budget,
        ));
        let (mut socket, machine) = live_session(address, &store, owner).await;
        let job = start_job(&store, &machine, Some("hub-test")).await;

        drain.send(Drain::Finish).unwrap();
        // The drain must hold the session open for the running job. Four dispatch
        // ticks is longer than a hub that closes at once would take.
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        assert!(
            !server.is_finished(),
            "the hub closed while it still held a running job"
        );
        assert_eq!(
            aerie_store::jobs::job_status(store.pool(), &job)
                .await
                .unwrap()
                .0,
            "running"
        );

        aerie_store::jobs::finish_job(
            store.pool(),
            &job,
            aerie_store::jobs::JobStatus::Exited,
            Some(0),
            None,
        )
        .await
        .unwrap();
        let served = tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .expect("the drain must end once the job it held has finished")
            .unwrap();
        assert!(served.is_ok());
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(frame) = socket.next().await {
                if frame.is_err() {
                    break;
                }
            }
        })
        .await;
        assert!(ended.is_ok(), "the finished drain must close the session");
        store.close().await;
    }

    #[tokio::test]
    async fn a_draining_hub_starts_no_new_job() {
        // A session kept open to finish one job must not pull the next one from
        // the queue: that job would belong to a term that is about to end.
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let budget = DrainBudget {
            holder: Some("hub-test".to_owned()),
            grace: std::time::Duration::from_secs(10),
        };
        let (drain, signal) = tokio::sync::watch::channel(Drain::Serve);
        let server = tokio::spawn(serve_until_with(
            listener,
            Arc::clone(&context),
            None,
            signal,
            budget,
        ));
        let (mut socket, machine) = live_session(address, &store, owner).await;
        let held = start_job(&store, &machine, Some("hub-test")).await;

        drain.send(Drain::Finish).unwrap();
        // The dispatch gate is set before the first read of the drain, so a job
        // queued after this point can only be dispatched by a gate that failed.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let next = start_job(&store, &machine, None).await;

        let mut dispatched = false;
        for _ in 0..10 {
            let Ok(Some(Ok(frame))) =
                tokio::time::timeout(std::time::Duration::from_millis(100), socket.next()).await
            else {
                continue;
            };
            let text = frame.into_text().unwrap();
            let Ok(envelope) = Envelope::from_bytes(text.as_bytes()) else {
                continue;
            };
            if let Payload::JobStart(start) = envelope.message {
                assert_ne!(start.job_id.to_string(), held);
                dispatched = true;
            }
        }
        assert!(!dispatched, "a draining hub dispatched a job");
        assert_eq!(
            aerie_store::jobs::job_status(store.pool(), &next)
                .await
                .unwrap()
                .0,
            "queued"
        );

        aerie_store::jobs::finish_job(
            store.pool(),
            &held,
            aerie_store::jobs::JobStatus::Exited,
            Some(0),
            None,
        )
        .await
        .unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), server).await;
        store.close().await;
    }

    #[tokio::test]
    async fn a_stop_for_a_lost_lease_does_not_wait_for_the_held_job() {
        // The other half of the rule: a hub that lost its lease must not answer,
        // so it closes at once even though a job row still names it. The hub that
        // takes the term settles that row.
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let budget = DrainBudget {
            holder: Some("hub-test".to_owned()),
            grace: std::time::Duration::from_secs(30),
        };
        let (drain, signal) = tokio::sync::watch::channel(Drain::Serve);
        let server = tokio::spawn(serve_until_with(
            listener,
            Arc::clone(&context),
            None,
            signal,
            budget,
        ));
        let (_socket, machine) = live_session(address, &store, owner).await;
        let job = start_job(&store, &machine, Some("hub-test")).await;

        let started = std::time::Instant::now();
        drain.send(Drain::Stop).unwrap();
        let served = tokio::time::timeout(std::time::Duration::from_secs(3), server)
            .await
            .expect("a lost lease must stop the hub at once")
            .unwrap();
        assert!(served.is_ok());
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        assert_eq!(
            aerie_store::jobs::job_status(store.pool(), &job)
                .await
                .unwrap()
                .0,
            "running",
            "a hub that stops at once leaves the row for the takeover to settle"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_capture_report_becomes_a_banner_and_a_closed_session_removes_it() {
        // The agent cannot open a second session to announce a capture — the hub keeps one per
        // machine — so the report travels on the session it already holds. What the test holds to
        // is that the registry follows the session: a report shows up while the session is open,
        // and the session closing is what clears it.
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (drain, signal) = tokio::sync::watch::channel(Drain::Serve);
        let server = tokio::spawn(serve_until(listener, Arc::clone(&context), None, signal));
        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let machine = machine_id.to_string();
        let mut socket = connect(address, &format!("Aerie {machine}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let welcome = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        assert!(matches!(welcome.message, Payload::Welcome(_)));

        let now = aerie_core::now_unix();
        socket
            .send(text(&Envelope::new(Payload::CaptureState(
                aerie_protocol::messages::CaptureState {
                    kind: "screen".to_owned(),
                    account: "ryan".to_owned(),
                    active: true,
                    started: now - 1,
                    ends: now + 600,
                },
            ))))
            .await
            .unwrap();
        // The frame is read in order with everything else on this session, so a second frame is
        // what proves the first was handled rather than merely sent.
        socket
            .send(text(&Envelope::new(Payload::Heartbeat(
                aerie_protocol::messages::Heartbeat {
                    sent_at: now,
                    integrity_hash: String::new(),
                    load1: 0.0,
                },
            ))))
            .await
            .unwrap();
        // Generous because the suite runs this beside hundreds of other tests, and a debug
        // build on a loaded Windows host can take longer than five seconds to schedule the
        // session task that reads the frame.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while std::time::Instant::now() < deadline
            && !crate::captures::list(now)
                .iter()
                .any(|capture| capture.machine == machine)
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let active: Vec<_> = crate::captures::list(now)
            .into_iter()
            .filter(|capture| capture.machine == machine)
            .collect();
        assert_eq!(active.len(), 1, "{active:?}");
        assert_eq!(active[0].machine, machine);
        assert_eq!(active[0].kind, "screen");

        drop(socket);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while std::time::Instant::now() < deadline
            && crate::captures::list(now)
                .iter()
                .any(|capture| capture.machine == machine)
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(
            !crate::captures::list(now)
                .iter()
                .any(|capture| capture.machine == machine),
            "a capture outlived the session that reported it"
        );

        drain.send(Drain::Stop).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), server).await;
        store.close().await;
    }

    #[tokio::test]
    async fn a_persist_report_is_stored_and_answered_with_its_grant() {
        // The exchange that makes an approved persistence change work: the agent reports the
        // hash that is live, the hub records it, an operator approves that hash, and the next
        // report is answered with a signed grant the agent can verify.
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (drain, signal) = tokio::sync::watch::channel(Drain::Serve);
        let server = tokio::spawn(serve_until(listener, Arc::clone(&context), None, signal));
        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let welcome = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        assert!(matches!(welcome.message, Payload::Welcome(_)));

        let path = "/etc/ssh/sshd_config".to_owned();
        let live = "ab".repeat(32);
        socket
            .send(text(&Envelope::new(Payload::PersistStatus(
                aerie_protocol::messages::PersistStatus {
                    pending: vec![aerie_protocol::messages::PersistPending {
                        path: path.clone(),
                        baseline_hash: Some("cd".repeat(32)),
                        live_hash: Some(live.clone()),
                        summary: Some(aerie_core::persist::Summary {
                            added_lines: 2,
                            removed_lines: 0,
                            added: aerie_core::persist::Classes {
                                code: 2,
                                ..aerie_core::persist::Classes::default()
                            },
                            removed: aerie_core::persist::Classes::default(),
                            baseline_bytes: 10,
                            live_bytes: 64,
                            truncated: false,
                        }),
                    }],
                    history: Vec::new(),
                },
            ))))
            .await
            .unwrap();
        let answer = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        let Payload::PersistGrants(grants) = answer.message else {
            panic!("the report must be answered with the grants");
        };
        assert!(grants.grants.is_empty(), "nothing is approved yet");
        let reported =
            aerie_store::persist_approvals::pending(store.pool(), &machine_id.to_string())
                .await
                .unwrap();
        assert_eq!(reported.len(), 1);
        assert_eq!(reported[0].live_hash.as_deref(), Some(live.as_str()));
        // The hub stores the summary that the agent sent, so `persist list` can show an
        // approver what kind of change it is. The row holds no line of the file.
        let summary = reported[0].summary.as_ref().expect("the summary is kept");
        assert_eq!(summary.added_lines, 2);
        assert!(
            !summary.describe().contains(&live),
            "{}",
            summary.describe()
        );

        // The operator approves the reported hash.
        let master = aerie_store::MasterKey::from_bytes([9u8; 32]);
        let argv = aerie_policy::grant::persist_argv(&path, &live);
        let approval = aerie_store::approvals::issue(
            store.pool(),
            &master,
            &machine_id.to_string(),
            &aerie_policy::grant::action_hash(&argv),
            &owner.to_string(),
            600,
        )
        .await
        .unwrap();
        aerie_store::persist_approvals::record_grant(
            store.pool(),
            &approval,
            &machine_id.to_string(),
            &path,
            &live,
            aerie_core::now_unix() + 600,
        )
        .await
        .unwrap();

        // The next report carries the grant, and it is the grant for this path and hash.
        socket
            .send(text(&Envelope::new(Payload::PersistStatus(
                aerie_protocol::messages::PersistStatus::default(),
            ))))
            .await
            .unwrap();
        let answer = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        let Payload::PersistGrants(grants) = answer.message else {
            panic!("the second report must be answered with the grants");
        };
        assert_eq!(grants.grants.len(), 1);
        assert_eq!(grants.grants[0].body.approval_id, approval);
        assert_eq!(
            grants.grants[0].body.action_hash,
            aerie_policy::grant::action_hash(&argv),
            "the grant is bound to the path and the hash"
        );
        assert!(
            aerie_store::persist_approvals::pending(store.pool(), &machine_id.to_string())
                .await
                .unwrap()
                .is_empty(),
            "an empty report clears the pending list"
        );

        drain.send(Drain::Stop).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), server).await;
        store.close().await;
    }

    #[tokio::test]
    async fn a_hello_that_names_another_machine_is_refused() {
        // A copy of an image with a duplicated `agent.json` presents one machine
        // in the credential and another in the hello. Two hosts would then share
        // one identity and take each other's jobs, so the session is refused.
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;

        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        let other = MachineId::new();
        socket
            .send(text(&Envelope::new(Payload::Hello(
                aerie_protocol::messages::Hello {
                    agent_version: "0.0.0".to_owned(),
                    machine_id: Some(other),
                    hostname: "host-a".to_owned(),
                    os: "linux".to_owned(),
                    arch: "x86_64".to_owned(),
                    capabilities: vec![],
                },
            ))))
            .await
            .unwrap();
        let reply = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        match reply.message {
            Payload::Rejected(refused) => assert_eq!(
                refused.reason,
                RejectReason::UnknownMachine,
                "{}",
                refused.message
            ),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn an_agent_enrols_then_reconnects_with_its_secret() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        assert_eq!(secret.len(), 64);

        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let welcome = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        match welcome.message {
            Payload::Welcome(body) => assert_eq!(body.machine_id, machine_id),
            other => panic!("expected welcome, got {other:?}"),
        }

        socket.send(text(&heartbeat())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(context.registry.len().unwrap(), 1);

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_file_request_travels_on_the_session_and_returns_the_result() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;

        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut socket).await;
        // The session loop registers its frame channel after the welcome.
        tokio::time::sleep(Duration::from_millis(100)).await;

        let request = RequestId::new();
        let payload = Payload::FileRead(aerie_protocol::messages::FileRead {
            request,
            path: "/srv/a".to_owned(),
        });
        let machine = machine_id.to_string();
        let worker = tokio::spawn(async move { file_request(&machine, payload, request).await });

        let frame = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        let Payload::FileRead(read) = frame.message else {
            panic!("expected a file read, got {:?}", frame.message);
        };
        assert_eq!(read.request, request);
        let answer = Envelope {
            protocol: PROTOCOL_VERSION,
            request_id: read.request,
            message: Payload::FileResult(FileResult {
                request: read.request,
                path: read.path,
                data_hex: "00ff".to_owned(),
                error: None,
            }),
        };
        socket.send(text(&answer)).await.unwrap();

        let result = worker.await.unwrap().unwrap();
        assert_eq!(result.data_hex, "00ff");
        assert!(result.error.is_none());

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_terminal_request_travels_and_streams_output() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;

        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut socket).await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let terminal_id = RequestId::new().to_string();
        let open = PtyOpen {
            terminal_id: terminal_id.clone(),
            argv: vec!["/bin/cat".to_owned()],
            cwd: "/srv".to_owned(),
            cols: 80,
            rows: 24,
            read_only: false,
            grant: None,
        };
        let machine = machine_id.to_string();
        let worker = tokio::spawn(async move { pty_open(&machine, open).await });

        let frame = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        let Payload::PtyOpen(request) = frame.message else {
            panic!("expected a terminal open, got {:?}", frame.message);
        };
        assert_eq!(request.terminal_id, terminal_id);
        let opened = Envelope::new(Payload::PtyOpened(PtyOpened {
            terminal_id: terminal_id.clone(),
        }));
        socket.send(text(&opened)).await.unwrap();

        let mut stream = worker.await.unwrap().unwrap();
        assert_eq!(stream.events.recv().await, Some(PtyEvent::Opened));

        let chunk = Envelope::new(Payload::PtyOutput(PtyOutput {
            terminal_id: terminal_id.clone(),
            seq: 0,
            data_hex: aerie_core::hash::hex_encode(b"hi"),
        }));
        socket.send(text(&chunk)).await.unwrap();
        assert_eq!(
            stream.events.recv().await,
            Some(PtyEvent::Output(b"hi".to_vec()))
        );

        pty_input(&machine_id.to_string(), &terminal_id, b"x")
            .await
            .unwrap();
        let frame = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        let Payload::PtyInput(input) = frame.message else {
            panic!("expected terminal input, got {:?}", frame.message);
        };
        assert_eq!(input.data_hex, "78");

        pty_close(&machine_id.to_string(), &terminal_id)
            .await
            .unwrap();
        let frame = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        assert!(matches!(frame.message, Payload::PtyClose(_)));

        let closed = Envelope::new(Payload::PtyClosed(aerie_protocol::messages::PtyClosed {
            terminal_id: terminal_id.clone(),
            exit_code: Some(0),
            signal: None,
            duration_ms: 5,
        }));
        socket.send(text(&closed)).await.unwrap();
        assert_eq!(
            stream.events.recv().await,
            Some(PtyEvent::Ended {
                exit_code: Some(0),
                message: None,
            })
        );

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_desktop_open_twice_for_one_session_is_refused() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut socket).await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let machine = machine_id.to_string();
        let open = DesktopOpen {
            session_id: RequestId::new().to_string(),
            image: "example/vnc".to_owned(),
            display: String::new(),
            input: false,
            cols: 1024,
            rows: 768,
        };
        let first = desktop_open(&machine, open.clone()).await.unwrap();
        let frame = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        let Payload::DesktopOpen(sent) = frame.message else {
            panic!("expected a desktop open, got {:?}", frame.message);
        };
        assert_eq!(sent.session_id, first.session_id);

        let error = desktop_open(&machine, open)
            .await
            .expect_err("the second open must be refused");
        assert!(matches!(error, AerieError::Busy(_)), "{error}");
        assert!(
            error.message().contains("already open"),
            "{}",
            error.message()
        );

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_desktop_clipboard_transfer_is_recorded_with_its_reason() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut socket).await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        // The record names a live desktop session, because a paste into a
        // desktop that has ended is not a claim about a surface that exists.
        let machine = machine_id.to_string();
        let session =
            aerie_store::desktop::open(store.pool(), &machine, "example/vnc", ":99", "owner", true)
                .await
                .unwrap();
        let clipboard = DesktopClipboard {
            session_id: session.id.clone(),
            direction: "in".to_owned(),
            text: "hunter2".to_owned(),
            sensitive_reason: "looks like a password".to_owned(),
        };
        socket
            .send(text(&Envelope::new(Payload::DesktopClipboard(clipboard))))
            .await
            .unwrap();

        let rows = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let rows = aerie_store::desktop::transfers(store.pool(), &session.id)
                    .await
                    .unwrap();
                if !rows.is_empty() {
                    break rows;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the clipboard transfer was not recorded");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, "clipboard");
        assert_eq!(rows[0].direction, "in");
        assert_eq!(rows[0].sensitive_reason, "looks like a password");
        assert_eq!(rows[0].bytes, 7);

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_machine_cannot_answer_another_machines_file_request() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let mut machines = Vec::new();
        for _ in 0..2 {
            let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
                .await
                .unwrap();
            let (machine_id, secret) = enrolled(address, &token.token).await;
            let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
            socket.send(text(&hello())).await.unwrap();
            let _ = next_text(&mut socket).await;
            machines.push((machine_id, socket));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;

        let request = RequestId::new();
        let payload = Payload::FileRead(aerie_protocol::messages::FileRead {
            request,
            path: "/srv/a".to_owned(),
        });
        let machine = machines[0].0.to_string();
        let worker = tokio::spawn(async move { file_request(&machine, payload, request).await });
        let frame = Envelope::from_bytes(next_text(&mut machines[0].1).await.as_bytes()).unwrap();
        assert!(matches!(frame.message, Payload::FileRead(_)));

        // The second machine answers a request that was not sent to it.
        let forged = Envelope {
            protocol: PROTOCOL_VERSION,
            request_id: request,
            message: Payload::FileResult(FileResult {
                request,
                path: "/srv/a".to_owned(),
                data_hex: "dead".to_owned(),
                error: None,
            }),
        };
        machines[1].1.send(text(&forged)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            !worker.is_finished(),
            "another machine answered this file request"
        );

        // The machine that was asked still answers it.
        let honest = Envelope {
            protocol: PROTOCOL_VERSION,
            request_id: request,
            message: Payload::FileResult(FileResult {
                request,
                path: "/srv/a".to_owned(),
                data_hex: "00ff".to_owned(),
                error: None,
            }),
        };
        machines[0].1.send(text(&honest)).await.unwrap();
        let result = worker.await.unwrap().unwrap();
        assert_eq!(result.data_hex, "00ff", "the forged answer was used");

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_machine_cannot_reach_another_machines_terminal() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let mut machines = Vec::new();
        for _ in 0..2 {
            let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
                .await
                .unwrap();
            let (machine_id, secret) = enrolled(address, &token.token).await;
            let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
            socket.send(text(&hello())).await.unwrap();
            let _ = next_text(&mut socket).await;
            machines.push((machine_id, socket));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;

        // The terminal belongs to the first machine.
        let terminal_id = RequestId::new().to_string();
        let open = PtyOpen {
            terminal_id: terminal_id.clone(),
            argv: vec!["/bin/cat".to_owned()],
            cwd: "/srv".to_owned(),
            cols: 80,
            rows: 24,
            read_only: false,
            grant: None,
        };
        let machine = machines[0].0.to_string();
        let worker = tokio::spawn(async move { pty_open(&machine, open).await });
        let frame = Envelope::from_bytes(next_text(&mut machines[0].1).await.as_bytes()).unwrap();
        assert!(matches!(frame.message, Payload::PtyOpen(_)));
        let opened = Envelope::new(Payload::PtyOpened(PtyOpened {
            terminal_id: terminal_id.clone(),
        }));
        machines[0].1.send(text(&opened)).await.unwrap();
        let mut stream = worker.await.unwrap().unwrap();
        assert_eq!(stream.events.recv().await, Some(PtyEvent::Opened));

        // The second machine tries to write to that terminal and to end it.
        let chunk = Envelope::new(Payload::PtyOutput(PtyOutput {
            terminal_id: terminal_id.clone(),
            seq: 0,
            data_hex: aerie_core::hash::hex_encode(b"forged"),
        }));
        machines[1].1.send(text(&chunk)).await.unwrap();
        let closed = Envelope::new(Payload::PtyClosed(aerie_protocol::messages::PtyClosed {
            terminal_id: terminal_id.clone(),
            exit_code: Some(0),
            signal: None,
            duration_ms: 1,
        }));
        machines[1].1.send(text(&closed)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;

        // Nothing reached the owner's stream.
        assert!(
            tokio::time::timeout(Duration::from_millis(200), stream.events.recv())
                .await
                .is_err(),
            "another machine reached this terminal"
        );

        // The owner still reaches it.
        machines[0].1.send(text(&chunk)).await.unwrap();
        assert_eq!(
            stream.events.recv().await,
            Some(PtyEvent::Output(b"forged".to_vec()))
        );
        machines[0].1.send(text(&closed)).await.unwrap();
        assert_eq!(
            stream.events.recv().await,
            Some(PtyEvent::Ended {
                exit_code: Some(0),
                message: None,
            })
        );

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_terminal_request_without_a_session_is_refused() {
        let error = pty_open(
            "00000000-0000-0000-0000-000000000000",
            PtyOpen {
                terminal_id: "t1".to_owned(),
                argv: vec!["/bin/cat".to_owned()],
                cwd: "/srv".to_owned(),
                cols: 80,
                rows: 24,
                read_only: true,
                grant: None,
            },
        )
        .await
        .expect_err("a machine without a session has no terminal");
        assert_eq!(error.code(), "not_found");
    }

    #[tokio::test]
    async fn a_file_request_without_a_session_is_refused() {
        let error = file_request(
            "00000000-0000-0000-0000-000000000000",
            Payload::FileRead(aerie_protocol::messages::FileRead {
                request: RequestId::new(),
                path: "/srv/a".to_owned(),
            }),
            RequestId::new(),
        )
        .await
        .expect_err("a machine without a session has no file result");
        assert_eq!(error.code(), "not_found");
    }

    #[tokio::test]
    async fn a_renewal_for_a_revoked_machine_is_refused() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        crate::tls::issue(store.pool(), &machine_id.to_string(), "agent.example")
            .await
            .unwrap();
        aerie_store::pki::revoke_machine_cert(store.pool(), &machine_id.to_string())
            .await
            .unwrap();

        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut socket).await;

        let reply_to = aerie_core::RequestId::new();
        let request = Envelope {
            protocol: PROTOCOL_VERSION,
            request_id: reply_to,
            message: Payload::CertRenew(CertRenew { reply_to }),
        };
        socket.send(text(&request)).await.unwrap();

        let answer = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        assert_eq!(answer.request_id, reply_to);
        match answer.message {
            Payload::Rejected(body) => assert_eq!(body.reason, RejectReason::RevokedMachine),
            other => panic!("expected a refusal, got {other:?}"),
        }

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn an_active_machine_receives_a_renewed_certificate() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        crate::tls::issue(store.pool(), &machine_id.to_string(), "agent.example")
            .await
            .unwrap();

        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut socket).await;

        let reply_to = aerie_core::RequestId::new();
        let request = Envelope {
            protocol: PROTOCOL_VERSION,
            request_id: reply_to,
            message: Payload::CertRenew(CertRenew { reply_to }),
        };
        socket.send(text(&request)).await.unwrap();

        let answer = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        match answer.message {
            Payload::CertIssued(body) => {
                assert_eq!(body.reply_to, reply_to);
                assert!(body.cert_pem.contains("CERTIFICATE"));
                assert!(body.key_pem.contains("PRIVATE KEY"));
                assert!(body.not_after > aerie_core::now_unix());
            }
            other => panic!("expected a certificate, got {other:?}"),
        }

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_queued_job_is_dispatched_to_the_agent() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut socket).await;

        let argv = vec!["uname".to_owned(), "-a".to_owned()];
        let job_id = aerie_core::JobId::new().to_string();
        aerie_store::jobs::create_job(
            store.pool(),
            &aerie_store::jobs::NewJob {
                machine_id: &machine_id.to_string(),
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
            &job_id,
        )
        .await
        .unwrap();

        // The dispatch tick is 200 ms, so a few frames may arrive first.
        let mut dispatched = false;
        for _ in 0..20 {
            let frame = socket.next().await.unwrap().unwrap();
            let text = frame.into_text().unwrap();
            let Ok(envelope) = Envelope::from_bytes(text.as_bytes()) else {
                continue;
            };
            if let Payload::JobStart(start) = envelope.message {
                assert_eq!(start.job_id.to_string(), job_id);
                assert_eq!(start.argv, argv);
                assert!(start.grant.is_none(), "an unapproved job has no grant");
                dispatched = true;
                break;
            }
        }
        assert!(dispatched, "no job.start frame arrived");
        let (status, _) = aerie_store::jobs::job_status(store.pool(), &job_id)
            .await
            .unwrap();
        assert_eq!(status, "running");

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn an_approved_job_start_carries_a_grant() {
        let (context, store, owner) = context().await;
        let master = aerie_store::secret_store::MasterKey::from_bytes([9u8; 32]);
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut socket).await;

        let machine = machine_id.to_string();
        let argv = vec!["rm".to_owned(), "-rf".to_owned(), "/var/tmp/x".to_owned()];
        let action_hash = aerie_policy::grant::action_hash(&argv);
        let approval = aerie_store::approvals::issue(
            store.pool(),
            &master,
            &machine,
            &action_hash,
            &owner.to_string(),
            300,
        )
        .await
        .unwrap();
        let job_id = aerie_core::JobId::new().to_string();
        assert!(
            aerie_store::approvals::consume_and_queue(
                store.pool(),
                &approval,
                &aerie_store::jobs::NewJob {
                    machine_id: &machine,
                    conversation_id: None,
                    argv: &argv,
                    cwd: "/tmp",
                    env_json: "{}",
                    risk_class: "R2",
                    network_policy: "none",
                    requested_by: None,
                    container: None,
                    secrets_json: "[]",
                },
                &job_id,
            )
            .await
            .unwrap()
        );

        let start = job_start(&mut socket).await;
        assert_eq!(start.job_id.to_string(), job_id);
        assert_eq!(start.risk_class, aerie_policy::RiskClass::R2);
        let grant = start.grant.expect("the approved job carries a grant");
        assert_eq!(grant.body.approval_id, approval);
        let row = aerie_store::approvals::get(store.pool(), &approval)
            .await
            .unwrap()
            .expect("the approval row exists");
        assert_eq!(grant.body.expires_at, row.expires_at);
        assert_eq!(grant.body.machine_id, machine);
        assert_eq!(grant.body.action_hash, action_hash);
        assert!(!grant.signature.is_empty());
        // The grant verifies under the public half, which is all an agent has.
        let key = aerie_store::hub_keys::active(store.pool())
            .await
            .unwrap()
            .unwrap();
        let public: [u8; 32] = aerie_core::hash::hex_decode(&key.public_key)
            .unwrap()
            .try_into()
            .unwrap();
        let verifying = ed25519_dalek::VerifyingKey::from_bytes(&public).unwrap();
        grant
            .verify(&verifying, &action_hash, aerie_core::now_unix())
            .unwrap();
        assert_eq!(grant.key_id, key.key_id);

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_fleet_hold_stops_dispatch_and_a_release_resumes_it() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut socket).await;

        aerie_store::fleet::set_hold(store.pool(), "drill")
            .await
            .unwrap();
        let argv = vec!["uname".to_owned()];
        let job_id = aerie_core::JobId::new().to_string();
        aerie_store::jobs::create_job(
            store.pool(),
            &aerie_store::jobs::NewJob {
                machine_id: &machine_id.to_string(),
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
            &job_id,
        )
        .await
        .unwrap();

        // Five ticks is a second of dispatch that must not happen.
        let mut dispatched = false;
        for _ in 0..10 {
            let Ok(Some(Ok(frame))) =
                tokio::time::timeout(std::time::Duration::from_millis(100), socket.next()).await
            else {
                continue;
            };
            let text = frame.into_text().unwrap();
            let Ok(envelope) = Envelope::from_bytes(text.as_bytes()) else {
                continue;
            };
            if matches!(envelope.message, Payload::JobStart(_)) {
                dispatched = true;
            }
        }
        assert!(!dispatched, "a held fleet dispatched a job");
        let (status, _) = aerie_store::jobs::job_status(store.pool(), &job_id)
            .await
            .unwrap();
        assert_eq!(status, "queued");

        aerie_store::fleet::clear_hold(store.pool()).await.unwrap();
        let mut dispatched = false;
        for _ in 0..20 {
            let frame = socket.next().await.unwrap().unwrap();
            let text = frame.into_text().unwrap();
            let Ok(envelope) = Envelope::from_bytes(text.as_bytes()) else {
                continue;
            };
            if let Payload::JobStart(start) = envelope.message {
                assert_eq!(start.job_id.to_string(), job_id);
                dispatched = true;
                break;
            }
        }
        assert!(dispatched, "the release did not resume dispatch");

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_quarantined_machine_receives_no_job() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut socket).await;

        aerie_store::jobs::set_machine_status(store.pool(), &machine_id.to_string(), "quarantined")
            .await
            .unwrap();
        let argv = vec!["uname".to_owned()];
        let job_id = aerie_core::JobId::new().to_string();
        aerie_store::jobs::create_job(
            store.pool(),
            &aerie_store::jobs::NewJob {
                machine_id: &machine_id.to_string(),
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
            &job_id,
        )
        .await
        .unwrap();

        let mut dispatched = false;
        for _ in 0..10 {
            let Ok(Some(Ok(frame))) =
                tokio::time::timeout(std::time::Duration::from_millis(100), socket.next()).await
            else {
                continue;
            };
            let text = frame.into_text().unwrap();
            let Ok(envelope) = Envelope::from_bytes(text.as_bytes()) else {
                continue;
            };
            if matches!(envelope.message, Payload::JobStart(_)) {
                dispatched = true;
            }
        }
        assert!(!dispatched, "a quarantined machine received a job");
        let (status, _) = aerie_store::jobs::job_status(store.pool(), &job_id)
            .await
            .unwrap();
        assert_eq!(status, "queued");

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn an_output_chunk_and_an_exit_are_recorded() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut socket).await;

        let argv = vec!["uname".to_owned()];
        let job_id = aerie_core::JobId::new();
        aerie_store::jobs::create_job(
            store.pool(),
            &aerie_store::jobs::NewJob {
                machine_id: &machine_id.to_string(),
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
            &job_id.to_string(),
        )
        .await
        .unwrap();
        aerie_store::jobs::mark_running(store.pool(), &job_id.to_string())
            .await
            .unwrap();

        let output = Envelope::new(Payload::JobOutput(aerie_protocol::messages::JobOutput {
            job_id,
            seq: 0,
            stream: aerie_protocol::messages::Stream::Stdout,
            data_hex: aerie_core::hash::hex_encode(b"hello from the agent\n"),
            redacted: false,
        }));
        socket.send(text(&output)).await.unwrap();
        let exit = Envelope::new(Payload::JobExit(aerie_protocol::messages::JobExit {
            job_id,
            exit_code: Some(0),
            signal: None,
            duration_ms: 12,
            truncated: false,
            reason: None,
        }));
        socket.send(text(&exit)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;

        assert_eq!(
            context.registry.len().unwrap(),
            1,
            "the session ended before the output arrived"
        );
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM job_outputs")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(rows, 1, "the hub stored no output row");
        let tail = aerie_store::jobs::read_tail(
            store.pool(),
            &job_id.to_string(),
            aerie_store::jobs::Stream::Stdout,
            1024,
        )
        .await
        .unwrap();
        assert_eq!(tail, "hello from the agent\n");
        let (status, code) = aerie_store::jobs::job_status(store.pool(), &job_id.to_string())
            .await
            .unwrap();
        assert_eq!(status, "exited");
        assert_eq!(code, Some(0));

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_cancel_request_reaches_the_agent_once() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut socket).await;

        let argv = vec!["uname".to_owned()];
        let job_id = aerie_core::JobId::new().to_string();
        aerie_store::jobs::create_job(
            store.pool(),
            &aerie_store::jobs::NewJob {
                machine_id: &machine_id.to_string(),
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
            &job_id,
        )
        .await
        .unwrap();
        // Take the job out of the queue, so only the cancel path can fire.
        aerie_store::jobs::mark_running(store.pool(), &job_id)
            .await
            .unwrap();
        aerie_store::jobs::request_cancel_with_reason(
            store.pool(),
            &job_id,
            aerie_store::jobs::CancelReason::Fleet,
        )
        .await
        .unwrap();

        let mut cancelled = false;
        for _ in 0..20 {
            let frame = socket.next().await.unwrap().unwrap();
            let text = frame.into_text().unwrap();
            let Ok(envelope) = Envelope::from_bytes(text.as_bytes()) else {
                continue;
            };
            if let Payload::JobCancel(cancel) = envelope.message {
                assert_eq!(cancel.job_id.to_string(), job_id);
                assert_eq!(
                    cancel.reason, "fleet",
                    "the wire carries the reason code and not prose"
                );
                cancelled = true;
                break;
            }
        }
        assert!(cancelled, "no job.cancel frame arrived");
        assert!(
            aerie_store::jobs::pending_cancels(store.pool(), &machine_id.to_string())
                .await
                .unwrap()
                .is_empty()
        );

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_lost_chunk_fails_the_job_without_dropping_the_session() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut socket).await;

        let job_id = aerie_core::JobId::new();
        let argv = vec!["uname".to_owned()];
        aerie_store::jobs::create_job(
            store.pool(),
            &aerie_store::jobs::NewJob {
                machine_id: &machine_id.to_string(),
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
            &job_id.to_string(),
        )
        .await
        .unwrap();
        aerie_store::jobs::mark_running(store.pool(), &job_id.to_string())
            .await
            .unwrap();

        // Sequence 0 arrives, sequence 1 is lost, sequence 2 arrives.
        for seq in [0u64, 2] {
            let chunk = Envelope::new(Payload::JobOutput(aerie_protocol::messages::JobOutput {
                job_id,
                seq,
                stream: aerie_protocol::messages::Stream::Stdout,
                data_hex: aerie_core::hash::hex_encode(b"x"),
                redacted: false,
            }));
            socket.send(text(&chunk)).await.unwrap();
        }
        let exit = Envelope::new(Payload::JobExit(aerie_protocol::messages::JobExit {
            job_id,
            exit_code: Some(0),
            signal: None,
            duration_ms: 5,
            truncated: false,
            reason: None,
        }));
        socket.send(text(&exit)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;

        let (status, code) = aerie_store::jobs::job_status(store.pool(), &job_id.to_string())
            .await
            .unwrap();
        assert_eq!(
            status, "failed",
            "a clean exit with lost output is a failure"
        );
        assert_eq!(code, Some(0));
        let gap: i64 = sqlx::query_scalar("SELECT output_gap FROM jobs WHERE id = $1")
            .bind(job_id.to_string())
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(gap, 1);
        // The session survived, so the next job can still reach the machine.
        assert_eq!(context.registry.len().unwrap(), 1);

        server.abort();
        store.close().await;
    }

    /// Reads frames until one of the wanted family arrives, or the budget runs
    /// out. The dispatch tick interleaves with heartbeats, so a test cannot
    /// assume the next frame is the one it wants.
    async fn read_until<F>(
        socket: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        mut matches: F,
    ) -> Option<Envelope>
    where
        F: FnMut(&Payload) -> bool,
    {
        for _ in 0..40 {
            let frame = socket.next().await?.ok()?;
            let text = frame.into_text().ok()?;
            let Ok(envelope) = Envelope::from_bytes(text.as_bytes()) else {
                continue;
            };
            if matches(&envelope.message) {
                return Some(envelope);
            }
        }
        None
    }

    async fn queue_job(store: &Store, machine_id: &MachineId) -> String {
        let job_id = aerie_core::JobId::new().to_string();
        let argv = vec!["uname".to_owned()];
        aerie_store::jobs::create_job(
            store.pool(),
            &aerie_store::jobs::NewJob {
                machine_id: &machine_id.to_string(),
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
            &job_id,
        )
        .await
        .unwrap();
        job_id
    }

    /// Creates one task that names one machine and one argv.
    async fn task_for(
        store: &Store,
        owner: &UserId,
        parent: Option<&str>,
        machine: &MachineId,
        argv: &[&str],
    ) -> String {
        let payload = serde_json::json!({
            "machine": machine.to_string(),
            "argv": argv,
        });
        aerie_store::tasks::create(
            store.pool(),
            "a task",
            parent,
            &owner.to_string(),
            &payload.to_string(),
        )
        .await
        .unwrap()
    }

    fn job_exit(job_id: aerie_core::JobId, exit_code: i32) -> Envelope {
        Envelope::new(Payload::JobExit(aerie_protocol::messages::JobExit {
            job_id,
            exit_code: Some(exit_code),
            signal: None,
            duration_ms: 5,
            truncated: false,
            reason: None,
        }))
    }

    /// Waits for one job start, or fails when the machine gets none.
    async fn job_start(
        socket: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> aerie_protocol::messages::JobStart {
        let envelope = tokio::time::timeout(
            Duration::from_secs(5),
            read_until(socket, |payload| matches!(payload, Payload::JobStart(_))),
        )
        .await
        .expect("the machine got no job.start")
        .expect("the machine closed before job.start");
        let Payload::JobStart(start) = envelope.message else {
            panic!("expected job.start");
        };
        start
    }

    /// Returns true when the machine gets no job start within a short window.
    async fn receives_no_job_start(
        socket: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> bool {
        tokio::time::timeout(
            Duration::from_millis(300),
            read_until(socket, |payload| matches!(payload, Payload::JobStart(_))),
        )
        .await
        .is_err()
    }

    /// Polls [`crate::tasks::collect`] until the task ends.
    async fn collected(context: &Arc<HubContext>, task_id: &str) -> String {
        for _ in 0..50 {
            if let Some(result) = crate::tasks::collect(context, task_id).await.unwrap() {
                return result;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("task {task_id} did not end");
    }

    #[tokio::test]
    async fn two_machines_run_their_own_tasks() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        // Two enrolled machines, both active, each with its own session.
        let mut enrolled_machines = Vec::new();
        for _ in 0..2 {
            let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
                .await
                .unwrap();
            let (machine_id, secret) = enrolled(address, &token.token).await;
            let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
            socket.send(text(&hello())).await.unwrap();
            let _ = next_text(&mut socket).await;
            aerie_store::jobs::set_machine_status(store.pool(), &machine_id.to_string(), "active")
                .await
                .unwrap();
            enrolled_machines.push((machine_id, socket));
        }
        let (first_id, mut first) = enrolled_machines.remove(0);
        let (second_id, mut second) = enrolled_machines.remove(0);

        // The parent names the first machine and ends with exit zero there.
        let parent = task_for(&store, &owner, None, &first_id, &["uname", "-a"]).await;
        let parent_job = crate::tasks::dispatch(&context, &parent).await.unwrap();
        let start = job_start(&mut first).await;
        assert_eq!(start.job_id.to_string(), parent_job);
        let output = Envelope::new(Payload::JobOutput(aerie_protocol::messages::JobOutput {
            job_id: start.job_id,
            seq: 0,
            stream: aerie_protocol::messages::Stream::Stdout,
            data_hex: aerie_core::hash::hex_encode(b"aerie\n"),
            redacted: false,
        }));
        first.send(text(&output)).await.unwrap();
        first.send(text(&job_exit(start.job_id, 0))).await.unwrap();

        let result = collected(&context, &parent).await;
        let value: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value["exit_code"], 0);
        let stored = aerie_store::tasks::get(store.pool(), &parent)
            .await
            .unwrap();
        assert_eq!(stored.state, "done");

        // The second machine never saw the parent's job.
        assert!(
            receives_no_job_start(&mut second).await,
            "the second machine got the parent's job"
        );

        // The child names the second machine and ends with a non-zero exit.
        let child = task_for(&store, &owner, Some(&parent), &second_id, &["uname", "-a"]).await;
        let child_job = crate::tasks::dispatch(&context, &child).await.unwrap();
        let start = job_start(&mut second).await;
        assert_eq!(start.job_id.to_string(), child_job);
        assert_ne!(start.job_id.to_string(), parent_job);
        second.send(text(&job_exit(start.job_id, 2))).await.unwrap();

        let result = collected(&context, &child).await;
        let value: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value["exit_code"], 2);
        let stored = aerie_store::tasks::get(store.pool(), &child).await.unwrap();
        assert_eq!(stored.state, "failed");

        // The first machine never saw the child's job.
        assert!(
            receives_no_job_start(&mut first).await,
            "the first machine got the child's job"
        );

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn two_machines_run_their_own_jobs_and_the_queue_survives_a_restart() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        // Two machines, each with its own token, secret, and session.
        let mut machines = Vec::new();
        for _ in 0..2 {
            let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
                .await
                .unwrap();
            let (machine_id, secret) = enrolled(address, &token.token).await;
            let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
            socket.send(text(&hello())).await.unwrap();
            let _ = next_text(&mut socket).await;
            machines.push((machine_id, socket));
        }
        assert_eq!(context.registry.len().unwrap(), 2);

        // One job for each, and each machine sees only its own.
        let first_job = queue_job(&store, &machines[0].0).await;
        let second_job = queue_job(&store, &machines[1].0).await;
        for (index, (_, socket)) in machines.iter_mut().enumerate() {
            let expected = if index == 0 { &first_job } else { &second_job };
            let other = if index == 0 { &second_job } else { &first_job };
            let envelope = read_until(socket, |payload| matches!(payload, Payload::JobStart(_)))
                .await
                .expect("no job.start arrived");
            let Payload::JobStart(start) = envelope.message else {
                panic!("expected job.start");
            };
            assert_eq!(start.job_id.to_string(), *expected);
            assert_ne!(start.job_id.to_string(), *other);
        }

        // A cancel reaches the second machine only.
        aerie_store::jobs::request_cancel(store.pool(), &second_job)
            .await
            .unwrap();
        let envelope = read_until(&mut machines[1].1, |payload| {
            matches!(payload, Payload::JobCancel(_))
        })
        .await
        .expect("no job.cancel arrived");
        let Payload::JobCancel(cancel) = envelope.message else {
            panic!("expected job.cancel");
        };
        assert_eq!(cancel.job_id.to_string(), second_job);

        // Both jobs finish.
        for (index, job) in [&first_job, &second_job].iter().enumerate() {
            aerie_store::jobs::finish_job(
                store.pool(),
                job,
                aerie_store::jobs::JobStatus::Exited,
                Some(index as i32),
                None,
            )
            .await
            .unwrap();
        }

        // A restart: the listener stops, the store stays, and a new listener
        // picks up work that was queued while nothing was listening.
        server.abort();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let queued_while_down = queue_job(&store, &machines[0].0).await;

        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));
        let (machine_id, _) = machines.remove(0);
        let token_secret = aerie_store::enrolment::rotate_secret(store.pool(), &machine_id)
            .await
            .unwrap();
        // The aborted listener releases its session when its task is dropped, and a
        // loaded machine can take longer than a fixed sleep. The subject here is the
        // queued job, not how fast a session goes away, so the connection is retried
        // until the old one is gone instead of guessed at.
        let mut envelope = None;
        for attempt in 0..20 {
            let mut socket = connect(address, &format!("Aerie {machine_id}:{token_secret}")).await;
            socket.send(text(&hello())).await.unwrap();
            let _ = next_text(&mut socket).await;
            if let Some(found) = read_until(&mut socket, |payload| {
                matches!(payload, Payload::JobStart(_))
            })
            .await
            {
                envelope = Some(found);
                break;
            }
            tokio::time::sleep(Duration::from_millis(50 * (attempt + 1))).await;
        }
        let envelope = envelope.expect("the queued job did not survive the restart");
        let Payload::JobStart(start) = envelope.message else {
            panic!("expected job.start");
        };
        assert_eq!(start.job_id.to_string(), queued_while_down);

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_machine_cannot_write_into_another_machines_job() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let mut machines = Vec::new();
        for _ in 0..2 {
            let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
                .await
                .unwrap();
            let (machine_id, secret) = enrolled(address, &token.token).await;
            let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
            socket.send(text(&hello())).await.unwrap();
            let _ = next_text(&mut socket).await;
            machines.push((machine_id, socket));
        }

        // The job belongs to the first machine, which receives it.
        let job_id = queue_job(&store, &machines[0].0).await;
        let envelope = read_until(&mut machines[0].1, |payload| {
            matches!(payload, Payload::JobStart(_))
        })
        .await
        .expect("no job.start arrived");
        let Payload::JobStart(start) = envelope.message else {
            panic!("expected job.start");
        };
        assert_eq!(start.job_id.to_string(), job_id);

        // The second machine tries to speak for that job.
        let foreign = Envelope::new(Payload::JobOutput(aerie_protocol::messages::JobOutput {
            job_id: start.job_id,
            seq: 0,
            stream: aerie_protocol::messages::Stream::Stdout,
            data_hex: aerie_core::hash::hex_encode(b"not mine"),
            redacted: false,
        }));
        machines[1].1.send(text(&foreign)).await.unwrap();
        let exit = Envelope::new(Payload::JobExit(aerie_protocol::messages::JobExit {
            job_id: start.job_id,
            exit_code: Some(0),
            signal: None,
            duration_ms: 1,
            truncated: false,
            reason: None,
        }));
        machines[1].1.send(text(&exit)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;

        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM job_outputs WHERE job_id = $1")
            .bind(&job_id)
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(rows, 0, "another machine stored output for this job");
        let (status, code) = aerie_store::jobs::job_status(store.pool(), &job_id)
            .await
            .unwrap();
        assert_eq!(status, "running", "another machine settled this job");
        assert_eq!(code, None);

        // The owner is still believed, and it settles the job once.
        let own = Envelope::new(Payload::JobOutput(aerie_protocol::messages::JobOutput {
            job_id: start.job_id,
            seq: 0,
            stream: aerie_protocol::messages::Stream::Stdout,
            data_hex: aerie_core::hash::hex_encode(b"mine"),
            redacted: false,
        }));
        machines[0].1.send(text(&own)).await.unwrap();
        machines[0].1.send(text(&exit)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;

        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM job_outputs WHERE job_id = $1")
            .bind(&job_id)
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(rows, 1, "the owner's output was refused");
        let (status, code) = aerie_store::jobs::job_status(store.pool(), &job_id)
            .await
            .unwrap();
        assert_eq!(status, "exited");
        assert_eq!(code, Some(0));

        // A second exit must not overwrite the code that a task already read.
        let again = Envelope::new(Payload::JobExit(aerie_protocol::messages::JobExit {
            job_id: start.job_id,
            exit_code: Some(9),
            signal: None,
            duration_ms: 2,
            truncated: false,
            reason: None,
        }));
        machines[0].1.send(text(&again)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let (status, code) = aerie_store::jobs::job_status(store.pool(), &job_id)
            .await
            .unwrap();
        assert_eq!(status, "exited");
        assert_eq!(code, Some(0), "a second exit overwrote the exit code");

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_retry_reclaims_the_enrolment_instead_of_orphaning_it() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (first_id, first_secret) = enrolled(address, &token.token).await;
        // The agent never read the receipt. A retry with the same token on the
        // same host reclaims the row instead of creating a second machine.
        let (second_id, second_secret) = enrolled(address, &token.token).await;
        assert_eq!(second_id, first_id);
        assert_ne!(second_secret, first_secret);

        let machines: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM machines")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(machines, 1);

        // The old secret is dead, so the retry did not leave two live keys.
        let mut stale = connect(address, &format!("Aerie {first_id}:{first_secret}")).await;
        stale.send(text(&hello())).await.unwrap();
        let reply = Envelope::from_bytes(next_text(&mut stale).await.as_bytes()).unwrap();
        assert!(matches!(
            reply.message,
            Payload::Rejected(Rejected {
                reason: RejectReason::UnknownMachine,
                ..
            })
        ));

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn an_enrolled_machine_starts_pending() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let status: String = sqlx::query_scalar("SELECT status FROM machines WHERE id = $1")
            .bind(machine_id.to_string())
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(status, "pending");

        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut socket).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let status: String = sqlx::query_scalar("SELECT status FROM machines WHERE id = $1")
            .bind(machine_id.to_string())
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(status, "active");

        server.abort();
        store.close().await;
    }

    /// Waits for the session registry to empty after a socket is dropped.
    ///
    /// A dropped socket is noticed by the session task, not by the caller, so a
    /// test that asserts emptiness straight away can observe the session of the
    /// enrolment that just finished.
    async fn registry_settles(context: &Arc<HubContext>) -> bool {
        for _ in 0..50 {
            if context.registry.is_empty().unwrap_or(false) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    #[tokio::test]
    async fn a_wrong_secret_is_refused() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, _secret) = enrolled(address, &token.token).await;

        let mut socket = connect(address, &format!("Aerie {machine_id}:{}", "00".repeat(32))).await;
        socket.send(text(&hello())).await.unwrap();
        let reply = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        assert!(matches!(
            reply.message,
            Payload::Rejected(Rejected {
                reason: RejectReason::UnknownMachine,
                ..
            })
        ));
        assert!(
            registry_settles(&context).await,
            "the refused session left a slot behind"
        );

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn an_unknown_token_is_refused() {
        let (context, store, _owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let mut socket = connect(
            address,
            &format!("Aerie-Enrol {}:{ATTEMPT}", "ab".repeat(32)),
        )
        .await;
        socket.send(text(&hello())).await.unwrap();
        let reply = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        assert!(matches!(
            reply.message,
            Payload::Rejected(Rejected {
                reason: RejectReason::BadEnrolmentToken,
                ..
            })
        ));

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_connection_without_a_credential_is_refused() {
        let (context, store, _owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let request = format!("ws://{address}/agent")
            .into_client_request()
            .unwrap();
        assert!(tokio_tungstenite::connect_async(request).await.is_err());

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_second_session_replaces_the_first() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context), None));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let credential = format!("Aerie {machine_id}:{secret}");

        let mut first = connect(address, &credential).await;
        first.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut first).await;

        let mut second = connect(address, &credential).await;
        second.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut second).await;

        // The first session is stale, so its next frame ends it.
        let _ = first.send(text(&heartbeat())).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(context.registry.len().unwrap(), 1);

        server.abort();
        store.close().await;
    }
}
