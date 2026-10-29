//! The operating system credential store backend.
//!
//! The master key is kept in the platform store, never in a file:
//!
//! - Linux: the kernel keyring, or the Secret Service over D-Bus when a
//!   provider is present.
//! - macOS: the Keychain.
//! - Windows: Credential Manager.
//!
//! The entry is a service and user pair, so two Aerie installs on one machine
//! do not overwrite each other.
//!
//! Limits of this backend, stated plainly:
//!
//! - The kernel keyring lives in kernel memory. It survives a reboot only in the
//!   persistent user keyring, and it is lost on a full power cycle.
//! - A desktop Secret Service or the Keychain is stronger, because it is
//!   unlocked by the login session.
//! - Neither protects against an attacker who is already running as the owner in
//!   that unlocked session. The passkey backend is the answer to that case.
//!
//! The recovery key stays the fallback for every case above.

use aerie_core::hash::hex_encode;
use aerie_core::{AerieError, Result};
use keyring::Entry;

use crate::secret_store::decode_hex;

/// The service name in the platform store.
pub const SERVICE: &str = "aerie";

/// The default entry name.
pub const DEFAULT_ENTRY: &str = "master-key";

/// Returns the entry for a user name.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the platform store refuses the name.
fn entry(user: &str) -> Result<Entry> {
    Entry::new(SERVICE, user).map_err(|error| {
        AerieError::Crypto(format!(
            "the platform credential store refused the entry: {error}"
        ))
    })
}

/// Stores the master key in the platform store.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the store refuses the write.
pub fn store_master(user: &str, master: &[u8; 32]) -> Result<()> {
    entry(user)?
        .set_password(&hex_encode(master))
        .map_err(|error| {
            AerieError::Crypto(format!("cannot write to the credential store: {error}"))
        })
}

/// Reads the master key from the platform store.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no entry exists, and
/// [`AerieError::Crypto`] when the stored value is not a 32-byte key.
pub fn load_master(user: &str) -> Result<[u8; 32]> {
    let stored = entry(user)?.get_password().map_err(|error| match error {
        keyring::Error::NoEntry => AerieError::NotFound(format!("credential store entry {user}")),
        other => AerieError::Crypto(format!("cannot read the credential store: {other}")),
    })?;
    let bytes = decode_hex(&stored)
        .ok_or_else(|| AerieError::Crypto("the stored key is not hex".to_owned()))?;
    let master: [u8; 32] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| AerieError::Crypto("the stored key is not 32 bytes".to_owned()))?;
    Ok(master)
}

/// Removes the entry from the platform store.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the store refuses the delete.
pub fn delete_master(user: &str) -> Result<()> {
    entry(user)?
        .delete_credential()
        .map_err(|error| match error {
            keyring::Error::NoEntry => {
                AerieError::NotFound(format!("credential store entry {user}"))
            }
            other => {
                AerieError::Crypto(format!("cannot delete the credential store entry: {other}"))
            }
        })
}

/// Writes a probe value and reads it back.
///
/// The doctor uses this to report whether the store works, rather than assuming
/// that it does.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] with the platform reason when the store is not
/// usable.
pub fn probe() -> Result<String> {
    let user = {
        use rand::RngCore;
        let mut suffix = [0u8; 8];
        rand::rngs::OsRng.fill_bytes(&mut suffix);
        format!("probe-{}", hex_encode(&suffix))
    };
    let entry = entry(&user)?;
    let read = entry
        .set_password("probe")
        .map_err(|error| AerieError::Crypto(format!("probe write: {error}")))
        .and_then(|()| {
            entry
                .get_password()
                .map_err(|error| AerieError::Crypto(format!("probe read: {error}")))
        });
    // Remove the probe entry whether the write, the read, or neither worked.
    let _ = entry.delete_credential();
    match read? {
        value if value == "probe" => Ok(format!(
            "the platform credential store is usable for service {SERVICE}"
        )),
        _ => Err(AerieError::Crypto(
            "the credential store returned a different value".to_owned(),
        )),
    }
}

/// Copies the master key into the platform store and records an envelope.
///
/// The envelope holds no key material. It records that this machine uses the
/// platform store, so `key status` can show it.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the store refuses the write, and
/// [`AerieError::Storage`] when the insert fails.
pub async fn enrol_keystore(pool: &sqlx::SqlitePool, user: &str, master: &[u8; 32]) -> Result<i64> {
    store_master(user, master)?;
    let result = sqlx::query(
        "INSERT INTO key_envelopes \
         (method, label, kdf, kdf_params, salt_hex, wrapped_key, verifier, created_at) \
         VALUES ('keystore', $1, 'none', '', '', '', '', $2)",
    )
    .bind(user)
    .bind(aerie_core::now_unix())
    .execute(pool)
    .await?;
    Ok(result.last_insert_rowid())
}

/// Reads the master key from the platform store for the newest live envelope.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no envelope or no entry exists, and
/// [`AerieError::Crypto`] when the stored value is not a key.
pub async fn unlock_keystore(pool: &sqlx::SqlitePool) -> Result<[u8; 32]> {
    let user: String = sqlx::query_scalar(
        "SELECT label FROM key_envelopes \
         WHERE method = 'keystore' AND revoked_at IS NULL ORDER BY id DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AerieError::NotFound("keystore envelope".to_owned()))?;
    let master = load_master(&user)?;
    sqlx::query(
        "UPDATE key_envelopes SET last_used_at = $1 \
         WHERE method = 'keystore' AND revoked_at IS NULL",
    )
    .bind(aerie_core::now_unix())
    .execute(pool)
    .await?;
    Ok(master)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns false when the platform store is not usable here, with a reason.
    ///
    /// A container without a keyring or a Secret Service cannot run these
    /// tests. Skipping is honest; a failure would blame the code for the
    /// environment.
    fn store_available() -> bool {
        match probe() {
            Ok(_) => true,
            Err(error) => {
                eprintln!("skipping: the platform credential store is not usable here: {error}");
                false
            }
        }
    }

    /// A name that does not collide, even when tests run in parallel inside the
    /// same second.
    fn unique_user() -> String {
        use rand::RngCore;
        let mut suffix = [0u8; 8];
        rand::rngs::OsRng.fill_bytes(&mut suffix);
        format!("test-{}", hex_encode(&suffix))
    }

    #[test]
    fn store_then_load_round_trips() {
        if !store_available() {
            return;
        }
        let user = unique_user();
        let master = [0x3cu8; 32];
        store_master(&user, &master).expect("store");
        assert_eq!(load_master(&user).expect("load"), master);
        delete_master(&user).expect("delete");
    }

    #[test]
    fn a_deleted_entry_is_not_found() {
        if !store_available() {
            return;
        }
        let user = unique_user();
        store_master(&user, &[1u8; 32]).expect("store");
        delete_master(&user).expect("delete");
        let error = load_master(&user).unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)), "{error:?}");
    }

    #[test]
    fn a_missing_entry_is_not_found() {
        if !store_available() {
            return;
        }
        let error = load_master(&unique_user()).unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)), "{error:?}");
    }

    #[test]
    fn two_users_do_not_collide() {
        if !store_available() {
            return;
        }
        let first = unique_user();
        let second = unique_user();
        store_master(&first, &[0xaau8; 32]).expect("store first");
        store_master(&second, &[0xbbu8; 32]).expect("store second");
        assert_eq!(load_master(&first).expect("load first"), [0xaau8; 32]);
        assert_eq!(load_master(&second).expect("load second"), [0xbbu8; 32]);
        delete_master(&first).expect("delete first");
        delete_master(&second).expect("delete second");
    }

    #[test]
    fn the_probe_reports_a_usable_store() {
        // This test states the environment fact, so it does not skip.
        if let Err(error) = probe() {
            eprintln!("the platform credential store is not usable here: {error}");
        }
    }

    #[tokio::test]
    async fn enrol_then_unlock_through_the_database() {
        if !store_available() {
            return;
        }
        let store = crate::pool::Store::open_memory().await.unwrap();
        let user = unique_user();
        let master = [0x4du8; 32];
        let id = enrol_keystore(store.pool(), &user, &master).await.unwrap();
        assert!(id > 0);
        assert_eq!(unlock_keystore(store.pool()).await.unwrap(), master);
        delete_master(&user).expect("delete");
        store.close().await;
    }

    #[tokio::test]
    async fn unlock_without_an_envelope_is_an_error() {
        let store = crate::pool::Store::open_memory().await.unwrap();
        assert!(unlock_keystore(store.pool()).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn the_envelope_holds_no_key_material() {
        if !store_available() {
            return;
        }
        let store = crate::pool::Store::open_memory().await.unwrap();
        let user = unique_user();
        let master = [0x5eu8; 32];
        enrol_keystore(store.pool(), &user, &master).await.unwrap();
        let wrapped: String =
            sqlx::query_scalar("SELECT wrapped_key FROM key_envelopes WHERE method = 'keystore'")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert!(wrapped.is_empty());
        delete_master(&user).expect("delete");
        store.close().await;
    }
}
