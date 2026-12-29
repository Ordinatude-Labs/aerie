//! One HTTP request, with the limits a security-sensitive read needs.
//!
//! The hub reaches a few services itself: a CalDAV collection, an SMTP and an IMAP
//! server, and now a Vault or OpenBao. Each has its own protocol code, but the
//! transport questions are the same, and they are the ones that go wrong: a
//! remote host must be TLS, a plaintext remote target is refused, the response has
//! a cap and never a truncation, and a request has a timeout.
//!
//! This module is the transport only. It does not decide what a status means to
//! the caller; it returns the code and the body.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use aerie_core::{AerieError, Result};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::ServerName;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

/// The default time that a connection attempt may take.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The default time that one request and its response may take.
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
/// The default maximum length of a response, in bytes.
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 1024 * 1024;
/// The default maximum length of one header line, in bytes.
pub const DEFAULT_MAX_LINE: usize = 8 * 1024;

/// Where one request goes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Target {
    /// The host name or address.
    pub host: String,
    /// The port.
    pub port: u16,
    /// True when the connection uses TLS.
    pub tls: bool,
}

impl Target {
    /// Parses one `host:port` authority.
    ///
    /// A loopback host is reached in plaintext, because the traffic never leaves
    /// the machine. Any other host is reached over TLS with the public roots. A
    /// remote plaintext target cannot be expressed, and that is the point.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when the authority has no port, a port that
    /// is not a number, port zero, or a scheme.
    pub fn parse(authority: &str) -> Result<Self> {
        let authority = authority.trim();
        if authority.contains("://") || authority.contains('/') {
            return Err(AerieError::Config(
                "a target is host:port, with no scheme and no path".to_owned(),
            ));
        }
        let (host, port) = authority.rsplit_once(':').ok_or_else(|| {
            AerieError::Config(format!("{authority:?} names no port; use host:port"))
        })?;
        if host.is_empty() {
            return Err(AerieError::Config(format!("{authority:?} names no host")));
        }
        let port: u16 = port.parse().map_err(|_| {
            AerieError::Config(format!("{authority:?} has a port that is not a number"))
        })?;
        if port == 0 {
            return Err(AerieError::Config(format!("{authority:?} has port zero")));
        }
        let tls = !is_loopback_host(host);
        Ok(Self {
            host: host.to_owned(),
            port,
            tls,
        })
    }
}

/// The limits of one exchange.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Limits {
    /// The time that the connection and the TLS handshake may take.
    pub connect_timeout: Duration,
    /// The time that the request and its response may take.
    pub command_timeout: Duration,
    /// The maximum length of the response, in bytes.
    pub max_response_bytes: usize,
    /// The maximum length of one line in the response head, in bytes.
    pub max_line: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            command_timeout: DEFAULT_COMMAND_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            max_line: DEFAULT_MAX_LINE,
        }
    }
}

/// One response from the server.
pub struct Response {
    /// The status code.
    pub status: u16,
    /// The body, after the framing is removed.
    pub body: Vec<u8>,
}

/// Builds one request with an explicit method, for a caller the connector interface has.
///
/// `get_request` and `post_request` are the shapes the hub's own protocols use. A connector needs
/// `PUT` and `DELETE` as well, so the one builder is exposed rather than a fourth copy of it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the method, a header name or value, or the path holds a
/// character it cannot carry, or when a body is given with a content type that is empty.
pub fn request(
    method: &str,
    target: &Target,
    path: &str,
    headers: &[(&str, &str)],
    content_type: &str,
    body: Option<&[u8]>,
) -> Result<Vec<u8>> {
    if method.is_empty() || method.chars().any(char::is_control) {
        return Err(AerieError::Invalid(
            "a request method is a name without a control character".to_owned(),
        ));
    }
    if let Some(body) = body {
        if content_type.is_empty() || content_type.chars().any(char::is_control) {
            return Err(AerieError::Invalid(
                "a content type holds a character it cannot carry".to_owned(),
            ));
        }
        return build_request(method, target, path, headers, Some((content_type, body)));
    }
    build_request(method, target, path, headers, None)
}

/// Builds one `GET` request with no body.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a header name or value holds a control
/// character, or when the path holds a space or a control character.
pub fn get_request(target: &Target, path: &str, headers: &[(&str, &str)]) -> Result<Vec<u8>> {
    build_request("GET", target, path, headers, None)
}

/// Builds one `POST` request with a body.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a header, a path, or a content type that holds a
/// character it cannot carry.
pub fn post_request(
    target: &Target,
    path: &str,
    headers: &[(&str, &str)],
    content_type: &str,
    body: &[u8],
) -> Result<Vec<u8>> {
    if content_type.is_empty() || content_type.chars().any(char::is_control) {
        return Err(AerieError::Invalid(
            "a content type holds a character it cannot carry".to_owned(),
        ));
    }
    build_request("POST", target, path, headers, Some((content_type, body)))
}

/// Builds one request.
///
/// The headers are written in the order given, so a caller cannot smuggle a line
/// break into a name or a value: both are checked here. The body is written last and
/// its length is the one stated in `Content-Length`, so the two cannot disagree.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a header name or value holds a control
/// character, or when the path holds a space or a control character.
fn build_request(
    method: &str,
    target: &Target,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<(&str, &[u8])>,
) -> Result<Vec<u8>> {
    if path
        .chars()
        .any(|c| c.is_control() || c == ' ' || c == '\r' || c == '\n')
    {
        return Err(AerieError::Invalid(
            "a request path holds a space or a control character".to_owned(),
        ));
    }
    let host = if target.host.contains(':') {
        format!("[{}]:{}", target.host, target.port)
    } else {
        format!("{}:{}", target.host, target.port)
    };
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\n\
         Host: {host}\r\n\
         Accept: application/json\r\n\
         Connection: close\r\n"
    );
    if let Some((content_type, body)) = body {
        request.push_str("Content-Type: ");
        request.push_str(content_type);
        request.push_str("\r\nContent-Length: ");
        request.push_str(&body.len().to_string());
        request.push_str("\r\n");
    }
    for (name, value) in headers {
        if name.is_empty()
            || name.chars().any(|c| c.is_control() || c == ':')
            || value.chars().any(char::is_control)
        {
            return Err(AerieError::Invalid(
                "a request header holds a character it cannot carry".to_owned(),
            ));
        }
        request.push_str(name);
        request.push_str(": ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    if let Some((_, body)) = body {
        return Ok([request.into_bytes(), body.to_vec()].concat());
    }
    Ok(request.into_bytes())
}

/// Sends one request and reads the response, within the limits.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the host cannot be a TLS server name,
/// [`AerieError::Storage`] when the connection fails, and
/// [`AerieError::Protocol`] when the response is malformed or above a cap.
pub async fn exchange(target: &Target, limits: &Limits, request: &[u8]) -> Result<Response> {
    exchange_with_roots(target, limits, request, &[]).await
}

/// Performs one exchange with additional PEM trust roots beside the public roots.
///
/// `roots_pem` is empty for the ordinary public-root path. A non-empty value must hold at least one
/// PEM `CERTIFICATE` item, which is used for a self-hosted hub signed by a private CA. The extra
/// certificates are only trusted for this request; nothing is written to the process store.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when `roots_pem` is not a valid PEM certificate list, in addition
/// to the transport and framing errors of [`exchange`].
pub async fn exchange_with_roots(
    target: &Target,
    limits: &Limits,
    request: &[u8],
    roots_pem: &[u8],
) -> Result<Response> {
    exchange_with_identity(target, limits, request, roots_pem, &[]).await
}

/// Send one request with optional additional roots and a session-only client PEM bundle.
/// The bundle contains a leaf-first certificate chain and one private key.
///
/// # Errors
///
/// Returns the errors of [`exchange_with_roots`] and rejects malformed or mismatched
/// identities and attempts to use an identity over plaintext.
pub async fn exchange_with_identity(
    target: &Target,
    limits: &Limits,
    request: &[u8],
    roots_pem: &[u8],
    identity: &[u8],
) -> Result<Response> {
    if !identity.is_empty() && !target.tls {
        return Err(AerieError::Config(
            "a client certificate requires HTTPS".into(),
        ));
    }
    let mut stream = connect(target, limits, roots_pem, identity).await?;
    timeout(limits.command_timeout, async {
        stream
            .write_all(request)
            .await
            .map_err(|error| io_error("send the request", &error))?;
        stream
            .flush()
            .await
            .map_err(|error| io_error("send the request", &error))?;
        read_response(&mut stream, limits).await
    })
    .await
    .map_err(|_| timeout_error("read the response", limits))?
}

/// A stream that may or may not be encrypted.
trait IoStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> IoStream for T {}

async fn connect(
    target: &Target,
    limits: &Limits,
    roots_pem: &[u8],
    identity: &[u8],
) -> Result<Box<dyn IoStream>> {
    let host = target.host.clone();
    let port = target.port;
    let tls = target.tls;

    let attempt = async move {
        let tcp = TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|error| io_error("connect", &error))?;
        let _ = tcp.set_nodelay(true);
        if !tls {
            // The host is loopback, so the traffic never leaves the machine.
            return Ok(Box::new(tcp) as Box<dyn IoStream>);
        }
        let connector = TlsConnector::from(Arc::new(client_config(roots_pem, identity)?));
        let name = ServerName::try_from(host.clone()).map_err(|error| {
            AerieError::Config(format!("{host} is not a TLS server name: {error}"))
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

fn client_config(extra_roots_pem: &[u8], identity: &[u8]) -> Result<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if !extra_roots_pem.iter().all(u8::is_ascii_whitespace) {
        let mut added = 0usize;
        for cert in CertificateDer::pem_slice_iter(extra_roots_pem) {
            let cert = cert.map_err(|error| {
                AerieError::Config(format!("the CA certificate cannot be parsed: {error}"))
            })?;
            roots.add(cert).map_err(|error| {
                AerieError::Config(format!("the CA certificate was refused: {error}"))
            })?;
            added += 1;
        }
        if added == 0 {
            return Err(AerieError::Config(
                "the CA certificate contains no PEM CERTIFICATE block".to_owned(),
            ));
        }
    }
    let builder = ClientConfig::builder().with_root_certificates(roots);
    if identity.is_empty() {
        return Ok(builder.with_no_client_auth());
    }
    let chain = CertificateDer::pem_slice_iter(identity)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| AerieError::Config("invalid client certificate chain".into()))?;
    let key = rustls::pki_types::PrivateKeyDer::from_pem_slice(identity)
        .map_err(|_| AerieError::Config("invalid client private key".into()))?;
    builder.with_client_auth_cert(chain, key).map_err(|_| {
        AerieError::Config("check the client certificate and its matching private key".into())
    })
}

/// Returns true when a host is the loopback address or `localhost`.
#[must_use]
pub fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}

async fn read_response(stream: &mut Box<dyn IoStream>, limits: &Limits) -> Result<Response> {
    let mut remaining = limits.max_response_bytes;
    let status_line = read_line(stream, limits, &mut remaining).await?;
    let mut fields = status_line.split_whitespace();
    let version = fields.next().unwrap_or_default();
    if !version.starts_with("HTTP/1.") {
        return Err(AerieError::Protocol(format!(
            "the server sent a status line that does not start with HTTP/1.: {}",
            shorten(&status_line)
        )));
    }
    let status = fields
        .next()
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| {
            AerieError::Protocol(format!(
                "the server sent a status line without a code: {}",
                shorten(&status_line)
            ))
        })?;
    let mut content_length = None;
    let mut chunked = false;
    loop {
        let line = read_line(stream, limits, &mut remaining).await?;
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(AerieError::Protocol(format!(
                "the server sent a header without a colon: {}",
                shorten(&line)
            )));
        };
        let name = name.trim().to_ascii_lowercase();
        if name == "content-length" {
            content_length = Some(value.trim().parse::<usize>().map_err(|_| {
                AerieError::Protocol(format!(
                    "the server sent a content length that does not parse: {}",
                    shorten(value)
                ))
            })?);
        } else if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
            chunked = true;
        }
    }
    let body = if chunked {
        read_chunks(stream, limits, &mut remaining).await?
    } else if let Some(length) = content_length {
        if length > remaining {
            return Err(over_cap(limits));
        }
        let mut body = vec![0_u8; length];
        stream
            .read_exact(&mut body)
            .await
            .map_err(|error| io_error("read the body", &error))?;
        body
    } else {
        read_until_close(stream, limits, &mut remaining).await?
    };
    Ok(Response { status, body })
}

async fn read_line(
    stream: &mut Box<dyn IoStream>,
    limits: &Limits,
    remaining: &mut usize,
) -> Result<String> {
    let mut line = Vec::new();
    loop {
        let mut byte = [0_u8; 1];
        let read = stream
            .read(&mut byte)
            .await
            .map_err(|error| io_error("read the response", &error))?;
        if read == 0 {
            return Err(AerieError::Protocol(
                "the server closed the connection before a line ended".to_owned(),
            ));
        }
        if *remaining == 0 {
            return Err(over_cap(limits));
        }
        *remaining -= 1;
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
        if line.len() > limits.max_line {
            return Err(AerieError::Protocol(format!(
                "the server sent a line above the cap of {} bytes",
                limits.max_line
            )));
        }
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    Ok(String::from_utf8_lossy(&line).into_owned())
}

async fn read_chunks(
    stream: &mut Box<dyn IoStream>,
    limits: &Limits,
    remaining: &mut usize,
) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line = read_line(stream, limits, remaining).await?;
        let size_text = line.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| {
            AerieError::Protocol(format!(
                "the server sent a chunk size that does not parse: {}",
                shorten(size_text)
            ))
        })?;
        if size == 0 {
            loop {
                let trailer = read_line(stream, limits, remaining).await?;
                if trailer.is_empty() {
                    return Ok(body);
                }
            }
        }
        if size > *remaining {
            return Err(over_cap(limits));
        }
        let mut chunk = vec![0_u8; size];
        stream
            .read_exact(&mut chunk)
            .await
            .map_err(|error| io_error("read the body", &error))?;
        *remaining -= size;
        body.extend_from_slice(&chunk);
        let ending = read_line(stream, limits, remaining).await?;
        if !ending.is_empty() {
            return Err(AerieError::Protocol(
                "the server sent a chunk that does not end with a line break".to_owned(),
            ));
        }
    }
}

async fn read_until_close(
    stream: &mut Box<dyn IoStream>,
    limits: &Limits,
    remaining: &mut usize,
) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        let read = stream
            .read(&mut buffer)
            .await
            .map_err(|error| io_error("read the body", &error))?;
        if read == 0 {
            return Ok(body);
        }
        if read > *remaining {
            return Err(over_cap(limits));
        }
        *remaining -= read;
        body.extend_from_slice(&buffer[..read]);
    }
}

fn over_cap(limits: &Limits) -> AerieError {
    AerieError::Protocol(format!(
        "the response is larger than the cap of {} bytes",
        limits.max_response_bytes
    ))
}

fn io_error(step: &str, error: &std::io::Error) -> AerieError {
    AerieError::Storage(format!("{step}: {error}"))
}

fn timeout_error(step: &str, limits: &Limits) -> AerieError {
    AerieError::Storage(format!(
        "the server did not answer within {:?} while trying to {step}",
        limits.command_timeout
    ))
}

fn shorten(text: &str) -> String {
    const MAX: usize = 200;
    if text.len() <= MAX {
        return text.to_owned();
    }
    let mut end = MAX;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_ca_certificate_is_added_to_the_roots() {
        let cert = rcgen::generate_simple_self_signed(vec!["hub.example.lan".to_owned()])
            .expect("generate a certificate");
        let pem = cert.cert.pem();
        client_config(pem.as_bytes(), &[]).expect("a PEM certificate is a valid private root");
    }

    #[test]
    fn an_empty_or_broken_private_ca_is_refused() {
        client_config(&[], &[]).expect("no extra roots keeps the public roots");
        assert!(client_config(b"not a certificate", &[]).is_err());
        assert!(
            client_config(
                b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
                &[]
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn a_private_certificate_serves_one_tls_exchange() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_rustls::TlsAcceptor;
        use tokio_rustls::rustls::ServerConfig;
        use tokio_rustls::rustls::pki_types::PrivatePkcs8KeyDer;

        let generated = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])
            .expect("generate a certificate");
        let cert_der = generated.cert.der().clone();
        let key_der = PrivatePkcs8KeyDer::from(generated.key_pair.serialize_der());
        let config = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert_der], key_der.into())
            .expect("a server configuration");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind a loopback listener");
        let address = listener.local_addr().expect("listener address");
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("accept");
            let acceptor = TlsAcceptor::from(Arc::new(config));
            let mut stream = acceptor.accept(tcp).await.expect("TLS accept");
            let mut buffer = [0_u8; 1024];
            let _ = stream.read(&mut buffer).await;
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .expect("write response");
            let _ = stream.shutdown().await;
        });
        let target = Target {
            host: "localhost".to_owned(),
            port: address.port(),
            tls: true,
        };
        let request = get_request(&target, "/healthz", &[]).expect("build request");
        let pem = generated.cert.pem();
        let answer = exchange_with_roots(&target, &Limits::default(), &request, pem.as_bytes())
            .await
            .expect("the private certificate is trusted");
        assert_eq!(answer.status, 200);
        assert_eq!(answer.body, b"ok");
        server.await.expect("server task");
    }

    #[tokio::test]
    async fn direct_hub_requires_the_client_identity_on_models_and_chat() {
        use rcgen::{BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, KeyPair};
        use tokio_rustls::TlsAcceptor;
        let server = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let mut ca = CertificateParams::default();
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let authority = KeyPair::generate().unwrap();
        let issuer = ca.self_signed(&authority).unwrap();
        let mut params = CertificateParams::new(vec!["phone.local".into()]).unwrap();
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        let phone = KeyPair::generate().unwrap();
        let leaf = params.signed_by(&phone, &issuer, &authority).unwrap();
        let identity = format!("{}{}", leaf.pem(), phone.serialize_pem());
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, pem: String| {
            let path = dir.path().join(name);
            std::fs::write(&path, pem).unwrap();
            path
        };
        let cfg = crate::tls::Config {
            cert: write("hub.crt", server.cert.pem()),
            key: write("hub.key", server.key_pair.serialize_pem()),
            client_ca: write("ca.crt", issuer.pem()),
        };
        let acceptor = TlsAcceptor::from(Arc::new(crate::tls::load(&cfg).unwrap()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = Target {
            host: "localhost".into(),
            port: listener.local_addr().unwrap().port(),
            tls: true,
        };
        let task = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            assert!(acceptor.accept(tcp).await.is_err());
            for start in ["GET /v1/models ", "POST /v1/chat/completions "] {
                let (tcp, _) = listener.accept().await.unwrap();
                let mut tls = acceptor.accept(tcp).await.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(tls.read_u8().await.unwrap());
                    assert!(head.len() < 4096);
                }
                assert!(head.starts_with(start.as_bytes()));
                tls.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                )
                .await
                .unwrap();
                let _ = tls.shutdown().await;
            }
        });
        let roots = server.cert.pem();
        let limits = Limits::default();
        let models = get_request(&target, "/v1/models", &[]).unwrap();
        assert!(
            exchange_with_roots(&target, &limits, &models, roots.as_bytes())
                .await
                .is_err()
        );
        let chat = post_request(
            &target,
            "/v1/chat/completions",
            &[],
            "application/json",
            b"{}",
        )
        .unwrap();
        for req in [&models, &chat] {
            assert_eq!(
                exchange_with_identity(
                    &target,
                    &limits,
                    req,
                    roots.as_bytes(),
                    identity.as_bytes()
                )
                .await
                .unwrap()
                .status,
                200
            );
        }
        task.await.unwrap();
        assert!(client_config(&[], leaf.pem().as_bytes()).is_err());
        assert!(
            client_config(
                &[],
                format!("{}{}", leaf.pem(), authority.serialize_pem()).as_bytes()
            )
            .is_err()
        );
    }
}
