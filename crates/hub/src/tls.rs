//! TLS for the agent listener.
//!
//! The hub requires a client certificate that the operator's certificate
//! authority signed. A connection that cannot present one fails the handshake,
//! so the credential in the upgrade request is never the only check.
//!
//! TLS 1.3 is the minimum version. There is no plaintext fallback: a caller
//! that asks for TLS gets TLS or an error.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aerie_core::{AerieError, Result};
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::server::WebPkiClientVerifier;
use tokio_rustls::rustls::{RootCertStore, ServerConfig};

/// The PEM files that the operator supplies.
#[derive(Debug, Clone)]
pub struct Config {
    /// The certificate chain for the listener, in PEM form.
    pub cert: PathBuf,
    /// The private key for the listener certificate, in PEM form.
    pub key: PathBuf,
    /// The certificate authority that signs the agent certificates, in PEM form.
    pub client_ca: PathBuf,
}

/// Loads the PEM files and builds the server configuration.
///
/// The configuration requires a client certificate that `client_ca` signed.
/// TLS 1.3 is the minimum version.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when a file is missing or a PEM item does not
/// parse. The message names the file that failed.
pub fn load(config: &Config) -> Result<ServerConfig> {
    let certs = read_certs(&config.cert)?;
    let key = read_key(&config.key)?;

    let mut roots = RootCertStore::empty();
    for cert in read_certs(&config.client_ca)? {
        roots.add(cert).map_err(|e| {
            AerieError::Config(format!("cannot parse {}: {e}", config.client_ca.display()))
        })?;
    }
    let verifier = WebPkiClientVerifier::builder(Arc::new(roots))
        .build()
        .map_err(|e| {
            AerieError::Config(format!("cannot use {}: {e}", config.client_ca.display()))
        })?;

    let server =
        ServerConfig::builder_with_protocol_versions(&[&tokio_rustls::rustls::version::TLS13])
            .with_client_cert_verifier(verifier)
            .with_single_cert(certs, key)
            .map_err(|e| {
                AerieError::Config(format!("cannot use {}: {e}", config.cert.display()))
            })?;
    Ok(server)
}

fn open(path: &Path) -> Result<BufReader<File>> {
    let file = File::open(path)
        .map_err(|e| AerieError::Config(format!("cannot read {}: {e}", path.display())))?;
    Ok(BufReader::new(file))
}

fn read_certs(path: &Path) -> Result<Vec<CertificateDer<'static>>> {
    let mut reader = open(path)?;
    let certs = rustls_pemfile::certs(&mut reader)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| AerieError::Config(format!("cannot parse {}: {e}", path.display())))?;
    if certs.is_empty() {
        return Err(AerieError::Config(format!(
            "cannot parse {}: no certificate",
            path.display()
        )));
    }
    Ok(certs)
}

fn read_key(path: &Path) -> Result<PrivateKeyDer<'static>> {
    let mut reader = open(path)?;
    rustls_pemfile::private_key(&mut reader)
        .map_err(|e| AerieError::Config(format!("cannot parse {}: {e}", path.display())))?
        .ok_or_else(|| {
            AerieError::Config(format!("cannot parse {}: no private key", path.display()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with(dir: &Path, cert: &str, key: &str, client_ca: &str) -> Config {
        Config {
            cert: dir.join(cert),
            key: dir.join(key),
            client_ca: dir.join(client_ca),
        }
    }

    #[test]
    fn a_missing_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_with(dir.path(), "missing.pem", "key.pem", "ca.pem");

        let error = load(&config).unwrap_err();

        assert_eq!(error.code(), "config");
        assert!(error.to_string().contains("missing.pem"));
    }

    #[test]
    fn a_truncated_pem_body_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_with(dir.path(), "cert.pem", "key.pem", "ca.pem");
        std::fs::write(&config.cert, "-----BEGIN CERTIFICATE-----\nMIIB\n").unwrap();

        let error = load(&config).unwrap_err();

        assert_eq!(error.code(), "config");
        assert!(error.to_string().contains("cert.pem"));
    }
}
