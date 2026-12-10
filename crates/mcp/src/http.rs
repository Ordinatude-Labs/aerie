//! The HTTP transport for an MCP server.
//!
//! The client sends one JSON-RPC 2.0 request over one HTTP connection and reads
//! one JSON response. The response must be a single JSON object, so an event
//! stream is refused rather than parsed in part.
//!
//! # Egress
//!
//! A host is reached only when [`HttpLimits::allowed_hosts`] names it. A host
//! that the list does not name is refused before the client opens a socket, and
//! the error names the refused host. An empty list allows no host, so the
//! default fails closed.
//!
//! The transport uses TLS, and plaintext only toward a loopback address. A
//! tool call carries tool arguments, which can hold anything, so a plaintext
//! remote URL is refused. A loopback plaintext connection is safe, because the
//! traffic never leaves the host.
//!
//! # Limits
//!
//! Every call has a timeout. Every response body has a size cap, and a body
//! above the cap is refused, never truncated. A server that does not answer, or
//! answers above the cap, is quarantined. A quarantined client refuses every
//! further call with [`AerieError::PolicyDenied`] and the reason.
//!
//! # Connections
//!
//! One request uses one connection with `Connection: close`. Connection reuse
//! is a later optimisation.

use std::sync::Arc;
use std::time::Duration;

use aerie_core::{AerieError, Result};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::ToolName;

pub use crate::stdio::Tool;

/// The default time that one call may take.
const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// The default maximum size of one response body, in bytes.
const DEFAULT_MAX_RESPONSE_BYTES: usize = 1024 * 1024;
/// The maximum size of one response head, in bytes.
const MAX_HEAD_BYTES: usize = 64 * 1024;
/// The largest read that one loop asks for.
const READ_CHUNK: usize = 4096;
/// The largest part of an error body that an error keeps.
const MAX_ERROR_BODY: usize = 500;

/// The limits of one HTTP client.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HttpLimits {
    /// The time that one call may take.
    pub call_timeout: Duration,
    /// The maximum size of one response body, in bytes.
    ///
    /// This value is a refusal limit, not a truncation limit. A body above the
    /// cap fails and quarantines the client. The body is never cut down to fit.
    pub max_response_bytes: usize,
    /// The hosts that the client may reach.
    ///
    /// The list holds host names, not URLs and not ports. The comparison
    /// ignores ASCII case. An empty list allows no host.
    pub allowed_hosts: Vec<String>,
}

impl Default for HttpLimits {
    /// Returns the default limits: 30 seconds, 1 MiB, and an empty allowlist.
    fn default() -> Self {
        Self {
            call_timeout: DEFAULT_CALL_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            allowed_hosts: Vec::new(),
        }
    }
}

/// A client for one HTTP MCP server.
#[derive(Debug)]
pub struct Client {
    /// The validated endpoint.
    endpoint: Endpoint,
    /// The request timeout, the response cap, and the allowlist.
    limits: HttpLimits,
    /// The counter for request identifiers.
    next_id: u64,
    /// The names that `list_tools` returned. `None` before the first list.
    declared: Option<Vec<String>>,
    /// The reason for the quarantine, when the client is quarantined.
    quarantine: Option<String>,
}

impl Client {
    /// Checks the URL and the limits, and returns a client.
    ///
    /// The function refuses a scheme other than `https`, unless the host is
    /// loopback. It refuses a host that `limits.allowed_hosts` does not name,
    /// and a URL with a user information part. The function opens no socket.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::PolicyDenied`] when the allowlist does not name
    /// the host. Returns [`AerieError::Config`] when the URL does not parse,
    /// uses a plaintext remote scheme, or holds user information.
    pub fn connect(url: &str, limits: HttpLimits) -> Result<Self> {
        let endpoint = Endpoint::parse(url)?;
        if !endpoint.allowed(&limits.allowed_hosts) {
            return Err(AerieError::PolicyDenied(format!(
                "the MCP server host {} is not in the allowlist, and an unlisted host is denied",
                endpoint.host
            )));
        }
        Ok(Self {
            endpoint,
            limits,
            next_id: 1,
            declared: None,
            quarantine: None,
        })
    }

    /// Sends `initialize` and returns the value of `serverInfo.name`.
    ///
    /// The result is an empty string when the server sends no name.
    ///
    /// The stdio transport sends `notifications/initialized` after this call.
    /// This transport does not, because each request uses a new connection and
    /// this slice keeps no session. A later slice adds the session and the
    /// notification.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Busy`] when the server does not answer within the
    /// call timeout, and [`AerieError::Protocol`] when the response is not
    /// valid, holds an unknown field, or reports an error. A timeout
    /// quarantines the client.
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
        Ok(parsed.server_info.name.unwrap_or_default())
    }

    /// Sends `tools/list` and returns the declared tools.
    ///
    /// The function also records the names as the allowlist for
    /// [`Client::call_tool`].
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
    /// did not declare in [`Client::list_tools`] is refused. A namespaced name
    /// is refused, because the caller holds the namespace in [`ToolName`] and
    /// must pass the tool part only.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::PolicyDenied`] when the client is quarantined or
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

    /// Returns true when the server answered every call within its limits.
    #[must_use]
    pub fn quarantined(&self) -> bool {
        self.quarantine.is_some()
    }

    /// Closes the client.
    ///
    /// The function sends nothing over the network. HTTP has no session to
    /// close in this slice, because each request used its own connection with
    /// `Connection: close`.
    ///
    /// # Errors
    ///
    /// The function returns `Ok(())`. It returns an error type so that a later
    /// session close can report a failure.
    pub async fn close(self) -> Result<()> {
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
        let payload = serde_json::to_vec(&Value::Object(message))
            .map_err(|error| AerieError::Internal(format!("encode the request: {error}")))?;

        let endpoint = self.endpoint.clone();
        let limits = self.limits.clone();
        let outcome = tokio::time::timeout(
            limits.call_timeout,
            exchange(&endpoint, &payload, limits.max_response_bytes),
        )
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
            Ok(Err(ExchangeError::Status(message))) => Err(AerieError::Protocol(message)),
            Ok(Ok(body)) => parse_response(&body, id),
        }
    }
}

/// One validated server endpoint.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Endpoint {
    /// The host name or the address literal.
    host: String,
    /// The port.
    port: u16,
    /// Whether the connection uses TLS.
    tls: bool,
    /// The request path.
    path: String,
}

impl Endpoint {
    /// Parses and validates a URL.
    fn parse(url: &str) -> Result<Self> {
        let (tls, rest) = if let Some(rest) = url.strip_prefix("https://") {
            (true, rest)
        } else if let Some(rest) = url.strip_prefix("http://") {
            (false, rest)
        } else {
            return Err(AerieError::Config(
                "the MCP server URL must start with https://, and http:// is allowed only on \
                 a loopback host"
                    .to_owned(),
            ));
        };
        let (authority, path) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, "/"),
        };
        if authority.contains('@') {
            return Err(AerieError::Config(
                "the MCP server URL holds a user information part, and a URL with user \
                 information is refused"
                    .to_owned(),
            ));
        }
        if authority.is_empty() {
            return Err(AerieError::Config(
                "the MCP server URL has no host".to_owned(),
            ));
        }
        let (host, port) = split_authority(authority, tls)?;
        let endpoint = Self {
            host,
            port,
            tls,
            path: path.to_owned(),
        };
        if !(endpoint.tls || is_loopback_host(&endpoint.host)) {
            return Err(AerieError::Config(format!(
                "the MCP server host {} is remote and the URL is plaintext, and a plaintext \
                 remote URL is refused",
                endpoint.host
            )));
        }
        Ok(endpoint)
    }

    /// Returns true when the allowlist names the host.
    fn allowed(&self, allowed_hosts: &[String]) -> bool {
        allowed_hosts
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(&self.host))
    }

    /// Returns the value of the `Host` header.
    fn host_header(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == default_port(self.tls) {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }
}

/// Returns the default port of a scheme.
fn default_port(tls: bool) -> u16 {
    if tls { 443 } else { 80 }
}

/// Returns true when the host is a loopback name or address.
fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}

/// Splits an authority into a host and a port.
fn split_authority(authority: &str, tls: bool) -> Result<(String, u16)> {
    let default = default_port(tls);
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']').ok_or_else(|| {
            AerieError::Config("the MCP server URL has an invalid IPv6 host".to_owned())
        })?;
        let host = &rest[..end];
        let after = &rest[end + 1..];
        let port = if after.is_empty() {
            default
        } else if let Some(port) = after.strip_prefix(':') {
            parse_port(port)?
        } else {
            return Err(AerieError::Config(
                "the MCP server URL has text after the IPv6 host".to_owned(),
            ));
        };
        return Ok((host.to_owned(), port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() => Ok((host.to_owned(), parse_port(port)?)),
        _ => Ok((authority.to_owned(), default)),
    }
}

/// Parses a port.
fn parse_port(text: &str) -> Result<u16> {
    text.parse::<u16>()
        .map_err(|_| AerieError::Config(format!("the MCP server URL has an invalid port: {text}")))
}

/// A stream that is either plain TCP or TLS.
trait IoStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> IoStream for T {}

/// Opens the connection to the endpoint.
async fn connect(endpoint: &Endpoint) -> std::result::Result<Box<dyn IoStream>, ExchangeError> {
    let tcp = TcpStream::connect((endpoint.host.as_str(), endpoint.port))
        .await
        .map_err(|error| {
            ExchangeError::Io(format!(
                "cannot connect to {}:{}: {error}",
                endpoint.host, endpoint.port
            ))
        })?;
    let _ = tcp.set_nodelay(true);
    if !endpoint.tls {
        // The host is loopback, so the traffic never leaves the host. A
        // plaintext connection to a remote host is refused in `Endpoint::parse`.
        return Ok(Box::new(tcp));
    }
    let connector = TlsConnector::from(Arc::new(client_config()?));
    let name = ServerName::try_from(endpoint.host.clone()).map_err(|error| {
        ExchangeError::Io(format!(
            "the host {} is not a server name: {error}",
            endpoint.host
        ))
    })?;
    let tls = connector.connect(name, tcp).await.map_err(|error| {
        ExchangeError::Io(format!("cannot start TLS with {}: {error}", endpoint.host))
    })?;
    Ok(Box::new(tls))
}

/// Builds the client configuration with the public roots and the ring provider.
fn client_config() -> std::result::Result<ClientConfig, ExchangeError> {
    // rustls needs one process-wide provider. A second install is not an error:
    // it means that another part of the process already installed one.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    Ok(ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// Sends one request and returns the response body.
async fn exchange(
    endpoint: &Endpoint,
    payload: &[u8],
    cap: usize,
) -> std::result::Result<Vec<u8>, ExchangeError> {
    let mut stream = connect(endpoint).await?;
    let head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        endpoint.path,
        endpoint.host_header(),
        payload.len()
    );
    stream
        .write_all(head.as_bytes())
        .await
        .map_err(|error| ExchangeError::Io(format!("send the MCP server request: {error}")))?;
    stream
        .write_all(payload)
        .await
        .map_err(|error| ExchangeError::Io(format!("send the MCP server body: {error}")))?;
    stream
        .flush()
        .await
        .map_err(|error| ExchangeError::Io(format!("flush the MCP server request: {error}")))?;

    let head = read_head(&mut stream).await?;
    if !(200..300).contains(&head.status) {
        let body = read_body(&mut stream, &head, MAX_ERROR_BODY)
            .await
            .unwrap_or_default();
        return Err(ExchangeError::Status(format!(
            "the MCP server returned HTTP {}: {}",
            head.status,
            error_text(&body)
        )));
    }
    let content_type = head.content_type().unwrap_or_default();
    if content_type.contains("text/event-stream") {
        return Err(ExchangeError::Protocol(
            "the MCP server answered with text/event-stream, and this client does not support \
             the event stream transport"
                .to_owned(),
        ));
    }
    if !content_type.contains("application/json") {
        return Err(ExchangeError::Protocol(format!(
            "the MCP server answered with the content type {content_type}, and this client \
             requires application/json"
        )));
    }
    read_body(&mut stream, &head, cap).await
}

/// One parsed response head.
struct Head {
    /// The status code.
    status: u16,
    /// The headers.
    headers: Vec<(String, String)>,
    /// The bytes that followed the head in the same read.
    rest: Vec<u8>,
}

impl Head {
    /// Returns the value of one header.
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Returns the content type in ASCII lowercase.
    fn content_type(&self) -> Option<String> {
        self.header("content-type")
            .map(|value| value.to_ascii_lowercase())
    }
}

/// Reads the status line and the headers.
async fn read_head<S>(stream: &mut S) -> std::result::Result<Head, ExchangeError>
where
    S: AsyncRead + Unpin,
{
    let mut buffer = Vec::new();
    let end = loop {
        if let Some(index) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break index;
        }
        if buffer.len() > MAX_HEAD_BYTES {
            return Err(ExchangeError::Protocol(format!(
                "the response head exceeded the {MAX_HEAD_BYTES} byte cap"
            )));
        }
        if read_more(stream, &mut buffer).await? == 0 {
            return Err(ExchangeError::Io(
                "the MCP server closed the connection before it sent a response head".to_owned(),
            ));
        }
    };
    let rest = buffer.split_off(end + 4);
    let head = std::str::from_utf8(&buffer[..end])
        .map_err(|_| ExchangeError::Protocol("the response head is not UTF-8".to_owned()))?;
    let mut lines = head.lines();
    let status_line = lines
        .next()
        .ok_or_else(|| ExchangeError::Protocol("the response has no status line".to_owned()))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|text| text.parse::<u16>().ok())
        .ok_or_else(|| {
            ExchangeError::Protocol(format!(
                "the response has an invalid status line: {status_line}"
            ))
        })?;
    let mut headers = Vec::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_owned(), value.trim().to_owned()));
        }
    }
    Ok(Head {
        status,
        headers,
        rest,
    })
}

/// Reads the body of a response and enforces the cap.
async fn read_body<S>(
    stream: &mut S,
    head: &Head,
    cap: usize,
) -> std::result::Result<Vec<u8>, ExchangeError>
where
    S: AsyncRead + Unpin,
{
    let rest = head.rest.clone();
    if let Some(value) = head.header("transfer-encoding")
        && value.to_ascii_lowercase().contains("chunked")
    {
        return read_chunked(stream, rest, cap).await;
    }
    if let Some(length) = head.header("content-length") {
        let length = length.trim().parse::<usize>().map_err(|_| {
            ExchangeError::Protocol(format!(
                "the response has an invalid Content-Length: {length}"
            ))
        })?;
        return read_fixed(stream, rest, length, cap).await;
    }
    Err(ExchangeError::Protocol(
        "the response has neither Content-Length nor a chunked encoding, and this client \
         does not read until the connection closes"
            .to_owned(),
    ))
}

/// Reads a body of a known length and refuses a length above the cap.
async fn read_fixed<S>(
    stream: &mut S,
    mut buffer: Vec<u8>,
    length: usize,
    cap: usize,
) -> std::result::Result<Vec<u8>, ExchangeError>
where
    S: AsyncRead + Unpin,
{
    if length > cap {
        return Err(ExchangeError::TooLong);
    }
    while buffer.len() < length {
        if read_more(stream, &mut buffer).await? == 0 {
            return Err(ExchangeError::Protocol(format!(
                "the response is shorter than its Content-Length of {length} bytes"
            )));
        }
    }
    buffer.truncate(length);
    Ok(buffer)
}

/// Decodes a chunked body and refuses a body above the cap.
async fn read_chunked<S>(
    stream: &mut S,
    mut buffer: Vec<u8>,
    cap: usize,
) -> std::result::Result<Vec<u8>, ExchangeError>
where
    S: AsyncRead + Unpin,
{
    let mut out = Vec::new();
    loop {
        let size = read_chunk_size(stream, &mut buffer).await?;
        if size == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(size) > cap {
            return Err(ExchangeError::TooLong);
        }
        read_chunk(stream, &mut buffer, size).await?;
        let chunk = buffer.get(..size).ok_or_else(|| {
            ExchangeError::Protocol("the response sent a truncated chunk".to_owned())
        })?;
        out.extend_from_slice(chunk);
        if buffer.get(size..size + 2) != Some(b"\r\n") {
            return Err(ExchangeError::Protocol(
                "the response sent a chunk without its terminator".to_owned(),
            ));
        }
        buffer.drain(..size + 2);
    }
}

/// Reads one chunk header and returns the chunk size it names.
async fn read_chunk_size<S>(
    stream: &mut S,
    buffer: &mut Vec<u8>,
) -> std::result::Result<usize, ExchangeError>
where
    S: AsyncRead + Unpin,
{
    let line_end = loop {
        if let Some(index) = buffer.windows(2).position(|window| window == b"\r\n") {
            break index;
        }
        if buffer.len() > MAX_HEAD_BYTES {
            return Err(ExchangeError::Protocol(
                "the response sent a chunk header above the cap".to_owned(),
            ));
        }
        if read_more(stream, buffer).await? == 0 {
            return Err(ExchangeError::Protocol(
                "the response sent a truncated chunk header".to_owned(),
            ));
        }
    };
    let line = std::str::from_utf8(&buffer[..line_end]).map_err(|_| {
        ExchangeError::Protocol("the response sent a chunk header that is not UTF-8".to_owned())
    })?;
    let size_text = line.split(';').next().unwrap_or(line).trim();
    let size = usize::from_str_radix(size_text, 16).map_err(|_| {
        ExchangeError::Protocol(format!(
            "the response sent an invalid chunk size: {size_text}"
        ))
    })?;
    buffer.drain(..line_end + 2);
    Ok(size)
}

/// Reads the bytes of one chunk and its terminator into the buffer.
async fn read_chunk<S>(
    stream: &mut S,
    buffer: &mut Vec<u8>,
    size: usize,
) -> std::result::Result<(), ExchangeError>
where
    S: AsyncRead + Unpin,
{
    while buffer.len() < size + 2 {
        if read_more(stream, buffer).await? == 0 {
            return Err(ExchangeError::Protocol(
                "the response sent a truncated chunk".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Reads more bytes into the buffer and returns the count.
async fn read_more<S>(
    stream: &mut S,
    buffer: &mut Vec<u8>,
) -> std::result::Result<usize, ExchangeError>
where
    S: AsyncRead + Unpin,
{
    let mut chunk = [0_u8; READ_CHUNK];
    let read = stream
        .read(&mut chunk)
        .await
        .map_err(|error| ExchangeError::Io(format!("read from the MCP server: {error}")))?;
    buffer.extend_from_slice(&chunk[..read]);
    Ok(read)
}

/// Returns a short text from an error body.
fn error_text(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let text = text.trim();
    if text.is_empty() {
        return "no message".to_owned();
    }
    text.chars().take(MAX_ERROR_BODY).collect()
}

/// Parses one JSON-RPC response and returns its result.
fn parse_response(body: &[u8], expected_id: u64) -> Result<Value> {
    let value: Value = serde_json::from_slice(body).map_err(|error| {
        AerieError::Protocol(format!("the response is not valid JSON: {error}"))
    })?;
    if !value.is_object() {
        return Err(AerieError::Protocol(
            "the response body is not one JSON object".to_owned(),
        ));
    }
    let response: RpcResponse = serde_json::from_value(value).map_err(|error| {
        AerieError::Protocol(format!("the response is not valid JSON-RPC: {error}"))
    })?;
    if response.jsonrpc != "2.0" {
        return Err(AerieError::Protocol(format!(
            "the response names the protocol version {}, and this host requires 2.0",
            response.jsonrpc
        )));
    }
    if response.id != Some(expected_id) {
        let received = response
            .id
            .map_or_else(|| "no identifier".to_owned(), |id| id.to_string());
        return Err(AerieError::Protocol(format!(
            "the response identifier {received} does not match the request identifier {expected_id}"
        )));
    }
    if let Some(error) = response.error {
        return Err(AerieError::Protocol(format!(
            "the MCP server returned the error {}: {}",
            error.code, error.message
        )));
    }
    response.result.ok_or_else(|| {
        AerieError::Protocol("the response holds neither a result nor an error".to_owned())
    })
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
    /// The connection failed.
    Io(String),
    /// The response body was larger than the cap.
    TooLong,
    /// The response broke the protocol.
    Protocol(String),
    /// The server answered with a non-2xx status.
    Status(String),
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    use super::*;

    const SERVER: &str = "127.0.0.1";

    fn limits(allowed: &[&str]) -> HttpLimits {
        HttpLimits {
            call_timeout: Duration::from_secs(5),
            max_response_bytes: 1024 * 1024,
            allowed_hosts: allowed.iter().map(|host| (*host).to_owned()).collect(),
        }
    }

    fn client(address: SocketAddr) -> Client {
        Client::connect(&format!("http://{address}"), limits(&[SERVER])).unwrap()
    }

    fn content_length(head: &str) -> usize {
        head.lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())?
            })
            .unwrap_or(0)
    }

    /// Reads one request head and its body from a test connection.
    async fn read_request(stream: &mut TcpStream) -> Vec<u8> {
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 1024];
        loop {
            let read = stream.read(&mut chunk).await.unwrap();
            assert!(read > 0, "the client closed the request before the body");
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                let head = std::str::from_utf8(&buffer[..end]).unwrap();
                if buffer.len() >= end + 4 + content_length(head) {
                    return buffer;
                }
            }
        }
    }

    /// Serves a canned response on each of `count` connections.
    async fn serve(
        listener: TcpListener,
        count: usize,
        mut handler: impl FnMut(&[u8]) -> Vec<u8> + Send + 'static,
    ) -> JoinHandle<()> {
        tokio::spawn(async move {
            for _ in 0..count {
                let (mut stream, _) = listener.accept().await.unwrap();
                let request = read_request(&mut stream).await;
                let response = handler(&request);
                stream.write_all(&response).await.unwrap();
                let _ = stream.shutdown().await;
            }
        })
    }

    async fn listener() -> (TcpListener, SocketAddr) {
        let listener = TcpListener::bind(format!("{SERVER}:0")).await.unwrap();
        let address = listener.local_addr().unwrap();
        (listener, address)
    }

    fn split_head(request: &[u8]) -> (&[u8], &[u8]) {
        let end = request
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap();
        (&request[..end], &request[end + 4..])
    }

    fn request_id(request: &[u8]) -> u64 {
        let (_, body) = split_head(request);
        let value: Value = serde_json::from_slice(body).unwrap();
        value["id"].as_u64().unwrap()
    }

    fn response(status: &str, content_type: Option<&str>, body: &str) -> Vec<u8> {
        let mut head = format!("HTTP/1.1 {status}\r\n");
        if let Some(content_type) = content_type {
            head.push_str(&format!("Content-Type: {content_type}\r\n"));
        }
        head.push_str(&format!(
            "Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        ));
        let mut out = head.into_bytes();
        out.extend_from_slice(body.as_bytes());
        out
    }

    fn json_rpc(request: &[u8], result: &str) -> Vec<u8> {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{},"result":{result}}}"#,
            request_id(request)
        );
        response("200 OK", Some("application/json"), &body)
    }

    #[tokio::test]
    async fn an_allowed_loopback_host_serves_initialize_list_and_call() {
        let (listener, address) = listener().await;
        let server = serve(listener, 3, |request| {
            let (head, body) = split_head(request);
            let text = std::str::from_utf8(body).unwrap();
            if text.contains(r#""method":"initialize""#) {
                json_rpc(
                    request,
                    r#"{"protocolVersion":"2025-06-18","capabilities":{},"serverInfo":{"name":"example-server","version":"1.0.0"}}"#,
                )
            } else if text.contains(r#""method":"tools/list""#) {
                json_rpc(
                    request,
                    r#"{"tools":[{"name":"example-tool","description":"d","inputSchema":{"type":"object"}}]}"#,
                )
            } else {
                assert!(head.starts_with(b"POST /mcp HTTP/1.1"));
                json_rpc(request, r#"{"content":[{"type":"text","text":"ok"}]}"#)
            }
        })
        .await;

        let mut client =
            Client::connect(&format!("http://{address}/mcp"), limits(&[SERVER])).unwrap();
        assert_eq!(
            client.initialize("aerie", "0.0.0").await.unwrap(),
            "example-server"
        );
        let tools = client.list_tools().await.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "example-tool");
        assert_eq!(
            client
                .call_tool("example-tool", &json!({"x": 1}))
                .await
                .unwrap(),
            "ok"
        );
        client.close().await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_chunked_body_is_decoded() {
        let (listener, address) = listener().await;
        let server = serve(listener, 1, |request| {
            let body = format!(
                r#"{{"jsonrpc":"2.0","id":{},"result":{{"tools":[{{"name":"example-tool","inputSchema":{{}}}}]}}}}"#,
                request_id(request)
            );
            let (first, second) = body.split_at(10);
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{first}\r\n{:x}\r\n{second}\r\n0\r\n\r\n",
                first.len(),
                second.len()
            )
            .into_bytes()
        })
        .await;

        let mut client = client(address);
        let tools = client.list_tools().await.unwrap();
        assert_eq!(tools[0].name, "example-tool");
        server.await.unwrap();
    }

    #[test]
    fn a_host_outside_the_allowlist_is_refused_and_named() {
        let error = Client::connect(
            "https://example.invalid/mcp",
            limits(&["allowed.example.invalid"]),
        )
        .unwrap_err();
        assert!(matches!(error, AerieError::PolicyDenied(_)));
        assert!(error.to_string().contains("example.invalid"));
        assert!(!error.to_string().contains("allowed.example.invalid"));
    }

    #[test]
    fn an_empty_allowlist_allows_no_host() {
        let error =
            Client::connect("https://example.invalid/mcp", HttpLimits::default()).unwrap_err();
        assert!(matches!(error, AerieError::PolicyDenied(_)));
        assert!(error.to_string().contains("example.invalid"));
    }

    #[test]
    fn a_plaintext_remote_url_is_refused() {
        let error = Client::connect("http://example.invalid/mcp", limits(&["example.invalid"]))
            .unwrap_err();
        assert!(matches!(error, AerieError::Config(_)));
        assert!(error.to_string().contains("plaintext"));
    }

    #[test]
    fn a_url_with_user_information_is_refused() {
        let error = Client::connect(
            "https://user:pass@example.invalid/mcp",
            limits(&["example.invalid"]),
        )
        .unwrap_err();
        assert!(matches!(error, AerieError::Config(_)));
        assert!(error.to_string().contains("user information"));
    }

    #[tokio::test]
    async fn a_500_answer_is_an_error_that_names_the_status() {
        let (listener, address) = listener().await;
        let server = serve(listener, 1, |_| {
            response(
                "500 Internal Server Error",
                Some("application/json"),
                r#"{"error":"boom"}"#,
            )
        })
        .await;

        let mut client = client(address);
        let error = client.list_tools().await.unwrap_err();
        assert!(matches!(error, AerieError::Protocol(_)));
        assert!(error.to_string().contains("500"));
        assert!(!client.quarantined());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_body_over_the_cap_is_refused_and_quarantines() {
        let (listener, address) = listener().await;
        let server = serve(listener, 1, |request| {
            let body = format!(
                r#"{{"jsonrpc":"2.0","id":{},"result":{{"tools":[]}}}}"#,
                request_id(request)
            );
            response("200 OK", Some("application/json"), &body)
        })
        .await;

        let mut limits = limits(&[SERVER]);
        limits.max_response_bytes = 16;
        let mut client = Client::connect(&format!("http://{address}"), limits).unwrap();
        let error = client.list_tools().await.unwrap_err();
        assert!(matches!(error, AerieError::Protocol(_)));
        assert!(error.to_string().contains("cap"));
        assert!(client.quarantined());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_timeout_quarantines_the_client() {
        let (listener, address) = listener().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(30)).await;
            drop(stream);
        });

        let mut limits = limits(&[SERVER]);
        limits.call_timeout = Duration::from_millis(100);
        let mut client = Client::connect(&format!("http://{address}"), limits).unwrap();
        let error = client.list_tools().await.unwrap_err();
        assert!(matches!(error, AerieError::Busy(_)));
        assert!(client.quarantined());
        server.abort();
    }

    #[tokio::test]
    async fn a_second_call_on_a_quarantined_client_is_denied() {
        let (listener, address) = listener().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(30)).await;
            drop(stream);
        });

        let mut limits = limits(&[SERVER]);
        limits.call_timeout = Duration::from_millis(100);
        let mut client = Client::connect(&format!("http://{address}"), limits).unwrap();
        assert!(matches!(
            client.list_tools().await.unwrap_err(),
            AerieError::Busy(_)
        ));
        let error = client.list_tools().await.unwrap_err();
        assert!(matches!(error, AerieError::PolicyDenied(_)));
        assert!(error.to_string().contains("quarantined"));
        server.abort();
    }

    #[tokio::test]
    async fn an_event_stream_answer_is_refused_and_names_the_transport() {
        let (listener, address) = listener().await;
        let server = serve(listener, 1, |_| {
            response(
                "200 OK",
                Some("text/event-stream"),
                "event: message\ndata: {}\n\n",
            )
        })
        .await;

        let mut client = client(address);
        let error = client.list_tools().await.unwrap_err();
        let text = error.to_string();
        assert!(text.contains("text/event-stream"));
        assert!(text.contains("event stream"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_body_without_a_length_or_a_chunked_encoding_is_refused() {
        let (listener, address) = listener().await;
        let server = serve(listener, 1, |request| {
            let body = format!(
                r#"{{"jsonrpc":"2.0","id":{},"result":{{"tools":[]}}}}"#,
                request_id(request)
            );
            format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{body}").into_bytes()
        })
        .await;

        let mut client = client(address);
        let error = client.list_tools().await.unwrap_err();
        assert!(matches!(error, AerieError::Protocol(_)));
        assert!(error.to_string().contains("neither Content-Length"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn an_unknown_field_in_a_tool_entry_is_refused() {
        let (listener, address) = listener().await;
        let server = serve(listener, 1, |request| {
            json_rpc(
                request,
                r#"{"tools":[{"name":"example-tool","description":"d","inputSchema":{},"extra":true}]}"#,
            )
        })
        .await;

        let mut client = client(address);
        let error = client.list_tools().await.unwrap_err();
        assert!(matches!(error, AerieError::Protocol(_)));
        assert!(error.to_string().contains("unknown field"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_response_body_that_is_not_one_object_is_refused() {
        let (listener, address) = listener().await;
        let server = serve(listener, 1, |_| {
            response("200 OK", Some("application/json"), "[]")
        })
        .await;

        let mut client = client(address);
        let error = client.list_tools().await.unwrap_err();
        assert!(matches!(error, AerieError::Protocol(_)));
        assert!(error.to_string().contains("one JSON object"));
        server.await.unwrap();
    }
}
