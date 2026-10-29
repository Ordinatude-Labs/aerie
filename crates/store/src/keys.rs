//! Envelope encryption for sealed data.
//!
//! A row is sealed with a data key. The data key is sealed with the master key
//! and stored in `key_versions`. A rotation adds a version, and a row keeps the
//! version that sealed it, so old rows stay readable.
//!
//! The sealed forms:
//!
//! - a row: `v1:<class>:<version>:<hex>`, sealed with the data key;
//! - a data key: `v1:<hex>`, sealed with the master key.
//!
//! A revoked version is refused. A version that is not found is an error, never
//! a fallback, because a fallback would open the wrong key.

use aerie_core::hash::hex_encode;
use aerie_core::{AerieError, Result, SecretValue, now_unix};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::RngCore;
use sqlx::{Row, SqlitePool};

use crate::secret_store::SecretStore;

/// The class of data that a data key protects.
///
/// A class boundary limits the blast radius: a leaked capture key does not open
/// a provider key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyClass {
    /// Provider API keys.
    Provider,
    /// Secret broker values.
    Secret,
    /// The hub approval signing key.
    Signing,
    /// Screenshots and media.
    Capture,
    /// Evidence artifacts.
    Artifact,
}

impl KeyClass {
    /// Every class, in table order.
    pub const ALL: [Self; 5] = [
        Self::Provider,
        Self::Secret,
        Self::Signing,
        Self::Capture,
        Self::Artifact,
    ];

    /// Returns the stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Secret => "secret",
            Self::Signing => "signing",
            Self::Capture => "capture",
            Self::Artifact => "artifact",
        }
    }

    /// Parses a stored name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for an unknown name.
    pub fn parse(text: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|class| class.as_str() == text)
            .ok_or_else(|| AerieError::Invalid(format!("unknown key class: {text}")))
    }
}

/// The state of a key version.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyState {
    /// New rows use this version.
    Active,
    /// Old rows may still use this version.
    Retired,
    /// No row may use this version.
    Revoked,
}

impl KeyState {
    fn parse(text: &str) -> Result<Self> {
        match text {
            "active" => Ok(Self::Active),
            "retired" => Ok(Self::Retired),
            "revoked" => Ok(Self::Revoked),
            other => Err(AerieError::Storage(format!("unknown key state: {other}"))),
        }
    }
}

/// One data key, resolved from the database.
struct DataKey {
    version: i64,
    key: [u8; 32],
}

/// The sealer for one class of data.
pub struct ClassKeyring<'a> {
    pool: &'a SqlitePool,
    master: &'a SecretStore,
    class: KeyClass,
}

impl<'a> ClassKeyring<'a> {
    /// Creates a keyring for one class.
    #[must_use]
    pub const fn new(pool: &'a SqlitePool, master: &'a SecretStore, class: KeyClass) -> Self {
        Self {
            pool,
            master,
            class,
        }
    }

    /// Ensures an active data key exists and returns its version.
    ///
    /// The first call for a class generates the key. A later call returns the
    /// active version.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Storage`] when the query fails and
    /// [`AerieError::Crypto`] when the wrap fails.
    pub async fn ensure_active(&self) -> Result<i64> {
        if let Some(version) = self.active_version().await? {
            return Ok(version);
        }
        let mut raw = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut raw);
        let wrapped = self.master.seal(&hex_encode(&raw))?;
        let result = sqlx::query(
            "INSERT INTO key_versions (key_class, version, wrapped_key, state, created_at) \
             VALUES ($1, COALESCE((SELECT MAX(version) FROM key_versions WHERE key_class = $2), 0) + 1, $3, 'active', $4)",
        )
        .bind(self.class.as_str())
        .bind(self.class.as_str())
        .bind(wrapped)
        .bind(now_unix())
        .execute(self.pool)
        .await;
        match result {
            Ok(_) => {}
            // A concurrent caller won the race. Use the version it wrote.
            Err(e) if is_unique_violation(&e) => {}
            Err(e) => return Err(e.into()),
        }
        self.active_version()
            .await?
            .ok_or_else(|| AerieError::Storage("no active key version after insert".to_owned()))
    }

    /// Seals a value with the active data key.
    ///
    /// The result names the class and the version, so the opener knows which
    /// key to use.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Crypto`] when encryption fails.
    pub async fn seal(&self, plaintext: &str) -> Result<String> {
        let data_key = self.active_key().await?;
        let cipher = cipher_for(&data_key.key)?;
        let mut nonce_bytes = [0u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut nonce_bytes);
        let ciphertext = cipher
            .encrypt(Nonce::from_slice(&nonce_bytes), plaintext.as_bytes())
            .map_err(|_| AerieError::Crypto("seal failed".to_owned()))?;
        let mut body = Vec::with_capacity(12 + ciphertext.len());
        body.extend_from_slice(&nonce_bytes);
        body.extend_from_slice(&ciphertext);
        Ok(format!(
            "v1:{}:{}:{}",
            self.class.as_str(),
            data_key.version,
            hex_encode(&body)
        ))
    }

    /// Opens a value that names its class and version.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Crypto`] when the form is not `v1<class>:<version>`,
    /// the version is unknown, the version is revoked, or the tag fails.
    pub async fn open(&self, sealed: &str) -> Result<SecretValue> {
        let rest = sealed
            .strip_prefix("v1:")
            .ok_or_else(|| AerieError::Crypto("unknown sealed version".to_owned()))?;
        let mut parts = rest.splitn(3, ':');
        let (Some(class), Some(version), Some(body)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(AerieError::Crypto(
                "sealed value is not v1:<class>:<version>:<data>".to_owned(),
            ));
        };
        if KeyClass::parse(class)? != self.class {
            return Err(AerieError::Crypto(format!(
                "sealed value is for class {class}, not {}",
                self.class.as_str()
            )));
        }
        let version: i64 = version
            .parse()
            .map_err(|_| AerieError::Crypto("sealed version is not a number".to_owned()))?;
        let (state, key) = self.key_at(version).await?;
        if state == KeyState::Revoked {
            return Err(AerieError::Crypto(format!(
                "data key version {version} is revoked"
            )));
        }
        let bytes = decode_hex(body)
            .ok_or_else(|| AerieError::Crypto("sealed value is not valid hex".to_owned()))?;
        if bytes.len() <= 12 {
            return Err(AerieError::Crypto("sealed value is too short".to_owned()));
        }
        let plaintext = cipher_for(&key)?
            .decrypt(Nonce::from_slice(&bytes[..12]), &bytes[12..])
            .map_err(|_| AerieError::Crypto("open failed".to_owned()))?;
        let text = String::from_utf8(plaintext)
            .map_err(|_| AerieError::Crypto("secret is not UTF-8".to_owned()))?;
        Ok(SecretValue::new(text))
    }

    /// Retires the active version and creates a new one.
    ///
    /// Old rows keep the version that sealed them. The caller schedules the
    /// re-seal job.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Storage`] when the update fails.
    pub async fn rotate(&self) -> Result<i64> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE key_versions SET state = 'retired', retired_at = $1 \
             WHERE key_class = $2 AND state = 'active'",
        )
        .bind(now_unix())
        .bind(self.class.as_str())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.ensure_active().await
    }

    /// Revokes one version. A row that points at it is refused.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Storage`] when the update fails.
    pub async fn revoke(&self, version: i64) -> Result<()> {
        sqlx::query(
            "UPDATE key_versions SET state = 'revoked', revoked_at = $1 \
             WHERE key_class = $2 AND version = $3",
        )
        .bind(now_unix())
        .bind(self.class.as_str())
        .bind(version)
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// Returns the versions of this class with their state.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Storage`] when the query fails.
    pub async fn versions(&self) -> Result<Vec<(i64, KeyState)>> {
        let rows = sqlx::query(
            "SELECT version, state FROM key_versions WHERE key_class = $1 ORDER BY version ASC",
        )
        .bind(self.class.as_str())
        .fetch_all(self.pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push((
                row.try_get("version")?,
                KeyState::parse(&row.try_get::<String, _>("state")?)?,
            ));
        }
        Ok(out)
    }

    async fn active_version(&self) -> Result<Option<i64>> {
        let row: Option<i64> = sqlx::query_scalar(
            "SELECT version FROM key_versions WHERE key_class = $1 AND state = 'active' LIMIT 1",
        )
        .bind(self.class.as_str())
        .fetch_optional(self.pool)
        .await?;
        Ok(row)
    }

    async fn active_key(&self) -> Result<DataKey> {
        let version = self.ensure_active().await?;
        let (_, key) = self.key_at(version).await?;
        Ok(DataKey { version, key })
    }

    async fn key_at(&self, version: i64) -> Result<(KeyState, [u8; 32])> {
        let row = sqlx::query(
            "SELECT state, wrapped_key FROM key_versions WHERE key_class = $1 AND version = $2",
        )
        .bind(self.class.as_str())
        .bind(version)
        .fetch_optional(self.pool)
        .await?
        .ok_or_else(|| {
            AerieError::Crypto(format!(
                "no data key version {version} for class {}",
                self.class.as_str()
            ))
        })?;
        let state = KeyState::parse(&row.try_get::<String, _>("state")?)?;
        let wrapped: String = row.try_get("wrapped_key")?;
        let hex_key = self.master.open(&wrapped)?;
        let bytes = decode_hex(hex_key.expose())
            .ok_or_else(|| AerieError::Crypto("wrapped data key is not hex".to_owned()))?;
        let key: [u8; 32] = bytes
            .as_slice()
            .try_into()
            .map_err(|_| AerieError::Crypto("data key is not 32 bytes".to_owned()))?;
        Ok((state, key))
    }
}

fn cipher_for(key: &[u8; 32]) -> Result<Aes256Gcm> {
    Aes256Gcm::new_from_slice(key).map_err(|_| AerieError::Crypto("invalid data key".to_owned()))
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db) if db.message().contains("UNIQUE"))
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let high = (bytes[index] as char).to_digit(16)?;
        let low = (bytes[index + 1] as char).to_digit(16)?;
        out.push(u8::try_from(high * 16 + low).ok()?);
        index += 2;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;
    use crate::secret_store::MasterKey;

    fn master() -> MasterKey {
        MasterKey::from_bytes([3u8; 32])
    }

    #[tokio::test]
    async fn the_first_seal_creates_the_key() {
        let store = Store::open_memory().await.unwrap();
        let master = SecretStore::new(&master()).unwrap();
        let ring = ClassKeyring::new(store.pool(), &master, KeyClass::Provider);
        assert_eq!(ring.ensure_active().await.unwrap(), 1);
        assert_eq!(ring.versions().await.unwrap(), vec![(1, KeyState::Active)]);
        store.close().await;
    }

    #[tokio::test]
    async fn round_trip_is_separated_by_class() {
        let store = Store::open_memory().await.unwrap();
        let master = SecretStore::new(&master()).unwrap();
        let provider = ClassKeyring::new(store.pool(), &master, KeyClass::Provider);
        let secret = ClassKeyring::new(store.pool(), &master, KeyClass::Secret);
        let sealed = provider.seal("sk-live").await.unwrap();
        assert!(sealed.starts_with("v1:provider:1:"));
        assert_eq!(provider.open(&sealed).await.unwrap().expose(), "sk-live");
        // A different class must refuse the value.
        assert!(secret.open(&sealed).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn a_row_sealed_with_an_old_version_still_opens() {
        let store = Store::open_memory().await.unwrap();
        let master = SecretStore::new(&master()).unwrap();
        let ring = ClassKeyring::new(store.pool(), &master, KeyClass::Secret);
        let old = ring.seal("first").await.unwrap();
        let new_version = ring.rotate().await.unwrap();
        assert_eq!(new_version, 2);
        let new = ring.seal("second").await.unwrap();
        assert!(new.starts_with("v1:secret:2:"));
        assert_eq!(ring.open(&old).await.unwrap().expose(), "first");
        assert_eq!(ring.open(&new).await.unwrap().expose(), "second");
        assert_eq!(
            ring.versions().await.unwrap(),
            vec![(1, KeyState::Retired), (2, KeyState::Active)]
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_revoked_key_is_refused() {
        let store = Store::open_memory().await.unwrap();
        let master = SecretStore::new(&master()).unwrap();
        let ring = ClassKeyring::new(store.pool(), &master, KeyClass::Capture);
        let sealed = ring.seal("frame").await.unwrap();
        ring.revoke(1).await.unwrap();
        let error = ring.open(&sealed).await;
        assert!(error.is_err());
        assert_eq!(ring.versions().await.unwrap(), vec![(1, KeyState::Revoked)]);
        store.close().await;
    }

    #[tokio::test]
    async fn a_row_from_another_master_key_does_not_open() {
        let store = Store::open_memory().await.unwrap();
        let first = SecretStore::new(&master()).unwrap();
        let ring = ClassKeyring::new(store.pool(), &first, KeyClass::Signing);
        let sealed = ring.seal("key").await.unwrap();

        let other_master = MasterKey::from_bytes([9u8; 32]);
        let second = SecretStore::new(&other_master).unwrap();
        let other = ClassKeyring::new(store.pool(), &second, KeyClass::Signing);
        assert!(other.open(&sealed).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn tampering_is_detected() {
        let store = Store::open_memory().await.unwrap();
        let master = SecretStore::new(&master()).unwrap();
        let ring = ClassKeyring::new(store.pool(), &master, KeyClass::Artifact);
        let sealed = ring.seal("bundle").await.unwrap();
        let mut bytes = sealed.into_bytes();
        let last = bytes.len() - 1;
        bytes[last] = if bytes[last] == b'0' { b'1' } else { b'0' };
        assert!(ring.open(&String::from_utf8(bytes).unwrap()).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn malformed_values_are_refused() {
        let store = Store::open_memory().await.unwrap();
        let master = SecretStore::new(&master()).unwrap();
        let ring = ClassKeyring::new(store.pool(), &master, KeyClass::Provider);
        for bad in [
            "v2:provider:1:00",
            "v1:provider:1",
            "v1:provider:x:00",
            "v1:nope:1:00",
            "v1:provider:99:00",
        ] {
            assert!(ring.open(bad).await.is_err(), "{bad}");
        }
        store.close().await;
    }

    #[tokio::test]
    async fn key_versions_are_not_deleted() {
        let store = Store::open_memory().await.unwrap();
        let master = SecretStore::new(&master()).unwrap();
        let ring = ClassKeyring::new(store.pool(), &master, KeyClass::Provider);
        ring.ensure_active().await.unwrap();
        assert!(
            sqlx::query("DELETE FROM key_versions")
                .execute(store.pool())
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_row_names_its_class_and_version() {
        let store = Store::open_memory().await.unwrap();
        let master = SecretStore::new(&master()).unwrap();
        let ring = ClassKeyring::new(store.pool(), &master, KeyClass::Artifact);
        let sealed = ring.seal("x").await.unwrap();
        assert_eq!(
            sealed.split(':').take(3).collect::<Vec<_>>(),
            vec!["v1", "artifact", "1"]
        );
        store.close().await;
    }
}
