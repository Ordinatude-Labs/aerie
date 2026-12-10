//! SMTP submission for outbound mail.
//!
//! This module owns the envelope and the framing. It does not build headers:
//! the caller passes RFC 5322 text with the headers that it wants, and this
//! module adds `MAIL FROM`, one `RCPT TO` per recipient, `DATA`, dot-stuffing,
//! CRLF line endings, and the terminating `.` line.
//!
//! # Transport
//!
//! A remote host is reached over TLS with the public roots. A loopback host is
//! reached in plaintext, because the traffic never leaves the host. A
//! plaintext remote target is refused before a socket opens, because the
//! traffic carries the message.
//!
//! # Limits
//!
//! The connection, every command, and every reply have a timeout. A reply line
//! above [`Limits::max_response_line`] is refused. A reply code outside the
//! expected set is an error that names the code and the step.
//!
//! # Credentials
//!
//! [`Credentials`] holds the user name and a [`SecretValue`]. The secret never
//! appears in `Debug`, in an error, or in a log line. A submission without
//! credentials continues unauthenticated, and the server decides.
//!
//! # Refusals
//!
//! A refusal at `MAIL FROM` or `RCPT TO` stops the transaction before `DATA`,
//! so a refused recipient never receives the message. The caller records the
//! failure; this module does not retry.

use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use aerie_core::{AerieError, Result, SecretValue};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

/// The default time that a connection attempt may take.
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The default time that one command and its reply may take.
const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
/// The default maximum length of one reply line, in bytes.
const DEFAULT_MAX_RESPONSE_LINE: usize = 4096;
/// The largest part of a reply that a message identifier keeps.
const MAX_ID_CHARS: usize = 200;
/// The smallest token that can look like a message identifier.
const MIN_ID_CHARS: usize = 8;

/// The limits of one submission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Limits {
    /// The time that the connection and the TLS handshake may take.
    pub connect_timeout: Duration,
    /// The time that one command and its reply may take.
    pub command_timeout: Duration,
    /// The maximum length of one reply line, in bytes.
    ///
    /// A longer line is a refusal, not a truncation.
    pub max_response_line: usize,
}

impl Default for Limits {
    /// Returns the default limits: two timeouts of 10 seconds and a line cap
    /// of 4 KiB.
    fn default() -> Self {
        Self {
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            command_timeout: DEFAULT_COMMAND_TIMEOUT,
            max_response_line: DEFAULT_MAX_RESPONSE_LINE,
        }
    }
}

/// One set of credentials for `AUTH PLAIN`.
pub struct Credentials {
    /// The user name.
    pub user: String,
    /// The secret. It never appears in `Debug` or in an error.
    pub secret: SecretValue,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("user", &self.user)
            .field("secret", &self.secret)
            .finish()
    }
}

/// Submits one message and returns the identifier that the server reports.
///
/// The caller owns the headers. The `message` argument is the full RFC 5322
/// text, and this function frames it for `DATA`.
///
/// `from` is the envelope sender. `to` is the envelope recipient list, and the
/// store already caps it. An empty list is refused.
///
/// # Errors
///
/// Returns [`AerieError::Config`] for a target or an envelope value that is not
/// usable, and [`AerieError::Protocol`] for a connection failure, a timeout, a
/// reply above the line cap, or a reply code outside the expected set. A
/// refusal at `MAIL FROM` or `RCPT TO` stops before `DATA`. No error holds the
/// secret.
pub async fn submit(
    target: &str,
    credentials: Option<&Credentials>,
    from: &str,
    to: &[String],
    message: &[u8],
    limits: Limits,
) -> Result<String> {
    let endpoint = Endpoint::parse(target)?;
    if to.is_empty() {
        return Err(AerieError::Config(
            "an SMTP submission needs at least one recipient".to_owned(),
        ));
    }
    let from = envelope_value("sender", from)?;
    let recipients: Vec<&str> = to
        .iter()
        .map(|recipient| envelope_value("recipient", recipient))
        .collect::<Result<_>>()?;

    let mut stream = endpoint.connect(&limits).await?;

    let greeting = read_with_timeout(&mut stream, &limits, "greeting").await?;
    expect(&greeting, "greeting", &[220])?;

    command(&mut stream, &limits, "EHLO", "EHLO localhost", &[250]).await?;

    if let Some(credentials) = credentials {
        let token = BASE64.encode(format!(
            "\0{}\0{}",
            credentials.user,
            credentials.secret.expose()
        ));
        command(
            &mut stream,
            &limits,
            "AUTH",
            &format!("AUTH PLAIN {token}"),
            &[235],
        )
        .await?;
    }

    command(
        &mut stream,
        &limits,
        "MAIL FROM",
        &format!("MAIL FROM:<{from}>"),
        &[250],
    )
    .await?;

    for recipient in recipients {
        command(
            &mut stream,
            &limits,
            "RCPT TO",
            &format!("RCPT TO:<{recipient}>"),
            &[250, 251],
        )
        .await?;
    }

    command(&mut stream, &limits, "DATA", "DATA", &[354]).await?;

    let framed = frame(message);
    let accepted = timeout(limits.command_timeout, async {
        stream
            .write_all(&framed)
            .await
            .map_err(|error| io_error("DATA", &error))?;
        stream
            .flush()
            .await
            .map_err(|error| io_error("DATA", &error))?;
        read_reply(&mut stream, limits.max_response_line).await
    })
    .await
    .map_err(|_| timeout_error("DATA", &limits))??;
    expect(&accepted, "DATA", &[250])?;

    command(&mut stream, &limits, "QUIT", "QUIT", &[221]).await?;

    Ok(message_id(&accepted))
}

/// One parsed target.
struct Endpoint {
    /// The host name or the address literal.
    host: String,
    /// The port.
    port: u16,
    /// Whether the connection uses TLS.
    tls: bool,
}

impl Endpoint {
    /// Parses and validates a target.
    ///
    /// A bare `host:port` uses TLS unless the host is loopback. The `smtps://`
    /// prefix asks for TLS, and the `smtp://` prefix asks for plaintext, which
    /// only a loopback host accepts.
    fn parse(target: &str) -> Result<Self> {
        let target = target.trim();
        if target.is_empty() {
            return Err(AerieError::Config(
                "an SMTP target needs a host and a port".to_owned(),
            ));
        }
        let (scheme, address) = if let Some(rest) = target.strip_prefix("smtps://") {
            (Some(true), rest)
        } else if let Some(rest) = target.strip_prefix("smtp://") {
            (Some(false), rest)
        } else {
            (None, target)
        };
        let (host, port) = split_target(address)?;
        if host.is_empty() {
            return Err(AerieError::Config(format!(
                "the SMTP target {target} has no host"
            )));
        }
        let loopback = is_loopback_host(&host);
        let tls = scheme.unwrap_or(!loopback);
        if !tls && !loopback {
            return Err(AerieError::Config(format!(
                "the SMTP host {host} is remote and the target is plaintext, and a plaintext \
                 remote target is refused"
            )));
        }
        Ok(Self { host, port, tls })
    }

    /// Opens the connection to the target.
    async fn connect(&self, limits: &Limits) -> Result<Box<dyn IoStream>> {
        let host = self.host.clone();
        let port = self.port;
        let tls = self.tls;
        let attempt = async move {
            let tcp = TcpStream::connect((host.as_str(), port))
                .await
                .map_err(|error| io_error("connect", &error))?;
            let _ = tcp.set_nodelay(true);
            if !tls {
                // The host is loopback, so the traffic never leaves the host.
                return Ok(Box::new(tcp) as Box<dyn IoStream>);
            }
            let connector = TlsConnector::from(Arc::new(client_config()?));
            let name = ServerName::try_from(host.clone()).map_err(|error| {
                AerieError::Config(format!(
                    "the SMTP host {host} is not a server name: {error}"
                ))
            })?;
            let stream = connector
                .connect(name, tcp)
                .await
                .map_err(|error| io_error("TLS", &error))?;
            Ok(Box::new(stream) as Box<dyn IoStream>)
        };
        timeout(limits.connect_timeout, attempt)
            .await
            .map_err(|_| timeout_error("connect", limits))?
    }
}

/// Returns true when the host is a loopback name or address.
fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}

/// Splits a target into a host and a port.
fn split_target(target: &str) -> Result<(String, u16)> {
    if let Some(rest) = target.strip_prefix('[') {
        let end = rest.find(']').ok_or_else(|| {
            AerieError::Config(format!("the SMTP target {target} has an invalid IPv6 host"))
        })?;
        let host = &rest[..end];
        let port = rest[end + 1..].strip_prefix(':').ok_or_else(|| {
            AerieError::Config(format!(
                "the SMTP target {target} needs a port after the IPv6 host"
            ))
        })?;
        return Ok((host.to_owned(), parse_port(target, port)?));
    }
    let (host, port) = target.rsplit_once(':').ok_or_else(|| {
        AerieError::Config(format!("the SMTP target {target} needs a host and a port"))
    })?;
    Ok((host.to_owned(), parse_port(target, port)?))
}

/// Parses the port of a target.
fn parse_port(target: &str, text: &str) -> Result<u16> {
    text.parse::<u16>().map_err(|_| {
        AerieError::Config(format!(
            "the SMTP target {target} has an invalid port: {text}"
        ))
    })
}

/// Checks one envelope value and returns it.
fn envelope_value<'a>(kind: &'a str, value: &'a str) -> Result<&'a str> {
    let value = value.trim();
    if value.is_empty() {
        return Err(AerieError::Config(format!(
            "an SMTP {kind} address is empty"
        )));
    }
    if value.contains(['\r', '\n', '<', '>']) {
        return Err(AerieError::Config(format!(
            "the SMTP {kind} address holds a character that the envelope does not allow"
        )));
    }
    Ok(value)
}

/// A stream that is either plain TCP or TLS.
trait IoStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> IoStream for T {}

/// Builds the client configuration with the public roots and the ring provider.
fn client_config() -> Result<ClientConfig> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    Ok(ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// Builds an error for one failed step.
fn io_error(step: &str, error: &std::io::Error) -> AerieError {
    AerieError::Protocol(format!(
        "the SMTP connection failed at the {step} step: {error}"
    ))
}

/// Builds an error for a step that ran out of time.
fn timeout_error(step: &str, limits: &Limits) -> AerieError {
    AerieError::Protocol(format!(
        "the SMTP server did not answer the {step} step within {:?}",
        limits.command_timeout
    ))
}

/// Sends one command and returns the reply.
async fn command(
    stream: &mut Box<dyn IoStream>,
    limits: &Limits,
    step: &str,
    line: &str,
    expected: &[u16],
) -> Result<Reply> {
    let outcome = timeout(limits.command_timeout, async {
        stream
            .write_all(format!("{line}\r\n").as_bytes())
            .await
            .map_err(|error| io_error(step, &error))?;
        stream
            .flush()
            .await
            .map_err(|error| io_error(step, &error))?;
        read_reply(stream, limits.max_response_line).await
    })
    .await
    .map_err(|_| timeout_error(step, limits))??;
    expect(&outcome, step, expected)?;
    Ok(outcome)
}

/// Reads one reply with the command timeout.
async fn read_with_timeout(
    stream: &mut Box<dyn IoStream>,
    limits: &Limits,
    step: &str,
) -> Result<Reply> {
    timeout(
        limits.command_timeout,
        read_reply(stream, limits.max_response_line),
    )
    .await
    .map_err(|_| timeout_error(step, limits))?
}

/// One reply from the server.
struct Reply {
    /// The three-digit code of the final line.
    code: u16,
    /// The text of the final line, without the code and the separator.
    text: String,
}

/// Refuses a reply whose code is outside the expected set.
fn expect(reply: &Reply, step: &str, expected: &[u16]) -> Result<()> {
    if expected.contains(&reply.code) {
        return Ok(());
    }
    if matches!(reply.code, 463 | 530 | 535) {
        return Err(AerieError::Protocol(format!(
            "the SMTP server refused authentication with code {} at the {step} step",
            reply.code
        )));
    }
    Err(AerieError::Protocol(format!(
        "the SMTP server answered {} at the {step} step, and expected {}",
        reply.code,
        expected
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(" or ")
    )))
}

/// Reads one reply, including the continuation lines.
async fn read_reply(stream: &mut Box<dyn IoStream>, max_line: usize) -> Result<Reply> {
    loop {
        let line = read_reply_line(stream, max_line).await?;
        let (code, text, continues) = parse_reply_line(&line)?;
        if !continues {
            return Ok(Reply { code, text });
        }
    }
}

/// Reads one physical reply line, without its line ending.
async fn read_reply_line(stream: &mut Box<dyn IoStream>, max_line: usize) -> Result<Vec<u8>> {
    let mut line = Vec::new();
    loop {
        let mut byte = [0_u8; 1];
        let read = stream
            .read(&mut byte)
            .await
            .map_err(|error| io_error("reply", &error))?;
        if read == 0 {
            return Err(AerieError::Protocol(
                "the SMTP server closed the connection before the reply ended".to_owned(),
            ));
        }
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
        if line.len() > max_line {
            return Err(AerieError::Protocol(format!(
                "the SMTP server sent a reply line above the cap of {max_line} bytes"
            )));
        }
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    Ok(line)
}

/// Parses one reply line into its code, text, and whether more lines follow.
fn parse_reply_line(line: &[u8]) -> Result<(u16, String, bool)> {
    let line = String::from_utf8_lossy(line).into_owned();
    let digits = line
        .get(..3)
        .filter(|text| text.len() == 3 && text.bytes().all(|byte| byte.is_ascii_digit()));
    let Some(digits) = digits else {
        return Err(AerieError::Protocol(format!(
            "the SMTP server sent a reply line that does not start with a code: {}",
            truncate(&line)
        )));
    };
    let code = digits.parse::<u16>().map_err(|_| {
        AerieError::Protocol(format!(
            "the SMTP server sent a reply code that does not parse: {digits}"
        ))
    })?;
    let separator = line.as_bytes().get(3).copied();
    let text = line.get(4..).unwrap_or_default().to_owned();
    Ok((code, text, separator == Some(b'-')))
}

/// Frames one message for `DATA`.
///
/// Every line ending becomes CRLF, a line that starts with a dot gains a
/// second dot, and a terminating `.` line follows the message.
fn frame(message: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(message.len() + message.len() / 32 + 8);
    let mut start = 0_usize;
    let mut index = 0_usize;
    while index < message.len() {
        match message[index] {
            b'\r' => {
                write_line(&mut out, &message[start..index]);
                index += if message.get(index + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
                start = index;
            }
            b'\n' => {
                write_line(&mut out, &message[start..index]);
                index += 1;
                start = index;
            }
            _ => index += 1,
        }
    }
    if start < message.len() {
        write_line(&mut out, &message[start..]);
    }
    out.extend_from_slice(b".\r\n");
    out
}

/// Writes one framed line.
fn write_line(out: &mut Vec<u8>, line: &[u8]) {
    if line.first() == Some(&b'.') {
        out.push(b'.');
    }
    out.extend_from_slice(line);
    out.extend_from_slice(b"\r\n");
}

/// Returns the message identifier from the accepted reply.
///
/// A token that looks like an identifier wins. Otherwise the whole final reply
/// line is returned, truncated.
fn message_id(reply: &Reply) -> String {
    let candidate = reply
        .text
        .split_whitespace()
        .map(|token| token.trim_end_matches(['.', ',', ';', ')']))
        .rfind(|token| looks_like_id(token));
    match candidate {
        Some(id) => id.to_owned(),
        None => truncate(format!("{} {}", reply.code, reply.text).trim_end()).to_owned(),
    }
}

/// Returns true when a token can be a message identifier.
fn looks_like_id(token: &str) -> bool {
    token.len() >= MIN_ID_CHARS
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && token.bytes().any(|byte| byte.is_ascii_digit())
}

/// Cuts text to the identifier cap.
fn truncate(text: &str) -> String {
    text.chars().take(MAX_ID_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::task::JoinHandle;

    use super::*;

    const SECRET: &str = "example-secret-value";
    const ACCOUNT: &str = "example-account";
    const RECIPIENT: &str = "alice@example.invalid";
    const SECOND: &str = "bob@example.invalid";
    const BODY: &str = "The example body holds no instructions.";

    /// The canned answers of one fake server.
    #[derive(Clone)]
    struct Script {
        greeting_delay: Option<Duration>,
        greeting: &'static str,
        silent_after_greeting: bool,
        ehlo: &'static str,
        auth: &'static str,
        mail_from: &'static str,
        rcpt: &'static str,
        data: &'static str,
        data_final: &'static str,
        quit: &'static str,
    }

    impl Default for Script {
        fn default() -> Self {
            Self {
                greeting_delay: None,
                greeting: "220 example.invalid ESMTP\r\n",
                silent_after_greeting: false,
                ehlo: "250-example.invalid\r\n250 PIPELINING\r\n",
                auth: "235 2.7.0 accepted\r\n",
                mail_from: "250 2.1.0 ok\r\n",
                rcpt: "250 2.1.5 ok\r\n",
                data: "354 end with a line of one dot\r\n",
                data_final: "250 2.0.0 Ok: queued as EXAMPLEID42\r\n",
                quit: "221 2.0.0 bye\r\n",
            }
        }
    }

    /// Runs a fake server for one connection and returns the lines that it saw.
    async fn serve(script: Script) -> (String, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let handle = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut seen = exchange(stream, script).await;
            seen.shrink_to_fit();
            seen
        });
        (address, handle)
    }

    /// Speaks SMTP with one client and records every line that it receives.
    async fn exchange(stream: TcpStream, script: Script) -> Vec<String> {
        let (read, mut write) = stream.into_split();
        let mut reader = BufReader::new(read);
        let mut seen: Vec<String> = Vec::new();
        if !greet(&mut write, &script).await {
            return seen;
        }
        if script.silent_after_greeting {
            let mut sink = String::new();
            let _ = reader.read_line(&mut sink).await;
            // Hold the connection open without a reply, so the client runs out
            // of time instead of seeing a close.
            tokio::time::sleep(Duration::from_secs(5)).await;
            return seen;
        }
        while let Some(command) = read_command(&mut reader).await {
            seen.push(command.clone());
            if !answer(&mut reader, &mut write, &script, &command, &mut seen).await {
                break;
            }
        }
        seen
    }

    /// Sends the greeting, after any scripted delay. False when the write failed.
    async fn greet(write: &mut tokio::net::tcp::OwnedWriteHalf, script: &Script) -> bool {
        if let Some(delay) = script.greeting_delay {
            tokio::time::sleep(delay).await;
        }
        write.write_all(script.greeting.as_bytes()).await.is_ok()
    }

    /// Reads one command line, without its terminator. None at end of stream.
    async fn read_command(
        reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    ) -> Option<String> {
        let mut line = String::new();
        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
            return None;
        }
        Some(line.trim_end_matches(['\r', '\n']).to_owned())
    }

    /// Answers one command. False ends the dialogue.
    async fn answer(
        reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
        write: &mut tokio::net::tcp::OwnedWriteHalf,
        script: &Script,
        command: &str,
        seen: &mut Vec<String>,
    ) -> bool {
        let reply = reply_for(command, script);
        if !reply.is_empty() && write.write_all(reply.as_bytes()).await.is_err() {
            return false;
        }
        if command == "DATA" && reply.starts_with("354") {
            return relay_body(reader, write, script, seen).await;
        }
        if command.starts_with("RCPT TO:") && !reply.starts_with("25") {
            return false;
        }
        command != "QUIT"
    }

    /// Returns the canned answer that one command receives.
    fn reply_for(command: &str, script: &Script) -> &'static str {
        if command.starts_with("EHLO") {
            script.ehlo
        } else if command.starts_with("AUTH ") {
            script.auth
        } else if command.starts_with("MAIL FROM:") {
            script.mail_from
        } else if command.starts_with("RCPT TO:") {
            script.rcpt
        } else if command == "DATA" {
            script.data
        } else if command == "QUIT" {
            script.quit
        } else {
            ""
        }
    }

    /// Reads the `DATA` body until its terminating dot.
    ///
    /// Returns false when the connection closed before the terminator.
    async fn relay_body<R, W>(
        reader: &mut R,
        write: &mut W,
        script: &Script,
        seen: &mut Vec<String>,
    ) -> bool
    where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        loop {
            let mut body_line = String::new();
            if reader.read_line(&mut body_line).await.unwrap_or(0) == 0 {
                return false;
            }
            let body_line = body_line.trim_end_matches(['\r', '\n']).to_owned();
            let end = body_line == ".";
            seen.push(body_line);
            if end {
                let _ = write.write_all(script.data_final.as_bytes()).await;
                return true;
            }
        }
    }

    fn limits() -> Limits {
        Limits {
            connect_timeout: Duration::from_secs(2),
            command_timeout: Duration::from_secs(2),
            max_response_line: DEFAULT_MAX_RESPONSE_LINE,
        }
    }

    fn message() -> Vec<u8> {
        format!("From: {ACCOUNT}\r\nTo: {RECIPIENT}\r\nSubject: Example subject\r\n\r\n{BODY}\r\n")
            .into_bytes()
    }

    fn recipients() -> Vec<String> {
        vec![RECIPIENT.to_owned()]
    }

    #[tokio::test]
    async fn a_full_submit_returns_the_server_identifier() {
        let (address, server) = serve(Script::default()).await;
        let id = submit(&address, None, ACCOUNT, &recipients(), &message(), limits())
            .await
            .unwrap();
        assert_eq!(id, "EXAMPLEID42");
        let seen = server.await.unwrap();
        assert!(seen.iter().any(|line| line == "QUIT"));
        assert_eq!(seen.last().map(String::as_str), Some("QUIT"));
    }

    #[tokio::test]
    async fn every_recipient_gets_one_rcpt_line() {
        let (address, server) = serve(Script::default()).await;
        let to = vec![RECIPIENT.to_owned(), SECOND.to_owned()];
        submit(&address, None, ACCOUNT, &to, &message(), limits())
            .await
            .unwrap();
        let seen = server.await.unwrap();
        let rcpt: Vec<&String> = seen
            .iter()
            .filter(|line| line.starts_with("RCPT TO:"))
            .collect();
        assert_eq!(rcpt.len(), 2, "{seen:?}");
        assert!(rcpt.iter().any(|line| line.contains(RECIPIENT)));
        assert!(rcpt.iter().any(|line| line.contains(SECOND)));
    }

    #[tokio::test]
    async fn a_refused_recipient_stops_before_data() {
        let script = Script {
            rcpt: "550 5.1.1 no such user\r\n",
            ..Script::default()
        };
        let (address, server) = serve(script).await;
        let error = submit(&address, None, ACCOUNT, &recipients(), &message(), limits())
            .await
            .unwrap_err();
        let text = error.to_string();
        assert!(text.contains("RCPT TO"), "{text}");
        assert!(text.contains("550"), "{text}");
        let seen = server.await.unwrap();
        assert!(!seen.iter().any(|line| line == "DATA"), "{seen:?}");
        assert!(
            !seen.iter().any(|line| line.contains("The example body")),
            "{seen:?}"
        );
    }

    #[tokio::test]
    async fn a_dot_line_is_stuffed_and_endings_become_crlf() {
        let body = "first\n.\n.hidden\r\nlast";
        let (address, server) = serve(Script::default()).await;
        submit(
            &address,
            None,
            ACCOUNT,
            &recipients(),
            body.as_bytes(),
            limits(),
        )
        .await
        .unwrap();
        let seen = server.await.unwrap();
        assert!(seen.iter().any(|line| line == ".."), "{seen:?}");
        assert!(seen.iter().any(|line| line == "..hidden"), "{seen:?}");
        assert_eq!(seen.last().map(String::as_str), Some("QUIT"));
        let data = seen
            .iter()
            .position(|line| line == "DATA")
            .expect("the server saw DATA");
        let end = seen
            .iter()
            .position(|line| line == ".")
            .expect("the server saw the terminator");
        assert_eq!(
            seen[data + 1..end].to_vec(),
            vec![
                "first".to_owned(),
                "..".to_owned(),
                "..hidden".to_owned(),
                "last".to_owned()
            ]
        );
    }

    #[tokio::test]
    async fn a_plaintext_remote_target_is_refused() {
        let error = submit(
            "smtp://example.invalid:25",
            None,
            ACCOUNT,
            &recipients(),
            &message(),
            limits(),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, AerieError::Config(_)));
        assert!(error.to_string().contains("plaintext"));
    }

    #[tokio::test]
    async fn the_greeting_is_read_before_ehlo() {
        let script = Script {
            greeting_delay: Some(Duration::from_millis(100)),
            ..Script::default()
        };
        let (address, server) = serve(script).await;
        submit(&address, None, ACCOUNT, &recipients(), &message(), limits())
            .await
            .unwrap();
        let seen = server.await.unwrap();
        assert_eq!(seen.first().map(String::as_str), Some("EHLO localhost"));
        assert_eq!(seen.last().map(String::as_str), Some("QUIT"));
    }

    #[tokio::test]
    async fn a_wrong_code_at_ehlo_names_the_code_and_the_step() {
        let script = Script {
            ehlo: "500 5.5.1 unknown command\r\n",
            ..Script::default()
        };
        let (address, server) = serve(script).await;
        let error = submit(&address, None, ACCOUNT, &recipients(), &message(), limits())
            .await
            .unwrap_err();
        let text = error.to_string();
        assert!(text.contains("500"), "{text}");
        assert!(text.contains("EHLO"), "{text}");
        let seen = server.await.unwrap();
        assert!(!seen.iter().any(|line| line.starts_with("MAIL FROM")));
    }

    #[tokio::test]
    async fn an_auth_refusal_names_the_code_and_keeps_the_secret_out() {
        let script = Script {
            auth: "535 5.7.8 authentication refused\r\n",
            ..Script::default()
        };
        let (address, server) = serve(script).await;
        let credentials = Credentials {
            user: ACCOUNT.to_owned(),
            secret: SecretValue::new(SECRET.to_owned()),
        };
        let debug = format!("{credentials:?}");
        assert!(!debug.contains(SECRET), "{debug}");
        let error = submit(
            &address,
            Some(&credentials),
            ACCOUNT,
            &recipients(),
            &message(),
            limits(),
        )
        .await
        .unwrap_err();
        let text = error.to_string();
        assert!(text.contains("535"), "{text}");
        assert!(text.contains("refused authentication"), "{text}");
        assert!(!text.contains(SECRET), "{text}");
        let _ = server.await;
    }

    #[tokio::test]
    async fn a_silent_server_times_out_at_the_named_step() {
        let script = Script {
            silent_after_greeting: true,
            ..Script::default()
        };
        let (address, _server) = serve(script).await;
        let quick = Limits {
            connect_timeout: Duration::from_secs(1),
            command_timeout: Duration::from_millis(200),
            max_response_line: DEFAULT_MAX_RESPONSE_LINE,
        };
        let error = submit(&address, None, ACCOUNT, &recipients(), &message(), quick)
            .await
            .unwrap_err();
        let text = error.to_string();
        assert!(text.contains("EHLO"), "{text}");
        assert!(text.contains("did not answer"), "{text}");
    }

    #[tokio::test]
    async fn a_reply_line_above_the_cap_is_refused() {
        let script = Script {
            ehlo: "250 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n",
            ..Script::default()
        };
        let (address, _server) = serve(script).await;
        let small = Limits {
            connect_timeout: Duration::from_secs(1),
            command_timeout: Duration::from_secs(1),
            max_response_line: 16,
        };
        let error = submit(
            &address,
            None,
            ACCOUNT,
            &recipients(),
            message().as_slice(),
            small,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("cap"), "{error}");
    }

    #[test]
    fn credentials_debug_hides_the_secret() {
        let credentials = Credentials {
            user: ACCOUNT.to_owned(),
            secret: SecretValue::new(SECRET.to_owned()),
        };
        let debug = format!("{credentials:?}");
        assert!(debug.contains("Credentials"), "{debug}");
        assert!(!debug.contains(SECRET), "{debug}");
    }

    #[test]
    fn framing_uses_crlf_and_dot_stuffing() {
        assert_eq!(frame(b"a\n.\n"), b"a\r\n..\r\n.\r\n");
        assert_eq!(frame(b""), b".\r\n");
        assert_eq!(frame(b".x"), b"..x\r\n.\r\n");
    }

    #[test]
    fn the_id_falls_back_to_the_whole_line() {
        let reply = Reply {
            code: 250,
            text: "OK".to_owned(),
        };
        assert_eq!(message_id(&reply), "250 OK");
    }

    #[test]
    fn a_short_answer_is_not_an_id() {
        let reply = Reply {
            code: 250,
            text: "queued".to_owned(),
        };
        assert_eq!(message_id(&reply), "250 queued");
    }

    #[test]
    fn a_plain_local_target_is_plaintext() {
        let endpoint = Endpoint::parse("localhost:2525").unwrap();
        assert!(!endpoint.tls);
        let endpoint = Endpoint::parse("127.0.0.1:2525").unwrap();
        assert!(!endpoint.tls);
        let endpoint = Endpoint::parse("[::1]:2525").unwrap();
        assert!(!endpoint.tls);
        let endpoint = Endpoint::parse("example.invalid:465").unwrap();
        assert!(endpoint.tls);
    }

    #[test]
    fn an_envelope_value_with_a_newline_is_refused() {
        let error = envelope_value("recipient", "a@example.invalid\r\nBcc: x").unwrap_err();
        assert!(error.to_string().contains("recipient"), "{error}");
    }
}
