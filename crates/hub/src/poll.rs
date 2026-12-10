//! Fetching one JSON document from a connector endpoint.
//!
//! The poller is small on purpose. It sends one `GET`, with no redirect and no request
//! body, reads one response under a size cap and a timeout, and parses it as JSON. It
//! cannot follow a redirect to a host the operator did not name, and it cannot send a
//! credential to one either.
//!
//! Transport rules match the rest of the hub: `https` everywhere, and plaintext only on
//! loopback, which is how a test stands a server up.

use std::sync::Arc;
use std::time::Duration;

use aerie_core::{AerieError, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The largest response the poller reads.
pub const MAX_BYTES: usize = 1024 * 1024;

/// The largest response head a streaming post accepts.
pub const MAX_HEAD_BYTES: usize = 64 * 1024;

/// How long the whole exchange may take.
pub const TIMEOUT: Duration = Duration::from_secs(20);

/// One parsed endpoint URL.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Endpoint {
    /// `https`, or `http` for loopback only.
    pub scheme: String,
    /// The host name.
    pub host: String,
    /// The port, from the URL or the scheme's default.
    pub port: u16,
    /// The path and query.
    pub path: String,
}

impl Endpoint {
    /// Parses `https://host[:port]/path`.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for a scheme other than `https`, for plaintext
    /// on a host other than loopback, or for a URL without a host.
    pub fn parse(url: &str) -> Result<Self> {
        let (scheme, rest) = url
            .split_once("://")
            .ok_or_else(|| AerieError::Invalid(format!("{url} has no scheme")))?;
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "https" && scheme != "http" {
            return Err(AerieError::Invalid(format!(
                "{scheme} is not allowed; a connector polls https"
            )));
        }
        let (authority, path) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, "/"),
        };
        if authority.is_empty() {
            return Err(AerieError::Invalid(format!("{url} has no host")));
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => {
                let port: u16 = port
                    .parse()
                    .map_err(|_| AerieError::Invalid(format!("{url} has no usable port")))?;
                (host.to_owned(), port)
            }
            _ => (
                authority.to_owned(),
                if scheme == "https" { 443 } else { 80 },
            ),
        };
        let loopback = matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]");
        if scheme == "http" && !loopback {
            return Err(AerieError::Invalid(format!(
                "{url} is plaintext on a host that is not loopback; a connector polls https"
            )));
        }
        Ok(Self {
            scheme,
            host,
            port,
            path: path.to_owned(),
        })
    }

    /// Returns the value of a `Host` header.
    #[must_use]
    pub fn host_header(&self) -> String {
        if (self.scheme == "https" && self.port == 443)
            || (self.scheme == "http" && self.port == 80)
        {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// Polls one endpoint and returns the status and the body as they came.
///
/// A connector needs the status to tell an expired credential (`401`) from a broken
/// endpoint, and the two answers lead to different actions: one is refreshed and the
/// other waits. The body is returned unparsed so a caller can report what a schema
/// refusal was about.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a URL the transport will not use,
/// [`AerieError::Storage`] when the connection fails, and [`AerieError::Protocol`]
/// when the answer has no status.
pub async fn fetch_with_status(
    url: &str,
    cursor_header: &str,
    cursor: Option<&str>,
    accept: Option<&str>,
    credential: Option<(&str, &str)>,
) -> Result<(u16, Vec<u8>)> {
    let endpoint = Endpoint::parse(url)?;
    let mut request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nAccept: {}\r\nUser-Agent: aerie-hub/{}\r\nConnection: close\r\n",
        endpoint.path,
        endpoint.host_header(),
        accept.unwrap_or("application/json"),
        env!("CARGO_PKG_VERSION")
    );
    // The credential goes to the host the operator wrote and nowhere else: there is no
    // redirect handling here, so a 302 is a failed poll rather than a new destination.
    if let Some((header, value)) = credential {
        request.push_str(header);
        request.push_str(": ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    if let Some(cursor) = cursor
        && !cursor.is_empty()
    {
        request.push_str(cursor_header);
        request.push_str(": ");
        request.push_str(cursor);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    let response = tokio::time::timeout(TIMEOUT, exchange_raw(&endpoint, request.into_bytes()))
        .await
        .map_err(|_| AerieError::Protocol(format!("{url} took longer than {TIMEOUT:?}")))??;
    let status = status_of(&response, &endpoint.host)?;
    // A `200` is held to its promise: a body shorter than its own length is a broken
    // answer and not a short one. Any other status is returned whole, because what a
    // refusal says is the caller's business.
    let body = if status == 200 {
        body_of(&response, &endpoint.host)?
    } else {
        body_of_any(&response, &endpoint.host)?
    };
    Ok((status, body))
}

/// Posts one JSON body and returns the status code.
///
/// A notification cares about the answer and not the body, so the reply is read
/// to the end and only its status is returned. A header value is refused when it
/// holds a line break: the caller builds those values from a signature, and a
/// value that could end the header block would let a secret reshape the request.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a URL the transport will not use or a
/// header value that is not one line, [`AerieError::Storage`] when the
/// connection fails, and [`AerieError::Protocol`] when the answer has no status.
pub async fn post(url: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<u16> {
    let endpoint = Endpoint::parse(url)?;
    let mut request = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\n\
         Content-Type: application/json\r\nUser-Agent: aerie-hub/{}\r\n\
         Content-Length: {}\r\nConnection: close\r\n",
        endpoint.path,
        endpoint.host_header(),
        env!("CARGO_PKG_VERSION"),
        body.len()
    );
    for (name, value) in headers {
        if name.contains(['\r', '\n', ':']) || value.contains(['\r', '\n']) {
            return Err(AerieError::Invalid(format!(
                "the header {name} is not one line"
            )));
        }
        request.push_str(name);
        request.push_str(": ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    let mut bytes = request.into_bytes();
    bytes.extend_from_slice(body);
    let response = tokio::time::timeout(TIMEOUT, exchange_raw(&endpoint, bytes))
        .await
        .map_err(|_| AerieError::Protocol(format!("{url} took longer than {TIMEOUT:?}")))??;
    status_of(&response, &endpoint.host)
}

/// Posts one body and returns the status and the body as they came.
///
/// A proxy forwards whatever the provider answered, including an error, so this
/// does not require `200` and does not parse the body.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a URL the transport will not use or a
/// header value that is not one line, and [`AerieError::Storage`] when the
/// connection fails.
pub async fn post_raw(url: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<(u16, Vec<u8>)> {
    let endpoint = Endpoint::parse(url)?;
    let mut request = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\n\
         Content-Type: application/json\r\nUser-Agent: aerie-hub/{}\r\n\
         Content-Length: {}\r\nConnection: close\r\n",
        endpoint.path,
        endpoint.host_header(),
        env!("CARGO_PKG_VERSION"),
        body.len()
    );
    for (name, value) in headers {
        if name.contains(['\r', '\n', ':']) || value.contains(['\r', '\n']) {
            return Err(AerieError::Invalid(format!(
                "the header {name} is not one line"
            )));
        }
        request.push_str(name);
        request.push_str(": ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    let mut bytes = request.into_bytes();
    bytes.extend_from_slice(body);
    let response = tokio::time::timeout(TIMEOUT, exchange_raw(&endpoint, bytes))
        .await
        .map_err(|_| AerieError::Protocol(format!("{url} took longer than {TIMEOUT:?}")))??;
    let status = status_of(&response, &endpoint.host)?;
    let body = body_of_any(&response, &endpoint.host)?;
    Ok((status, body))
}

/// Splits a response into its body without demanding a status.
fn body_of_any(response: &[u8], host: &str) -> Result<Vec<u8>> {
    let end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| AerieError::Protocol(format!("{host} sent no header terminator")))?;
    let head = std::str::from_utf8(&response[..end])
        .map_err(|_| AerieError::Protocol(format!("{host} sent a header that is not UTF-8")))?;
    let mut chunked = false;
    for line in head.split("\r\n").skip(1) {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("transfer-encoding")
            && value.trim().eq_ignore_ascii_case("chunked")
        {
            chunked = true;
        }
    }
    let body = &response[end + 4..];
    if chunked {
        return dechunk(body, host);
    }
    Ok(body.to_vec())
}

/// Returns the status code of a response.
fn status_of(response: &[u8], host: &str) -> Result<u16> {
    let end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| AerieError::Protocol(format!("{host} sent no header terminator")))?;
    let head = std::str::from_utf8(&response[..end])
        .map_err(|_| AerieError::Protocol(format!("{host} sent a header that is not UTF-8")))?;
    head.split("\r\n")
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| AerieError::Protocol(format!("{host} sent no status code")))
}

/// Opens the connection, sends the request, and returns the whole answer.
///
/// A caller that wants only the status uses this, because the body of a `204`
/// is empty and parsing it would report a missing status.
async fn exchange_raw(endpoint: &Endpoint, request: Vec<u8>) -> Result<Vec<u8>> {
    let mut stream = connect_stream(endpoint).await?;
    send_request(&mut stream, endpoint, &request).await?;
    let mut response = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let read = stream
            .read(&mut buffer)
            .await
            .map_err(|e| AerieError::Storage(format!("read from {}: {e}", endpoint.host)))?;
        if read == 0 {
            break;
        }
        response.extend_from_slice(&buffer[..read]);
        if response.len() > MAX_BYTES {
            return Err(AerieError::Protocol(format!(
                "{} sent more than {MAX_BYTES} bytes",
                endpoint.host
            )));
        }
    }
    Ok(response)
}

/// Opens the connection that one request travels on.
async fn connect_stream(endpoint: &Endpoint) -> Result<Box<dyn Stream>> {
    let raw = tokio::net::TcpStream::connect((endpoint.host.as_str(), endpoint.port))
        .await
        .map_err(|e| AerieError::Storage(format!("connect {}: {e}", endpoint.host)))?;
    let _ = raw.set_nodelay(true);
    let stream: Box<dyn Stream> = if endpoint.scheme == "https" {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let config = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let name = rustls::pki_types::ServerName::try_from(endpoint.host.clone()).map_err(|e| {
            AerieError::Invalid(format!("{} is not a server name: {e}", endpoint.host))
        })?;
        let stream_tls = tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect(name, raw)
            .await
            .map_err(|e| AerieError::Storage(format!("TLS to {}: {e}", endpoint.host)))?;
        Box::new(stream_tls)
    } else {
        Box::new(raw)
    };
    Ok(stream)
}

/// Writes one request onto an open stream.
async fn send_request(
    stream: &mut Box<dyn Stream>,
    endpoint: &Endpoint,
    request: &[u8],
) -> Result<()> {
    stream
        .write_all(request)
        .await
        .map_err(|e| AerieError::Storage(format!("send to {}: {e}", endpoint.host)))?;
    stream
        .flush()
        .await
        .map_err(|e| AerieError::Storage(format!("flush to {}: {e}", endpoint.host)))?;
    Ok(())
}

/// Posts one body and streams the answer as it arrives.
///
/// The caller gets the status and the body bytes in order, as the provider sends
/// them, so a `stream: true` client sees tokens when the provider produced them and
/// not when the last one arrived. A read error ends the stream with the error; a
/// client that has gone away ends it quietly.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a URL the transport will not use or a header
/// that is not one line, and [`AerieError::Storage`] when the connection fails.
pub async fn stream_post(
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    status: tokio::sync::oneshot::Sender<u16>,
    sink: tokio::sync::mpsc::Sender<Vec<u8>>,
) -> Result<()> {
    let endpoint = Endpoint::parse(url)?;
    let bytes = request_bytes(&endpoint, headers, body)?;

    let mut stream = connect_stream(&endpoint).await?;
    send_request(&mut stream, &endpoint, &bytes).await?;
    // The head arrives first, and the status is all the caller needs from it.
    let (head, body_start) = read_head(&mut stream, &endpoint).await?;
    let code = status_of(&head, &endpoint.host)?;
    let _ = status.send(code);
    // A provider frames an event stream with chunk sizes. The client is given its
    // own framing, so those bytes are removed here rather than forwarded.
    let chunked = head_is_chunked(&head[..body_start]);
    let dechunker = Dechunker::default();
    // Whatever followed the head is the first body bytes.
    let rest = head[body_start + 4..].to_vec();
    stream_body(&mut stream, sink, chunked, dechunker, rest).await
}

/// Builds the request line and headers, with the body appended.
fn request_bytes(endpoint: &Endpoint, headers: &[(&str, &str)], body: &[u8]) -> Result<Vec<u8>> {
    let mut request = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nAccept: text/event-stream\r\n\
         Content-Type: application/json\r\nUser-Agent: aerie-hub/{}\r\n\
         Content-Length: {}\r\nConnection: close\r\n",
        endpoint.path,
        endpoint.host_header(),
        env!("CARGO_PKG_VERSION"),
        body.len()
    );
    for (name, value) in headers {
        if name.contains(['\r', '\n', ':']) || value.contains(['\r', '\n']) {
            return Err(AerieError::Invalid(format!(
                "the header {name} is not one line"
            )));
        }
        request.push_str(name);
        request.push_str(": ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    let mut bytes = request.into_bytes();
    bytes.extend_from_slice(body);
    Ok(bytes)
}

/// Reads until the end of the response head, and returns it with the body's offset.
async fn read_head(stream: &mut Box<dyn Stream>, endpoint: &Endpoint) -> Result<(Vec<u8>, usize)> {
    let mut head = Vec::new();
    let mut buffer = [0u8; 8192];
    let body_start = loop {
        let read = stream
            .read(&mut buffer)
            .await
            .map_err(|e| AerieError::Storage(format!("read from {}: {e}", endpoint.host)))?;
        if read == 0 {
            return Err(AerieError::Protocol(format!(
                "{} closed before it sent a status",
                endpoint.host
            )));
        }
        head.extend_from_slice(&buffer[..read]);
        if let Some(end) = head.windows(4).position(|window| window == b"\r\n\r\n") {
            break end;
        }
        if head.len() > MAX_HEAD_BYTES {
            return Err(AerieError::Protocol(format!(
                "{} sent a header longer than {MAX_HEAD_BYTES} bytes",
                endpoint.host
            )));
        }
    };
    Ok((head, body_start))
}

/// Forwards the body pieces to the sink until the provider ends the stream.
async fn stream_body(
    stream: &mut Box<dyn Stream>,
    sink: tokio::sync::mpsc::Sender<Vec<u8>>,
    chunked: bool,
    mut dechunker: Dechunker,
    mut rest: Vec<u8>,
) -> Result<()> {
    let mut buffer = [0u8; 8192];
    loop {
        let pieces: Vec<Vec<u8>> = if chunked {
            dechunker.push(&rest)
        } else {
            vec![std::mem::take(&mut rest)]
        };
        rest.clear();
        if !send_pieces(&sink, pieces).await {
            return Ok(());
        }
        if dechunker.done {
            return Ok(());
        }
        if !read_more(stream, &mut buffer, &mut rest).await {
            return Ok(());
        }
    }
}

/// Sends the completed pieces, and says whether the sink is still open.
async fn send_pieces(sink: &tokio::sync::mpsc::Sender<Vec<u8>>, pieces: Vec<Vec<u8>>) -> bool {
    for piece in pieces {
        if piece.is_empty() {
            continue;
        }
        if sink.send(piece).await.is_err() {
            return false;
        }
    }
    true
}

/// Reads the next bytes into `rest`, and says whether the stream has more.
async fn read_more(stream: &mut Box<dyn Stream>, buffer: &mut [u8], rest: &mut Vec<u8>) -> bool {
    match stream.read(buffer).await {
        Ok(0) | Err(_) => false,
        Ok(read) => {
            rest.extend_from_slice(&buffer[..read]);
            true
        }
    }
}

/// Answers whether a response head frames its body with chunk sizes.
fn head_is_chunked(head: &[u8]) -> bool {
    let Ok(head) = std::str::from_utf8(head) else {
        return false;
    };
    head.split("\r\n").any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.trim().eq_ignore_ascii_case("transfer-encoding")
                && value.trim().eq_ignore_ascii_case("chunked")
        })
    })
}

/// Removes chunked framing from a body that arrives in pieces.
///
/// A chunk may be split across two reads and a read may hold many chunks, so the
/// state lasts as long as the body does. The sizes are dropped and the pieces are
/// returned as they complete, which keeps one provider write as one client write.
#[derive(Default)]
struct Dechunker {
    buffer: Vec<u8>,
    left: usize,
    need_crlf: bool,
    done: bool,
}

impl Dechunker {
    /// Takes more bytes and returns every piece they completed.
    fn push(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        self.buffer.extend_from_slice(bytes);
        let mut out = Vec::new();
        while !self.done {
            if self.need_crlf {
                if self.buffer.len() < 2 {
                    break;
                }
                self.buffer.drain(..2);
                self.need_crlf = false;
            }
            if self.left == 0 {
                let Some(end) = self.buffer.windows(2).position(|window| window == b"\r\n") else {
                    break;
                };
                let Ok(header) = std::str::from_utf8(&self.buffer[..end]) else {
                    self.done = true;
                    break;
                };
                let size = usize::from_str_radix(header.split(';').next().unwrap_or("").trim(), 16)
                    .unwrap_or(0);
                self.buffer.drain(..end + 2);
                if size == 0 {
                    self.done = true;
                    break;
                }
                self.left = size;
            }
            if self.buffer.len() < self.left {
                break;
            }
            out.push(self.buffer.drain(..self.left).collect());
            self.left = 0;
            self.need_crlf = true;
        }
        out
    }
}

/// A stream that is either plaintext or TLS.
trait Stream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Stream for T {}

/// Splits a response into its status and body.
///
/// The body is taken from `Content-Length`, from chunked framing, or from the end of
/// the connection. A response that says one thing and sends another is refused.
fn body_of(response: &[u8], host: &str) -> Result<Vec<u8>> {
    let end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| AerieError::Protocol(format!("{host} sent no header terminator")))?;
    let head = std::str::from_utf8(&response[..end])
        .map_err(|_| AerieError::Protocol(format!("{host} sent a header that is not UTF-8")))?;
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap_or_default();
    let code: u16 = status
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| AerieError::Protocol(format!("{host} sent no status code")))?;
    if code != 200 {
        return Err(AerieError::Protocol(format!(
            "{host} answered {code}, and a poll needs 200"
        )));
    }
    let mut length = None;
    let mut chunked = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            if name == "content-length" {
                length = value.parse::<usize>().ok();
            } else if name == "transfer-encoding" && value.eq_ignore_ascii_case("chunked") {
                chunked = true;
            }
        }
    }
    let body = &response[end + 4..];
    if chunked {
        return dechunk(body, host);
    }
    match length {
        Some(length) if body.len() < length => Err(AerieError::Protocol(format!(
            "{host} promised {length} bytes and sent {}",
            body.len()
        ))),
        Some(length) => Ok(body[..length].to_vec()),
        None => Ok(body.to_vec()),
    }
}

/// Removes chunked framing.
fn dechunk(body: &[u8], host: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = body;
    loop {
        let Some(end) = rest.windows(2).position(|window| window == b"\r\n") else {
            return Err(AerieError::Protocol(format!(
                "{host} sent a chunk header with no terminator"
            )));
        };
        let header = std::str::from_utf8(&rest[..end]).map_err(|_| {
            AerieError::Protocol(format!("{host} sent a chunk size that is not UTF-8"))
        })?;
        let size = usize::from_str_radix(header.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| AerieError::Protocol(format!("{host} sent a chunk size of {header}")))?;
        rest = &rest[end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if rest.len() < size + 2 {
            return Err(AerieError::Protocol(format!(
                "{host} sent a chunk shorter than its size"
            )));
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    fn serve_once(response: &'static str) -> String {
        serve_bytes(response.as_bytes().to_vec())
    }

    fn serve_bytes(response: Vec<u8>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buffer = [0u8; 4096];
                let _ = stream.read(&mut buffer);
                let _ = stream.write_all(&response);
            }
        });
        format!("http://127.0.0.1:{}{}", address.port(), "/items")
    }

    /// Polls one endpoint and parses a `200` answer, as a connector does.
    async fn fetch_json(url: &str, cursor: Option<&str>) -> Result<serde_json::Value> {
        let (status, body) = fetch_with_status(url, "X-Cursor", cursor, None, None).await?;
        if status != 200 {
            return Err(AerieError::Protocol(format!(
                "the endpoint answered {status}"
            )));
        }
        serde_json::from_slice(&body).map_err(|e| AerieError::Protocol(format!("not JSON: {e}")))
    }

    #[tokio::test]
    async fn a_json_body_with_a_length_is_read() {
        let url = serve_once("HTTP/1.1 200 OK\r\nContent-Length: 12\r\n\r\n{\"next\":\"2\"}");
        let value = fetch_json(&url, None).await.unwrap();
        assert_eq!(value["next"], "2");
    }

    #[tokio::test]
    async fn a_chunked_body_is_assembled() {
        let url = serve_once(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n7\r\n{\"a\":1}\r\n0\r\n\r\n",
        );
        let value = fetch_json(&url, None).await.unwrap();
        assert_eq!(value["a"], 1);
    }

    #[tokio::test]
    async fn chunk_sizes_split_across_reads_are_removed() {
        let mut dechunker = Dechunker::default();
        assert!(
            dechunker.push(b"5\r\nhel").is_empty(),
            "half a chunk is kept"
        );
        assert_eq!(dechunker.push(b"lo\r\n").concat(), b"hello");
        assert_eq!(
            dechunker.push(b"3\r\nwor\r\n3\r\nld!").concat(),
            b"world!",
            "two chunks in one read are two pieces"
        );
        assert!(!dechunker.done, "the last chunk has no terminator yet");
        assert!(dechunker.push(b"\r\n0\r\n\r\n").is_empty());
        assert!(dechunker.done, "the zero chunk ends the body");
    }

    #[tokio::test]
    async fn a_streamed_body_reaches_the_sink_as_it_arrives() {
        // A provider that sends its head, then one event, waits, then another.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer).await;
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
            stream.write_all(head.as_bytes()).await.unwrap();
            stream.write_all(b"b\r\ndata: one\n\n\r\n").await.unwrap();
            stream.flush().await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
            stream
                .write_all(b"b\r\ndata: two\n\n\r\n0\r\n\r\n")
                .await
                .unwrap();
        });
        let url = format!("http://{address}/chat/completions");
        let (status_tx, status_rx) = tokio::sync::oneshot::channel();
        let (sink, mut pieces) = tokio::sync::mpsc::channel(8);
        let task =
            tokio::spawn(async move { stream_post(&url, &[], b"{}", status_tx, sink).await });
        assert_eq!(status_rx.await.unwrap(), 200);
        let first = pieces.recv().await.unwrap();
        assert_eq!(first, b"data: one\n\n", "the first event is not held back");
        let second = pieces.recv().await.unwrap();
        assert_eq!(second, b"data: two\n\n", "the framing is not forwarded");
        assert!(
            pieces.recv().await.is_none(),
            "the zero chunk ends the stream"
        );
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_body_with_no_length_runs_to_the_end() {
        let url = serve_once("HTTP/1.1 200 OK\r\n\r\n{\"ok\":true}");
        let value = fetch_json(&url, None).await.unwrap();
        assert_eq!(value["ok"], true);
    }

    #[tokio::test]
    async fn a_status_other_than_200_is_returned_whole() {
        // A connector reads the status to tell an expired credential from a broken
        // endpoint, so the refusal is returned rather than turned into an error.
        let url = serve_once("HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\n\r\n{}");
        let (status, body) = fetch_with_status(&url, "X-Cursor", None, None, None)
            .await
            .unwrap();
        assert_eq!(status, 401);
        assert_eq!(body, b"{}");
        let url = serve_once("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
        let (status, _) = fetch_with_status(&url, "X-Cursor", None, None, None)
            .await
            .unwrap();
        assert_eq!(status, 200);
    }

    #[tokio::test]
    async fn a_short_body_is_refused() {
        let url = serve_once("HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\n{}");
        let error = fetch_json(&url, None).await.unwrap_err();
        assert!(error.to_string().contains("promised"), "{error}");
    }

    #[tokio::test]
    async fn a_body_that_is_not_json_is_refused() {
        let url = serve_once("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello");
        let error = fetch_json(&url, None).await.unwrap_err();
        assert!(error.to_string().contains("not JSON"), "{error}");
    }

    #[test]
    fn plaintext_is_allowed_only_on_loopback() {
        assert!(Endpoint::parse("http://127.0.0.1:8080/x").is_ok());
        assert!(Endpoint::parse("http://localhost/x").is_ok());
        let error = Endpoint::parse("http://example.com/x").unwrap_err();
        assert!(error.to_string().contains("https"), "{error}");
        assert!(Endpoint::parse("ftp://example.com/x").is_err());
        assert!(Endpoint::parse("https://example.com").is_ok());
        let endpoint = Endpoint::parse("https://example.com:8443/a?b=1").unwrap();
        assert_eq!(endpoint.port, 8443);
        assert_eq!(endpoint.path, "/a?b=1");
        assert_eq!(endpoint.host_header(), "example.com:8443");
    }

    #[test]
    fn an_https_url_without_a_port_uses_443() {
        let endpoint = Endpoint::parse("https://api.example.com/items").unwrap();
        assert_eq!(endpoint.port, 443);
        assert_eq!(endpoint.host_header(), "api.example.com");
    }

    #[tokio::test]
    async fn the_cursor_is_sent_in_the_named_header() {
        // The server answers only when it sees the header, so the value has to travel.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = vec![0u8; 4096];
            let read = stream.read(&mut buffer).await.unwrap();
            let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
            let body = if request.contains("X-Cursor: 41") {
                r#"{"next":"42"}"#
            } else {
                r#"{"next":"?"}"#
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        });
        let url = format!("http://127.0.0.1:{}/items", address.port());
        let value = fetch_json(&url, Some("41")).await.unwrap();
        assert_eq!(value["next"], "42");
        handle.await.unwrap();
    }
}
