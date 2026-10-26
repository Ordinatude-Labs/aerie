//! An HTTPS check that verifies the public certificate chain.
//!
//! The installer uses this check after it configures Tailscale serve, so a
//! failed certificate or a wrong name is visible before the operator finishes.
//! The check opens a TLS connection, verifies the chain against the public
//! roots, sends one request, and reads the status line.
//!
//! The request and the status-line parse are separate from the socket, so the
//! tests run without a network.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use aerie_core::{AerieError, Result};
use rustls::pki_types::ServerName;
use rustls::{ClientConnection, RootCertStore, StreamOwned};

/// The time allowed to reach the peer.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// The time allowed to read the response.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// The largest status line that the check accepts.
const MAX_STATUS_LINE: u64 = 8 * 1024;

/// Checks that a host answers HTTPS with a verified certificate.
///
/// The function opens a TCP connection to `host:port`, completes a TLS
/// handshake that verifies the chain against the public roots, sends
/// `GET / HTTP/1.1`, and accepts the peer when the status line starts with
/// `HTTP/1.1`.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the name is invalid, the TCP connection
/// or the TLS handshake fails, or the certificate does not verify. Returns
/// [`AerieError::Protocol`] when the peer sends a truncated or unexpected
/// status line.
pub fn check_blocking(host: &str, port: u16) -> Result<()> {
    let config = client_config()?;
    let server_name = ServerName::try_from(host.to_owned())
        .map_err(|e| AerieError::Config(format!("`{host}` is not a server name: {e}")))?;

    let address = format!("{host}:{port}");
    let tcp = connect(&address)?;
    tcp.set_read_timeout(Some(READ_TIMEOUT))
        .map_err(|e| AerieError::Config(format!("cannot set the read timeout: {e}")))?;
    tcp.set_write_timeout(Some(READ_TIMEOUT))
        .map_err(|e| AerieError::Config(format!("cannot set the write timeout: {e}")))?;

    let connection = ClientConnection::new(Arc::new(config), server_name)
        .map_err(|e| AerieError::Config(format!("cannot start TLS with {host}: {e}")))?;
    let mut stream = StreamOwned::new(connection, tcp);

    let line = read_status_line(&mut stream, host)?;
    check_status_line(&line)
}

/// Connects to the first address that answers, within the connect timeout.
fn connect(address: &str) -> Result<TcpStream> {
    let mut last_error = None;
    for addr in address
        .to_socket_addrs()
        .map_err(|e| AerieError::Config(format!("cannot resolve {address}: {e}")))?
    {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(stream) => return Ok(stream),
            Err(e) => last_error = Some(e),
        }
    }
    let detail = last_error.map_or_else(|| "the name has no address".to_owned(), |e| e.to_string());
    Err(AerieError::Config(format!(
        "cannot connect to {address} over TCP: {detail}"
    )))
}

/// Sends the request and returns the first response line.
///
/// The stream is generic, so a test can supply a fake peer. A TLS handshake
/// happens here on the first write, and a certificate that fails to verify
/// returns an error.
fn read_status_line<S: Read + Write>(stream: &mut S, host: &str) -> Result<String> {
    let request = format!(
        "GET / HTTP/1.1\r\nHost: {host}\r\nUser-Agent: aerie-installer\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|e| AerieError::Config(format!("cannot send the HTTPS request to {host}: {e}")))?;

    let mut reader = BufReader::new(stream).take(MAX_STATUS_LINE);
    let mut line = Vec::new();
    let read = reader.read_until(b'\n', &mut line).map_err(|e| {
        AerieError::Config(format!(
            "cannot read the HTTPS response from {host}; the certificate may not verify: {e}"
        ))
    })?;
    if read == 0 {
        return Err(AerieError::Protocol(format!(
            "{host} closed the connection before the status line"
        )));
    }
    if line.last() != Some(&b'\n') {
        return Err(AerieError::Protocol(format!(
            "{host} sent a truncated status line"
        )));
    }
    String::from_utf8(line)
        .map_err(|_| AerieError::Protocol(format!("{host} sent a status line that is not UTF-8")))
}

/// Returns `Ok` when the status line starts with `HTTP/1.1`.
///
/// The check accepts any status code. Reachability and a verified certificate
/// are the facts that the installer needs; the code is not policy.
///
/// # Errors
///
/// Returns [`AerieError::Protocol`] when the line is not HTTP/1.1.
fn check_status_line(line: &str) -> Result<()> {
    let line = line.trim_end_matches(['\r', '\n']);
    if line.starts_with("HTTP/1.1") {
        return Ok(());
    }
    Err(AerieError::Protocol(format!(
        "unexpected HTTPS status line: {line}"
    )))
}

/// Builds the client configuration with the public roots and the ring provider.
fn client_config() -> Result<rustls::ClientConfig> {
    // rustls needs one process-wide provider. A second install is not an error:
    // it means that another part of the process already installed one.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    Ok(rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A peer that holds a fixed response and records the request.
    struct FakeStream {
        response: Cursor<Vec<u8>>,
        request: Vec<u8>,
    }

    impl FakeStream {
        fn new(response: &[u8]) -> Self {
            Self {
                response: Cursor::new(response.to_vec()),
                request: Vec::new(),
            }
        }
    }

    impl Read for FakeStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.response.read(buf)
        }
    }

    impl Write for FakeStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.request.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn an_http_1_1_line_is_accepted() {
        assert!(check_status_line("HTTP/1.1 200 OK\r\n").is_ok());
        assert!(check_status_line("HTTP/1.1 503 Service Unavailable\r\n").is_ok());
    }

    #[test]
    fn other_versions_and_garbage_are_refused() {
        assert!(check_status_line("HTTP/1.0 200 OK\r\n").is_err());
        assert!(check_status_line("garbage\r\n").is_err());
        assert!(check_status_line("").is_err());
    }

    #[test]
    fn a_complete_response_is_ready() {
        let mut stream = FakeStream::new(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
        let line = read_status_line(&mut stream, "hub.example.ts.net").unwrap();
        assert!(check_status_line(&line).is_ok());
        let request = String::from_utf8(stream.request).unwrap();
        assert!(request.starts_with("GET / HTTP/1.1\r\n"));
        assert!(request.contains("Host: hub.example.ts.net\r\n"));
    }

    #[test]
    fn a_truncated_response_is_refused() {
        let mut stream = FakeStream::new(b"HTTP/1.1 200 OK");
        assert!(read_status_line(&mut stream, "hub.example.ts.net").is_err());
    }

    #[test]
    fn an_empty_response_is_refused() {
        let mut stream = FakeStream::new(b"");
        assert!(read_status_line(&mut stream, "hub.example.ts.net").is_err());
    }
}
