//! The hub certificate authority and the per-machine certificates.
//!
//! The store keeps PEM text and expiry times. It does not parse or generate a
//! certificate: the hub crate owns `rcgen`. The authority lives in the
//! `settings` table, and each machine certificate lives in `machine_certs`.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{Row, SqlitePool};

/// The settings key of the authority certificate.
const CA_CERT: &str = "pki.ca_cert";

/// The settings key of the authority private key.
const CA_KEY: &str = "pki.ca_key";

/// One machine certificate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachineCert {
    /// The certificate chain, in PEM form.
    pub cert_pem: String,
    /// The expiry, in seconds since the Unix epoch.
    pub not_after: i64,
    /// True when the machine certificate is revoked.
    pub revoked: bool,
}

/// Writes one settings value.
async fn put_setting(conn: &mut sqlx::SqliteConnection, key: &str, value: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, $3) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(key)
    .bind(value)
    .bind(now_unix())
    .execute(conn)
    .await?;
    Ok(())
}

/// Returns one settings value.
async fn get_setting(pool: &SqlitePool, key: &str) -> Result<Option<String>> {
    let row = sqlx::query("SELECT value FROM settings WHERE key = $1")
        .bind(key)
        .fetch_optional(pool)
        .await?;
    match row {
        Some(row) => Ok(Some(row.try_get("value")?)),
        None => Ok(None),
    }
}

/// Saves the authority certificate and key.
///
/// A later call replaces both values. Callers must not change a live authority,
/// because every certificate that it signed stops verifying.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when either value is empty, and
/// [`AerieError::Storage`] when the write fails.
pub async fn save_ca(pool: &SqlitePool, cert_pem: &str, key_pem: &str) -> Result<()> {
    if cert_pem.trim().is_empty() || key_pem.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a certificate authority needs a certificate and a key".to_owned(),
        ));
    }
    let mut tx = pool.begin().await?;
    put_setting(&mut tx, CA_CERT, cert_pem).await?;
    put_setting(&mut tx, CA_KEY, key_pem).await?;
    tx.commit().await?;
    Ok(())
}

/// Returns the authority certificate and key, when one is stored.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn load_ca(pool: &SqlitePool) -> Result<Option<(String, String)>> {
    let cert = get_setting(pool, CA_CERT).await?;
    let key = get_setting(pool, CA_KEY).await?;
    match (cert, key) {
        (Some(cert), Some(key)) => Ok(Some((cert, key))),
        _ => Ok(None),
    }
}

/// Saves the certificate of one machine.
///
/// An existing certificate is replaced, but its revocation flag is kept.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the machine identifier or the
/// certificate is empty, and [`AerieError::Storage`] when the write fails.
pub async fn save_machine_cert(
    pool: &SqlitePool,
    machine_id: &str,
    cert_pem: &str,
    not_after: i64,
) -> Result<()> {
    let machine_id = machine_id.trim();
    if machine_id.is_empty() {
        return Err(AerieError::Invalid(
            "a machine certificate needs a machine identifier".to_owned(),
        ));
    }
    if cert_pem.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a machine certificate needs a certificate".to_owned(),
        ));
    }
    sqlx::query(
        "INSERT INTO machine_certs (machine_id, cert_pem, not_after, revoked) VALUES ($1, $2, $3, 0) \
         ON CONFLICT(machine_id) DO UPDATE SET \
         cert_pem = excluded.cert_pem, not_after = excluded.not_after",
    )
    .bind(machine_id)
    .bind(cert_pem)
    .bind(not_after)
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns the certificate of one machine, when one is stored.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn machine_cert(pool: &SqlitePool, machine_id: &str) -> Result<Option<MachineCert>> {
    let row =
        sqlx::query("SELECT cert_pem, not_after, revoked FROM machine_certs WHERE machine_id = $1")
            .bind(machine_id.trim())
            .fetch_optional(pool)
            .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(MachineCert {
        cert_pem: row.try_get("cert_pem")?,
        not_after: row.try_get("not_after")?,
        revoked: row.try_get::<i64, _>("revoked")? != 0,
    }))
}

/// Marks the certificate of one machine as revoked.
///
/// Returns true when a certificate was found.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn revoke_machine_cert(pool: &SqlitePool, machine_id: &str) -> Result<bool> {
    let result = sqlx::query("UPDATE machine_certs SET revoked = 1 WHERE machine_id = $1")
        .bind(machine_id.trim())
        .execute(pool)
        .await?;
    Ok(result.rows_affected() == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    #[tokio::test]
    async fn a_saved_authority_loads_unchanged() {
        let store = Store::open_memory().await.unwrap();
        save_ca(store.pool(), "cert", "key").await.unwrap();

        let loaded = load_ca(store.pool()).await.unwrap();

        assert_eq!(loaded, Some(("cert".to_owned(), "key".to_owned())));
        store.close().await;
    }

    #[tokio::test]
    async fn an_empty_authority_is_refused() {
        let store = Store::open_memory().await.unwrap();
        assert!(save_ca(store.pool(), "", "key").await.is_err());
        assert!(load_ca(store.pool()).await.unwrap().is_none());
        store.close().await;
    }

    #[tokio::test]
    async fn a_machine_certificate_round_trips_and_revokes() {
        let store = Store::open_memory().await.unwrap();
        save_machine_cert(store.pool(), "m1", "pem", 123)
            .await
            .unwrap();

        let cert = machine_cert(store.pool(), "m1").await.unwrap().unwrap();
        assert_eq!(cert.cert_pem, "pem");
        assert_eq!(cert.not_after, 123);
        assert!(!cert.revoked);

        assert!(revoke_machine_cert(store.pool(), "m1").await.unwrap());
        assert!(
            machine_cert(store.pool(), "m1")
                .await
                .unwrap()
                .unwrap()
                .revoked
        );
        assert!(!revoke_machine_cert(store.pool(), "m2").await.unwrap());
        store.close().await;
    }

    #[tokio::test]
    async fn a_replacement_keeps_the_revocation() {
        let store = Store::open_memory().await.unwrap();
        save_machine_cert(store.pool(), "m1", "old", 1)
            .await
            .unwrap();
        revoke_machine_cert(store.pool(), "m1").await.unwrap();

        save_machine_cert(store.pool(), "m1", "new", 2)
            .await
            .unwrap();

        let cert = machine_cert(store.pool(), "m1").await.unwrap().unwrap();
        assert_eq!(cert.cert_pem, "new");
        assert!(cert.revoked);
        store.close().await;
    }
}
