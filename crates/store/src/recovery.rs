//! The offline recovery key.
//!
//! The master key is a single point of loss. The recovery key is the way back:
//! it is printed once at setup, kept off the machine, and it wraps a second copy
//! of the master key.
//!
//! Format:
//!
//! - 52 characters of Crockford base32 hold the 256-bit secret;
//! - 4 more characters hold a 20-bit checksum, so a typo is caught before the
//!   key derivation runs;
//! - the 56 characters are shown in 14 groups of 4, separated by dashes.
//!
//! The wrapping key comes from Argon2id over the secret, with a stored salt and
//! stored parameters. Argon2id is slow on purpose: an attacker who steals the
//! database still has to pay for each guess.

use aerie_core::hash::{hex_encode, sha256_hex};
use aerie_core::{AerieError, Result, now_unix};
use argon2::{Algorithm, Argon2, Params, Version};
use rand::RngCore;
use sqlx::{Row, SqlitePool};

use crate::secret_store::{decode_hex, open_with_key, seal_with_key};

/// The Crockford base32 alphabet. It omits I, L, O, and U.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// The number of secret characters.
const SECRET_CHARS: usize = 52;

/// The number of checksum characters.
const CHECKSUM_CHARS: usize = 4;

/// The default Argon2id parameters, as stored text.
pub const DEFAULT_KDF_PARAMS: &str = "m=65536,t=3,p=1";

/// A generated recovery key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryKey {
    /// The display form, in groups of four.
    pub display: String,
    /// The 32 raw bytes.
    pub bytes: [u8; 32],
}

impl RecoveryKey {
    /// Generates a new recovery key.
    #[must_use]
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        Self {
            display: format_key(&bytes),
            bytes,
        }
    }

    /// Parses a recovery key from typed text.
    ///
    /// Case, dashes, and spaces are ignored. The letters I, L, and O are read as
    /// 1 and 0, which is the Crockford rule.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the length is wrong, a character is
    /// not in the alphabet, or the checksum does not match.
    pub fn parse(text: &str) -> Result<[u8; 32]> {
        let cleaned: String = text
            .chars()
            .filter(|c| !matches!(c, '-' | ' ' | '\t' | '\n' | '\r'))
            .map(|c| {
                let upper = c.to_ascii_uppercase();
                match upper {
                    'I' | 'L' => '1',
                    'O' => '0',
                    other => other,
                }
            })
            .collect();
        if cleaned.chars().count() != SECRET_CHARS + CHECKSUM_CHARS {
            return Err(AerieError::Invalid(format!(
                "the recovery key must hold {} characters, found {}",
                SECRET_CHARS + CHECKSUM_CHARS,
                cleaned.chars().count()
            )));
        }
        let values = decode_base32(&cleaned)?;
        let (secret, checksum) = values.split_at(SECRET_CHARS);
        let bytes: [u8; 32] = pack_bits(secret, 32)?
            .as_slice()
            .try_into()
            .map_err(|_| AerieError::Invalid("the recovery key is too short".to_owned()))?;
        let expected = checksum_for(&bytes);
        if checksum != expected.as_slice() {
            return Err(AerieError::Invalid(
                "the recovery key checksum does not match; check for a typo".to_owned(),
            ));
        }
        Ok(bytes)
    }
}

/// Derives the wrapping key from the recovery bytes.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the parameters are invalid or the hash
/// fails.
pub fn derive_kek(bytes: &[u8; 32], salt: &[u8], params_text: &str) -> Result<[u8; 32]> {
    let params = parse_params(params_text)?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut kek = [0u8; 32];
    argon
        .hash_password_into(bytes, salt, &mut kek)
        .map_err(|e| AerieError::Crypto(format!("recovery key derivation failed: {e}")))?;
    Ok(kek)
}

/// Stores the recovery envelope for a master key.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the wrap fails and
/// [`AerieError::Storage`] when the insert fails.
pub async fn enrol_recovery(
    pool: &SqlitePool,
    master: &[u8; 32],
    key: &RecoveryKey,
) -> Result<i64> {
    let mut salt = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut salt);
    let kek = derive_kek(&key.bytes, &salt, DEFAULT_KDF_PARAMS)?;
    let wrapped = seal_with_key(&kek, master)?;
    let verifier = kek_verifier(&salt, &kek);
    let result = sqlx::query(
        "INSERT INTO key_envelopes \
         (method, label, kdf, kdf_params, salt_hex, wrapped_key, verifier, created_at) \
         VALUES ('recovery', 'offline recovery key', 'argon2id', $1, $2, $3, $4, $5)",
    )
    .bind(DEFAULT_KDF_PARAMS)
    .bind(hex_encode(&salt))
    .bind(wrapped)
    .bind(verifier)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(result.last_insert_rowid())
}

/// Returns true when a recovery envelope exists.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn has_recovery(pool: &SqlitePool) -> Result<bool> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM key_envelopes WHERE method = 'recovery' AND revoked_at IS NULL",
    )
    .fetch_one(pool)
    .await?;
    Ok(count > 0)
}

/// Opens the master key with a recovery key.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no recovery envelope exists,
/// [`AerieError::Crypto`] when the key does not match, and
/// [`AerieError::Storage`] when the query fails.
pub async fn recover_master(pool: &SqlitePool, text: &str) -> Result<[u8; 32]> {
    let bytes = RecoveryKey::parse(text)?;
    let row = sqlx::query(
        "SELECT kdf_params, salt_hex, wrapped_key, verifier FROM key_envelopes \
         WHERE method = 'recovery' AND revoked_at IS NULL ORDER BY id DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AerieError::NotFound("recovery envelope".to_owned()))?;
    let salt = decode_hex(&row.try_get::<String, _>("salt_hex")?)
        .ok_or_else(|| AerieError::Invalid("recovery salt is not hex".to_owned()))?;
    let params: String = row.try_get("kdf_params")?;
    let kek = derive_kek(&bytes, &salt, &params)?;
    if kek_verifier(&salt, &kek) != row.try_get::<String, _>("verifier")? {
        return Err(AerieError::Crypto(
            "the recovery key does not match this install".to_owned(),
        ));
    }
    let plain = open_with_key(&kek, &row.try_get::<String, _>("wrapped_key")?)?;
    let master: [u8; 32] = plain
        .as_slice()
        .try_into()
        .map_err(|_| AerieError::Crypto("the master key is not 32 bytes".to_owned()))?;
    sqlx::query(
        "UPDATE key_envelopes SET last_used_at = $1 WHERE method = 'recovery' AND revoked_at IS NULL",
    )
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(master)
}

/// Returns the verifier for a recovery KEK.
#[must_use]
pub fn kek_verifier(salt: &[u8], kek: &[u8; 32]) -> String {
    let mut material = Vec::with_capacity(salt.len() + 32);
    material.extend_from_slice(salt);
    material.extend_from_slice(kek);
    sha256_hex(&material)
}

fn format_key(bytes: &[u8; 32]) -> String {
    let secret = encode_base32(&pack_bytes(bytes));
    let checksum = checksum_for(bytes);
    let mut all = secret;
    all.extend(
        checksum
            .iter()
            .map(|value| char::from(ALPHABET[usize::from(*value)])),
    );
    all.chars()
        .collect::<Vec<char>>()
        .chunks(4)
        .map(|chunk| chunk.iter().collect::<String>())
        .collect::<Vec<String>>()
        .join("-")
}

fn checksum_for(bytes: &[u8; 32]) -> Vec<u8> {
    // The first 20 bits of SHA-256 over the secret.
    let digest = aerie_core::hash::sha256(bytes);
    let value =
        (u32::from(digest[0]) << 12) | (u32::from(digest[1]) << 4) | (u32::from(digest[2]) >> 4);
    vec![
        u8::try_from((value >> 15) & 0x1f).unwrap_or(0),
        u8::try_from((value >> 10) & 0x1f).unwrap_or(0),
        u8::try_from((value >> 5) & 0x1f).unwrap_or(0),
        u8::try_from(value & 0x1f).unwrap_or(0),
    ]
}

/// Packs bytes into 5-bit values, most significant bit first.
fn pack_bytes(bytes: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(SECRET_CHARS);
    let mut buffer: u64 = 0;
    let mut bits = 0u32;
    for byte in bytes {
        buffer = (buffer << 8) | u64::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(u8::try_from((buffer >> bits) & 0x1f).unwrap_or(0));
        }
    }
    if bits > 0 {
        out.push(u8::try_from((buffer << (5 - bits)) & 0x1f).unwrap_or(0));
    }
    out
}

fn pack_bits(values: &[u8], byte_len: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(byte_len);
    let mut buffer: u64 = 0;
    let mut bits = 0u32;
    for value in values {
        buffer = (buffer << 5) | u64::from(*value);
        bits += 5;
        while bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((buffer >> bits) & 0xff).unwrap_or(0));
        }
    }
    if out.len() < byte_len {
        return Err(AerieError::Invalid(
            "the recovery key is too short".to_owned(),
        ));
    }
    out.truncate(byte_len);
    Ok(out)
}

fn encode_base32(values: &[u8]) -> String {
    values
        .iter()
        .map(|value| char::from(ALPHABET[usize::from(*value)]))
        .collect()
}

fn decode_base32(text: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    for character in text.chars() {
        let upper = character.to_ascii_uppercase();
        let index = ALPHABET
            .iter()
            .position(|candidate| char::from(*candidate) == upper)
            .ok_or_else(|| {
                AerieError::Invalid(format!("{character} is not a recovery key character"))
            })?;
        out.push(u8::try_from(index).unwrap_or(0));
    }
    Ok(out)
}

fn parse_params(text: &str) -> Result<Params> {
    let mut memory = 65_536u32;
    let mut time = 3u32;
    let mut lanes = 1u32;
    for part in text.split(',') {
        let part = part.trim();
        let Some((name, value)) = part.split_once('=') else {
            continue;
        };
        let number: u32 = value.parse().map_err(|_| {
            AerieError::Invalid(format!("recovery KDF parameter {name} is not a number"))
        })?;
        match name {
            "m" => memory = number,
            "t" => time = number,
            "p" => lanes = number,
            _ => {}
        }
    }
    Params::new(memory, time, lanes, Some(32))
        .map_err(|e| AerieError::Invalid(format!("recovery KDF parameters: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    #[test]
    fn a_key_round_trips_through_text() {
        let key = RecoveryKey::generate();
        assert_eq!(key.display.len(), 56 + 13);
        assert_eq!(RecoveryKey::parse(&key.display).unwrap(), key.bytes);
    }

    #[test]
    fn case_dashes_and_spaces_are_ignored() {
        let key = RecoveryKey::generate();
        let messy = format!("  {}  ", key.display.to_lowercase().replace('-', " "));
        assert_eq!(RecoveryKey::parse(&messy).unwrap(), key.bytes);
    }

    #[test]
    fn the_crockford_lookalikes_are_accepted() {
        let key = RecoveryKey::generate();
        let text = key.display.clone();
        // Only test the mapping when the text holds a 1 or a 0.
        let swapped = text.replace('1', "l").replace('0', "O");
        if swapped != text {
            assert_eq!(RecoveryKey::parse(&swapped).unwrap(), key.bytes);
        }
    }

    #[test]
    fn a_typo_is_caught_by_the_checksum() {
        let key = RecoveryKey::generate();
        let mut chars: Vec<char> = key.display.chars().collect();
        let index = chars.iter().position(|c| *c != '-').unwrap_or(0);
        chars[index] = if chars[index] == '2' { '3' } else { '2' };
        let broken: String = chars.into_iter().collect();
        let error = RecoveryKey::parse(&broken).unwrap_err();
        assert!(error.to_string().contains("checksum") || error.to_string().contains("character"));
    }

    #[test]
    fn a_short_key_is_refused() {
        assert!(RecoveryKey::parse("ABCD-EFGH").is_err());
    }

    #[test]
    fn an_invalid_character_is_refused() {
        let text = format!("{}U", "0".repeat(56));
        assert!(RecoveryKey::parse(&text).is_err());
    }

    #[test]
    fn the_kek_is_stable_and_salted() {
        let key = RecoveryKey::generate();
        let first = derive_kek(&key.bytes, b"salt-one", DEFAULT_KDF_PARAMS).unwrap();
        assert_eq!(
            first,
            derive_kek(&key.bytes, b"salt-one", DEFAULT_KDF_PARAMS).unwrap()
        );
        assert_ne!(
            first,
            derive_kek(&key.bytes, b"salt-two", DEFAULT_KDF_PARAMS).unwrap()
        );
    }

    #[test]
    fn bad_parameters_are_refused() {
        let key = RecoveryKey::generate();
        assert!(derive_kek(&key.bytes, b"salt", "m=0,t=0,p=0").is_err());
        assert!(derive_kek(&key.bytes, b"salt", "m=abc").is_err());
    }

    #[tokio::test]
    async fn enrol_then_recover() {
        let store = Store::open_memory().await.unwrap();
        let master = [8u8; 32];
        let key = RecoveryKey::generate();
        enrol_recovery(store.pool(), &master, &key).await.unwrap();
        assert!(has_recovery(store.pool()).await.unwrap());
        assert_eq!(
            recover_master(store.pool(), &key.display).await.unwrap(),
            master
        );
        store.close().await;
    }

    #[tokio::test]
    async fn another_recovery_key_is_refused() {
        let store = Store::open_memory().await.unwrap();
        let key = RecoveryKey::generate();
        enrol_recovery(store.pool(), &[8u8; 32], &key)
            .await
            .unwrap();
        let other = RecoveryKey::generate();
        let error = recover_master(store.pool(), &other.display)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("does not match"));
        store.close().await;
    }

    #[tokio::test]
    async fn recovery_without_an_envelope_is_an_error() {
        let store = Store::open_memory().await.unwrap();
        assert!(!has_recovery(store.pool()).await.unwrap());
        let key = RecoveryKey::generate();
        assert!(recover_master(store.pool(), &key.display).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn the_envelope_does_not_hold_the_master_key_in_clear() {
        let store = Store::open_memory().await.unwrap();
        let master = [0xabu8; 32];
        let key = RecoveryKey::generate();
        enrol_recovery(store.pool(), &master, &key).await.unwrap();
        let wrapped: String = sqlx::query_scalar("SELECT wrapped_key FROM key_envelopes")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert!(!wrapped.contains(&hex_encode(&master)));
        store.close().await;
    }
}
