//! The stdio transport for an MCP server.
//!
//! A stdio server is a child process. It reads JSON-RPC 2.0 requests from
//! standard input and writes one response per line to standard output. The
//! protocol is newline-delimited JSON, and this module sends one request at a
//! time.
//!
//! # Limits
//!
//! Every request has a timeout. Every response has a size cap, and a response
//! above the cap is refused. A server that does not answer, or that sends a
//! response above the cap, is quarantined. A quarantined server refuses every
//! further call, so its tools cannot stay in use.
//!
//! # Sandbox
//!
//! [`Server::spawn`] starts a plain child process. The caller applies the
//! sandbox wrapper from `crates/agent` before it calls this function. This
//! module does not weaken that wrapper: it adds no network path, no file path,
//! and no signal that the caller did not ask for.
//!
//! # Strict schema
//!
//! A tool entry and every result schema in this module refuse an unknown field.
//! A field that this build does not understand is a field it cannot honour, so
//! the response is an error.

use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use aerie_core::{AerieError, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::task::JoinHandle;

use crate::ToolName;

/// The default time that one call may take.
const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// The default maximum size of one response line, in bytes.
const DEFAULT_MAX_RESPONSE_BYTES: usize = 1024 * 1024;
/// The maximum number of stderr lines that this module keeps.
const MAX_STDERR_LINES: usize = 256;
/// The maximum number of characters that this module keeps from one stderr line.
const MAX_STDERR_LINE_CHARS: usize = 2048;
/// The time that `close` waits for a stopped process before it kills the group.
const CLOSE_GRACE: Duration = Duration::from_secs(2);

/// The limits of one server.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    /// The time that one call may take.
    pub call_timeout: Duration,
    /// The maximum size of one response line, in bytes.
    ///
    /// This value is a refusal limit, not a truncation limit. A response above
    /// the cap fails and quarantines the server. The response is never cut
    /// down to fit.
    pub max_response_bytes: usize,
}

impl Default for Limits {
    /// Returns the default limits: 30 seconds and 1 MiB.
    fn default() -> Self {
        Self {
            call_timeout: DEFAULT_CALL_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }
}

/// One tool that an MCP server declares.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Tool {
    /// The tool name without a namespace.
    pub name: String,
    /// The description that the server gives the tool.
    ///
    /// The value is empty when the server gives no description.
    #[serde(default)]
    pub description: String,
    /// The JSON schema of the tool input.
    pub input_schema: Value,
}

/// A running stdio MCP server.
pub struct Server {
    /// The child process.
    child: Child,
    /// The child's standard input. `None` after close.
    stdin: Option<ChildStdin>,
    /// The child's standard output.
    stdout: BufReader<ChildStdout>,
    /// The counter for request identifiers.
    next_id: u64,
    /// The request timeout and the response cap.
    limits: Limits,
    /// The file roots that the manifest declares.
    roots: Vec<PathBuf>,
    /// The captured stderr lines.
    stderr: Arc<Mutex<Vec<String>>>,
    /// The task that reads stderr.
    stderr_task: JoinHandle<()>,
    /// The names that `list_tools` returned. `None` before the first list.
    declared: Option<Vec<String>>,
    /// The reason for the quarantine, when the server is quarantined.
    quarantine: Option<String>,
}

impl Server {
    /// Starts a child process that speaks MCP over stdio.
    ///
    /// The function refuses a program that holds a path separator, and a root
    /// that is not absolute. It clears the inherited environment and passes
    /// only the entries in `env`. It records `roots` for the file-access check
    /// in [`Server::permits_path`].
    ///
    /// The caller applies the sandbox wrapper from `crates/agent`. This
    /// function starts a plain child process and does not weaken the wrapper.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the program is empty, holds a path
    /// separator, or when a root is relative. Returns [`AerieError::Config`]
    /// when the process cannot start.
    pub fn spawn(
        program: &str,
        args: &[String],
        env: &[(String, String)],
        roots: &[PathBuf],
        limits: Limits,
    ) -> Result<Self> {
        if program.is_empty() {
            return Err(AerieError::Invalid(
                "the MCP server program is empty".to_owned(),
            ));
        }
        for separator in ['/', '\\'] {
            if program.contains(separator) {
                return Err(AerieError::Invalid(format!(
                    "the MCP server program {program} holds the path separator {separator}, \
                     and a program must be a bare name"
                )));
            }
        }
        for root in roots {
            if !root.is_absolute() {
                return Err(AerieError::Invalid(format!(
                    "the MCP server root {} is relative, and a root must be absolute",
                    root.display()
                )));
            }
        }

        let mut command = Command::new(program);
        command
            .args(args)
            .env_clear()
            .envs(env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);

        let mut child = command.spawn().map_err(|error| {
            AerieError::Config(format!("cannot start the MCP server {program}: {error}"))
        })?;
        let stdin = child.stdin.take().ok_or_else(|| {
            AerieError::Internal("the MCP server has no standard input pipe".to_owned())
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            AerieError::Internal("the MCP server has no standard output pipe".to_owned())
        })?;
        let stderr = child.stderr.take().ok_or_else(|| {
            AerieError::Internal("the MCP server has no standard error pipe".to_owned())
        })?;
        let stderr_lines = Arc::new(Mutex::new(Vec::new()));
        let stderr_task = tokio::spawn(capture_stderr(stderr, Arc::clone(&stderr_lines)));

        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
            next_id: 1,
            limits,
            roots: roots.to_vec(),
            stderr: stderr_lines,
            stderr_task,
            declared: None,
            quarantine: None,
        })
    }

    /// Sends `initialize` and the `notifications/initialized` notification.
    ///
    /// Returns the value of `serverInfo.name`, or an empty string when the
    /// server does not send a name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Busy`] when the server does not answer within the
    /// call timeout, and [`AerieError::Protocol`] when the response is not
    /// valid, holds an unknown field, or reports an error. A timeout
    /// quarantines the server.
    pub async fn initialize(&mut self, client_name: &str, client_version: &str) -> Result<String> {
        let params = json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": client_name, "version": client_version},
        });
        let value = self.request("initialize", Some(params)).await?;
        let parsed: InitializeResult = serde_json::from_value(value).map_err(|error| {
            AerieError::Protocol(format!("the initialize result is not valid: {error}"))
        })?;
        self.notify("notifications/initialized").await?;
        Ok(parsed.server_info.name.unwrap_or_default())
    }

    /// Sends `tools/list` and returns the declared tools.
    ///
    /// The function also records the names as the allowlist for
    /// [`Server::call_tool`].
    ///
    /// # Errors
    ///
    /// Returns an error when the call fails. A tool entry with an unknown
    /// field is refused.
    pub async fn list_tools(&mut self) -> Result<Vec<Tool>> {
        let value = self.request("tools/list", None).await?;
        let parsed: ToolsListResult = serde_json::from_value(value).map_err(|error| {
            AerieError::Protocol(format!("the tools/list result is not valid: {error}"))
        })?;
        self.declared = Some(parsed.tools.iter().map(|tool| tool.name.clone()).collect());
        Ok(parsed.tools)
    }

    /// Sends `tools/call` and returns the text content joined by newline.
    ///
    /// The name is the tool name without a namespace. A name that the server
    /// did not declare in [`Server::list_tools`] is refused. A namespaced name
    /// is refused, because the caller holds the namespace in [`ToolName`] and
    /// must pass the tool part only.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::PolicyDenied`] when the server is quarantined or
    /// the tool is not declared. Returns [`AerieError::Protocol`] when the
    /// server reports an error, when `isError` is true, or when the response is
    /// not valid.
    pub async fn call_tool(&mut self, name: &str, arguments: &Value) -> Result<String> {
        if ToolName::parse(name).is_ok() {
            return Err(AerieError::PolicyDenied(format!(
                "the tool name {name} is namespaced, and a caller must pass the tool part only"
            )));
        }
        if let Some(declared) = &self.declared
            && !declared.iter().any(|tool| tool == name)
        {
            return Err(AerieError::PolicyDenied(format!(
                "the server did not declare the tool {name}, and an undeclared tool is denied"
            )));
        }
        let params = json!({"name": name, "arguments": arguments});
        let value = self.request("tools/call", Some(params)).await?;
        let parsed: CallToolResult = serde_json::from_value(value).map_err(|error| {
            AerieError::Protocol(format!("the tools/call result is not valid: {error}"))
        })?;
        let mut texts = Vec::with_capacity(parsed.content.len());
        for item in parsed.content {
            if item.kind != "text" {
                return Err(AerieError::Protocol(format!(
                    "the tool result holds the content type {}, and only text is supported",
                    item.kind
                )));
            }
            texts.push(item.text);
        }
        let text = texts.join("\n");
        if parsed.is_error {
            return Err(AerieError::Protocol(format!(
                "the MCP server reported an error: {text}"
            )));
        }
        Ok(text)
    }

    /// Returns the captured stderr lines so far.
    ///
    /// The module keeps at most 256 lines, and at most 2048 characters from
    /// each line. The caller logs the lines with redaction. The lines never
    /// enter the protocol stream.
    #[must_use]
    pub fn stderr_lines(&mut self) -> Vec<String> {
        lock(&self.stderr).clone()
    }

    /// Returns true when the server answered every call within its limits.
    #[must_use]
    pub fn quarantined(&self) -> bool {
        self.quarantine.is_some()
    }

    /// Returns true when the path lies under a declared root.
    ///
    /// The check is lexical. It does not resolve a symbolic link, so the caller
    /// must resolve the path before it calls this function when a link could
    /// escape a root. A path with a parent component is refused.
    #[must_use]
    pub fn permits_path(&self, path: &Path) -> bool {
        if !path.is_absolute() {
            return false;
        }
        if path
            .components()
            .any(|component| component == Component::ParentDir)
        {
            return false;
        }
        self.roots.iter().any(|root| path.starts_with(root))
    }

    /// Closes the server and stops the child process group.
    ///
    /// The function closes standard input and sends `SIGTERM` to the process
    /// group. When the group does not exit within two seconds, the function
    /// sends `SIGKILL`. A server that survives its own close is killed, and
    /// that is not an error.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Protocol`] when the wait for the child process
    /// fails.
    pub async fn close(mut self) -> Result<()> {
        drop(self.stdin.take());
        if let Some(pgid) = self.child.id() {
            signal_group(pgid, StopSignal::Term);
        }
        match tokio::time::timeout(CLOSE_GRACE, self.child.wait()).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                return Err(AerieError::Protocol(format!(
                    "wait for the MCP server: {error}"
                )));
            }
            Err(_) => {
                if let Some(pgid) = self.child.id() {
                    signal_group(pgid, StopSignal::Kill);
                } else {
                    let _ = self.child.start_kill();
                }
                let _ = tokio::time::timeout(CLOSE_GRACE, self.child.wait()).await;
            }
        }
        let _ = tokio::time::timeout(Duration::from_secs(1), self.stderr_task).await;
        Ok(())
    }

    /// Sends one request and returns its result.
    async fn request(&mut self, method: &str, params: Option<Value>) -> Result<Value> {
        if let Some(reason) = &self.quarantine {
            return Err(AerieError::PolicyDenied(format!(
                "the MCP server is quarantined: {reason}"
            )));
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);

        let mut message = serde_json::Map::new();
        message.insert("jsonrpc".to_owned(), json!("2.0"));
        message.insert("id".to_owned(), json!(id));
        message.insert("method".to_owned(), json!(method));
        if let Some(params) = params {
            message.insert("params".to_owned(), params);
        }
        let mut payload = serde_json::to_vec(&Value::Object(message))
            .map_err(|error| AerieError::Internal(format!("encode the request: {error}")))?;
        payload.push(b'\n');

        let limits = self.limits;
        let stdin = self.stdin.as_mut().ok_or_else(|| {
            AerieError::Protocol("the MCP server standard input is closed".to_owned())
        })?;
        let stdout = &mut self.stdout;
        let outcome = tokio::time::timeout(limits.call_timeout, async {
            write_line(stdin, &payload).await?;
            read_message(stdout, limits.max_response_bytes, id).await
        })
        .await;

        match outcome {
            Err(_elapsed) => {
                let reason = format!(
                    "the server did not answer within {} ms",
                    limits.call_timeout.as_millis()
                );
                self.quarantine = Some(reason.clone());
                Err(AerieError::Busy(reason))
            }
            Ok(Err(ExchangeError::TooLong)) => {
                let reason = format!(
                    "the response exceeded the {} byte cap and was refused",
                    limits.max_response_bytes
                );
                self.quarantine = Some(reason.clone());
                Err(AerieError::Protocol(reason))
            }
            Ok(Err(ExchangeError::Io(message))) => Err(AerieError::Protocol(message)),
            Ok(Err(ExchangeError::Protocol(message))) => Err(AerieError::Protocol(message)),
            Ok(Ok(value)) => Ok(value),
        }
    }

    /// Sends one notification and does not wait for a response.
    async fn notify(&mut self, method: &str) -> Result<()> {
        if let Some(reason) = &self.quarantine {
            return Err(AerieError::PolicyDenied(format!(
                "the MCP server is quarantined: {reason}"
            )));
        }
        let mut payload = serde_json::to_vec(&json!({"jsonrpc": "2.0", "method": method}))
            .map_err(|error| AerieError::Internal(format!("encode the notification: {error}")))?;
        payload.push(b'\n');

        let limits = self.limits;
        let stdin = self.stdin.as_mut().ok_or_else(|| {
            AerieError::Protocol("the MCP server standard input is closed".to_owned())
        })?;
        match tokio::time::timeout(limits.call_timeout, write_line(stdin, &payload)).await {
            Err(_elapsed) => {
                let reason = format!(
                    "the server did not read the notification within {} ms",
                    limits.call_timeout.as_millis()
                );
                self.quarantine = Some(reason.clone());
                Err(AerieError::Busy(reason))
            }
            Ok(Err(ExchangeError::Io(message))) => Err(AerieError::Protocol(message)),
            Ok(Err(ExchangeError::TooLong)) | Ok(Err(ExchangeError::Protocol(_))) => {
                Err(AerieError::Internal(
                    "the notification write returned an unexpected failure".to_owned(),
                ))
            }
            Ok(Ok(())) => Ok(()),
        }
    }
}

/// The result of `initialize`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct InitializeResult {
    /// The protocol version that the server selected.
    #[allow(dead_code)]
    protocol_version: String,
    /// The capabilities that the server declares.
    #[allow(dead_code)]
    capabilities: Value,
    /// The description of the server.
    server_info: ServerInfo,
}

/// The `serverInfo` object of `initialize`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ServerInfo {
    /// The server name, when the server gives one.
    #[serde(default)]
    name: Option<String>,
    /// The server version, when the server gives one.
    #[allow(dead_code)]
    #[serde(default)]
    version: Option<String>,
}

/// The result of `tools/list`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolsListResult {
    /// The declared tools.
    tools: Vec<Tool>,
}

/// The result of `tools/call`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CallToolResult {
    /// The content items.
    content: Vec<TextContent>,
    /// Whether the server reports a tool error.
    #[serde(default)]
    is_error: bool,
}

/// One text content item of a tool result.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextContent {
    /// The content type. Only `text` is supported.
    #[serde(rename = "type")]
    kind: String,
    /// The text.
    text: String,
}

/// One JSON-RPC response.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RpcResponse {
    /// The protocol version.
    jsonrpc: String,
    /// The identifier of the request that this response answers.
    #[serde(default)]
    id: Option<u64>,
    /// The result, when the call succeeded.
    #[serde(default)]
    result: Option<Value>,
    /// The error, when the call failed.
    #[serde(default)]
    error: Option<RpcError>,
}

/// One JSON-RPC error object.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RpcError {
    /// The error code.
    code: i64,
    /// The error message.
    message: String,
    /// Extra error data, when the server gives it.
    #[allow(dead_code)]
    #[serde(default)]
    data: Option<Value>,
}

/// A failure inside one request exchange.
enum ExchangeError {
    /// The pipe failed.
    Io(String),
    /// The response was larger than the cap.
    TooLong,
    /// The response broke the protocol.
    Protocol(String),
}

/// Writes one payload and flushes the pipe.
async fn write_line(
    stdin: &mut ChildStdin,
    payload: &[u8],
) -> std::result::Result<(), ExchangeError> {
    stdin
        .write_all(payload)
        .await
        .map_err(|error| ExchangeError::Io(format!("write to the MCP server: {error}")))?;
    stdin
        .flush()
        .await
        .map_err(|error| ExchangeError::Io(format!("flush the MCP server input: {error}")))
}

/// Reads one response line and matches it to the request identifier.
async fn read_message<R>(
    reader: &mut R,
    cap: usize,
    expected_id: u64,
) -> std::result::Result<Value, ExchangeError>
where
    R: AsyncBufRead + Unpin,
{
    let line = read_line_limited(reader, cap).await?.ok_or_else(|| {
        ExchangeError::Io(
            "the MCP server closed its output before it answered the request".to_owned(),
        )
    })?;
    let response: RpcResponse = serde_json::from_slice(&line).map_err(|error| {
        ExchangeError::Protocol(format!("the response is not valid JSON-RPC: {error}"))
    })?;
    if response.jsonrpc != "2.0" {
        return Err(ExchangeError::Protocol(format!(
            "the response names the protocol version {}, and this host requires 2.0",
            response.jsonrpc
        )));
    }
    if response.id != Some(expected_id) {
        let received = response
            .id
            .map_or_else(|| "no identifier".to_owned(), |id| id.to_string());
        return Err(ExchangeError::Protocol(format!(
            "the response identifier {received} does not match the request identifier {expected_id}"
        )));
    }
    if let Some(error) = response.error {
        return Err(ExchangeError::Protocol(format!(
            "the MCP server returned the error {}: {}",
            error.code, error.message
        )));
    }
    response.result.ok_or_else(|| {
        ExchangeError::Protocol("the response holds neither a result nor an error".to_owned())
    })
}

/// Reads one line and refuses a line above the cap.
async fn read_line_limited<R>(
    reader: &mut R,
    cap: usize,
) -> std::result::Result<Option<Vec<u8>>, ExchangeError>
where
    R: AsyncBufRead + Unpin,
{
    let mut line = Vec::new();
    loop {
        let (consumed, at_newline) = {
            let available = reader
                .fill_buf()
                .await
                .map_err(|error| ExchangeError::Io(format!("read from the MCP server: {error}")))?;
            if available.is_empty() {
                if line.is_empty() {
                    return Ok(None);
                }
                return Ok(Some(line));
            }
            append_available(&mut line, available, cap)?
        };
        reader.consume(consumed);
        if at_newline {
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(Some(line));
        }
    }
}

/// Copies what the reader offered into the line, refusing a line above the cap.
///
/// Returns the bytes consumed and whether a newline ended the line.
fn append_available(
    line: &mut Vec<u8>,
    available: &[u8],
    cap: usize,
) -> std::result::Result<(usize, bool), ExchangeError> {
    match available.iter().position(|byte| *byte == b'\n') {
        Some(position) => {
            if line.len() + position > cap {
                return Err(ExchangeError::TooLong);
            }
            line.extend_from_slice(&available[..position]);
            Ok((position + 1, true))
        }
        None => {
            if line.len() + available.len() > cap {
                return Err(ExchangeError::TooLong);
            }
            line.extend_from_slice(available);
            Ok((available.len(), false))
        }
    }
}

/// Reads stderr and keeps a capped number of lines.
async fn capture_stderr(stderr: ChildStderr, lines: Arc<Mutex<Vec<String>>>) {
    let mut reader = BufReader::new(stderr);
    let mut buffer = String::new();
    loop {
        buffer.clear();
        match reader.read_line(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let line: String = buffer
                    .trim_end_matches(['\n', '\r'])
                    .chars()
                    .take(MAX_STDERR_LINE_CHARS)
                    .collect();
                let mut stored = lock(&lines);
                if stored.len() < MAX_STDERR_LINES {
                    stored.push(line);
                }
                // The reader keeps draining after the cap, so the child cannot
                // block on a full stderr pipe.
            }
        }
    }
}

/// Locks the stderr buffer, also when another thread panicked while it held it.
fn lock(lines: &Mutex<Vec<String>>) -> MutexGuard<'_, Vec<String>> {
    lines
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The signal that stops a child process group.
#[derive(Clone, Copy)]
enum StopSignal {
    /// Ask the group to stop.
    Term,
    /// Force the group to stop.
    Kill,
}

/// Sends one signal to one process group.
#[cfg(unix)]
fn signal_group(pgid: u32, signal: StopSignal) {
    use rustix::process::{Pid, Signal, kill_process_group};
    let Some(pid) = i32::try_from(pgid).ok().and_then(Pid::from_raw) else {
        return;
    };
    let signal = match signal {
        StopSignal::Term => Signal::TERM,
        StopSignal::Kill => Signal::KILL,
    };
    // A group that has already exited is not an error. The caller kills only
    // to make sure that the group is gone.
    let _ = kill_process_group(pid, signal);
}

/// Sends one signal to one process group.
#[cfg(not(unix))]
fn signal_group(_pgid: u32, _signal: StopSignal) {}
