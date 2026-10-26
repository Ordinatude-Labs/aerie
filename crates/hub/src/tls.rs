//! TLS for the agent listener.
//!
//! The hub requires a client certificate that the operator's certificate
//! authority signed. A connection that cannot present one fails the handshake,
//! so the credential in the upgrade request is never the only check.
//!
//! TLS 1.3 is the minimum version. There is no plaintext fallback: a caller
//! that asks for TLS gets TLS or an error.
//!
//! The hub also owns a private certificate authority. It creates the authority
//! on first use, keeps it in the store, and signs one client certificate per
//! machine at enrolment. A renewal gets a longer life than a first issue.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aerie_core::{AerieError, Result};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose,
};
use sqlx::SqlitePool;
use time::{Duration, OffsetDateTime};
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::server::WebPkiClientVerifier;
use tokio_rustls::rustls::{RootCertStore, ServerConfig};

/// The common name of the hub certificate authority.
const CA_NAME: &str = "Aerie Hub CA";

/// The life of a first certificate, in days.
const ISSUE_DAYS: i64 = 30;

/// The life of a renewed certificate, in days.
const RENEW_DAYS: i64 = 90;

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

/// Returns the parameters of the hub certificate authority.
///
/// Creation and issuing both use this function. `rcgen` copies the issuer name
/// and the authority key identifier from these parameters, so a change here
/// stops every certificate that the authority already signed from verifying.
fn ca_params() -> CertificateParams {
    let mut params = CertificateParams::default();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, CA_NAME);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params
}

/// Returns the certificate authority, and creates it when the store has none.
///
/// A store has exactly one authority. The machine count does not change it:
/// machines come and go, and the trust anchor stays the same. A caller that
/// loses the race to create one uses the stored authority, not its own.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when a key cannot be generated or a
/// certificate cannot be signed, and [`AerieError::Storage`] when the store
/// fails.
pub async fn ensure_ca(pool: &SqlitePool) -> Result<(String, String)> {
    if let Some(ca) = aerie_store::pki::load_ca(pool).await? {
        return Ok(ca);
    }
    let key = KeyPair::generate().map_err(crypto)?;
    let certificate = ca_params().self_signed(&key).map_err(crypto)?;
    aerie_store::pki::save_ca(pool, &certificate.pem(), &key.serialize_pem()).await?;
    // Read the store after the write, so a concurrent first use converges on
    // one authority.
    aerie_store::pki::load_ca(pool)
        .await?
        .ok_or_else(|| AerieError::Internal("the certificate authority was not saved".to_owned()))
}

/// Issues a client certificate for one machine, valid for 30 days.
///
/// The certificate carries `san` as its only subject alternative name and is
/// signed by the hub authority. It replaces an earlier certificate of the same
/// machine.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the machine identifier is empty,
/// [`AerieError::Crypto`] when the certificate cannot be signed, and
/// [`AerieError::Storage`] when the store fails.
pub async fn issue(pool: &SqlitePool, machine_id: &str, san: &str) -> Result<(String, String)> {
    let (cert_pem, key_pem, not_after) = sign(pool, san, ISSUE_DAYS).await?;
    aerie_store::pki::save_machine_cert(pool, machine_id, &cert_pem, not_after).await?;
    Ok((cert_pem, key_pem))
}

/// Issues a renewed client certificate for one machine, valid for 90 days.
///
/// A machine needs an existing certificate, and that certificate must not be
/// revoked. Returns the certificate, the key, and the expiry in Unix seconds.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the machine has no certificate,
/// [`AerieError::PolicyDenied`] when the certificate is revoked,
/// [`AerieError::Crypto`] when the certificate cannot be signed, and
/// [`AerieError::Storage`] when the store fails.
pub async fn renew(
    pool: &SqlitePool,
    machine_id: &str,
    san: &str,
) -> Result<(String, String, i64)> {
    let Some(existing) = aerie_store::pki::machine_cert(pool, machine_id).await? else {
        return Err(AerieError::NotFound(format!(
            "machine {machine_id} has no certificate; enrol it first"
        )));
    };
    if existing.revoked {
        return Err(AerieError::PolicyDenied(format!(
            "the certificate of machine {machine_id} is revoked"
        )));
    }
    let (cert_pem, key_pem, not_after) = sign(pool, san, RENEW_DAYS).await?;
    aerie_store::pki::save_machine_cert(pool, machine_id, &cert_pem, not_after).await?;
    Ok((cert_pem, key_pem, not_after))
}

/// Signs one client certificate and returns the pair and its expiry.
async fn sign(pool: &SqlitePool, san: &str, days: i64) -> Result<(String, String, i64)> {
    let (_, ca_key_pem) = ensure_ca(pool).await?;
    let ca_key = KeyPair::from_pem(&ca_key_pem).map_err(crypto)?;
    let issuer = ca_params().self_signed(&ca_key).map_err(crypto)?;

    let mut params = CertificateParams::new(vec![san.to_owned()]).map_err(crypto)?;
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, san);
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    let now = OffsetDateTime::now_utc();
    params.not_before = now;
    params.not_after = now + Duration::days(days);

    let not_after = params.not_after.unix_timestamp();
    let key = KeyPair::generate().map_err(crypto)?;
    let certificate = params.signed_by(&key, &issuer, &ca_key).map_err(crypto)?;
    Ok((certificate.pem(), key.serialize_pem(), not_after))
}

/// Builds a crypto error.
fn crypto(error: rcgen::Error) -> AerieError {
    AerieError::Crypto(format!("certificate authority: {error}"))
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

    fn parse(pem: &str) -> Vec<CertificateDer<'static>> {
        rustls_pemfile::certs(&mut pem.as_bytes())
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap()
    }

    #[tokio::test]
    async fn a_ca_is_created_once_and_loads_the_same_value_twice() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let first = ensure_ca(store.pool()).await.unwrap();
        let second = ensure_ca(store.pool()).await.unwrap();

        assert_eq!(first, second);
        assert_eq!(parse(&first.0).len(), 1);
        assert!(first.1.contains("PRIVATE KEY"));
        store.close().await;
    }

    #[tokio::test]
    async fn an_issued_certificate_parses_and_is_not_the_ca() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let (ca, _) = ensure_ca(store.pool()).await.unwrap();

        let (cert, key) = issue(store.pool(), "m1", "agent.example").await.unwrap();

        let ca = parse(&ca);
        let cert = parse(&cert);
        assert_eq!(cert.len(), 1);
        assert_ne!(cert[0], ca[0]);
        assert!(key.contains("PRIVATE KEY"));
        store.close().await;
    }

    #[tokio::test]
    async fn a_renewal_lives_longer_than_a_first_issue() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        issue(store.pool(), "m1", "agent.example").await.unwrap();
        let issued = aerie_store::pki::machine_cert(store.pool(), "m1")
            .await
            .unwrap()
            .unwrap();

        renew(store.pool(), "m1", "agent.example").await.unwrap();

        let renewed = aerie_store::pki::machine_cert(store.pool(), "m1")
            .await
            .unwrap()
            .unwrap();
        assert!(renewed.not_after > issued.not_after);
        store.close().await;
    }

    #[tokio::test]
    async fn a_revoked_machine_cannot_renew() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        issue(store.pool(), "m1", "agent.example").await.unwrap();
        aerie_store::pki::revoke_machine_cert(store.pool(), "m1")
            .await
            .unwrap();

        let error = renew(store.pool(), "m1", "agent.example")
            .await
            .unwrap_err();

        assert_eq!(error.code(), "policy_denied");
        store.close().await;
    }

    #[tokio::test]
    async fn a_machine_without_a_certificate_cannot_renew() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let error = renew(store.pool(), "m1", "agent.example")
            .await
            .unwrap_err();
        assert_eq!(error.code(), "not_found");
        store.close().await;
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
