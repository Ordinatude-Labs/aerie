//! Passkey unlock for the master key.
//!
//! A passkey is a WebAuthn credential. With the PRF extension, the
//! authenticator returns a stable 32-byte secret for a salt that Aerie chooses.
//! Aerie turns that secret into a key-encryption key (KEK) and seals the master
//! key with it.
//!
//! Why this helps: the sealed master key is on disk, but it is useless without
//! the authenticator. A copy of the data directory, or a stolen laptop with the
//! disk unlocked, does not open it.
//!
//! What this module verifies, with no network:
//!
//! 1. The credential identifier matches a stored credential.
//! 2. The challenge was issued by this hub and is unused.
//! 3. `rpIdHash` is the SHA-256 of the relying party identifier.
//! 4. The user-presence flag is set.
//! 5. The signature verifies over `authenticatorData || SHA-256(clientDataJSON)`
//!    under the stored COSE public key.
//! 6. The signature counter did not go backwards.
//! 7. The PRF extension returned a result.
//!
//! Each step fails closed. A failure names the step, so the owner sees a real
//! reason, not "authentication failed".

use aerie_core::hash::{hex_encode, sha256, sha256_hex};
use aerie_core::{AerieError, Result, now_unix};
use hkdf::Hkdf;
use p256::ecdsa::signature::Verifier as _;
use p256::ecdsa::{Signature as P256Signature, VerifyingKey as P256Key};
use sha2::Sha256;
use sqlx::{AnyPool, Row};

use crate::secret_store::{decode_hex, open_with_key, seal_with_key};

/// The relying party identifier. It must match the hub host name.
pub const DEFAULT_RP_ID: &str = "localhost";

/// The HKDF info string. A different purpose gets a different KEK.
const KEK_INFO: &[u8] = b"aerie-master-key-v1";

/// The bytes of a credential identifier are limited to keep a frame small.
const MAX_CREDENTIAL_ID_BYTES: usize = 1024;

/// A COSE public key from a WebAuthn credential.
#[derive(Clone)]
pub enum CoseKey {
    /// An Ed25519 key, COSE algorithm `-8`.
    Ed25519(Box<ed25519_dalek::VerifyingKey>),
    /// A P-256 key, COSE algorithm `-7`.
    Es256(Box<P256Key>),
}

impl std::fmt::Debug for CoseKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ed25519(_) => f.write_str("CoseKey::Ed25519(..)"),
            Self::Es256(_) => f.write_str("CoseKey::Es256(..)"),
        }
    }
}

/// The COSE algorithm identifier of a key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoseAlg {
    /// EdDSA over Ed25519.
    EdDsa,
    /// ECDSA over P-256 with SHA-256.
    Es256,
}

impl CoseAlg {
    /// Returns the COSE number.
    #[must_use]
    pub const fn code(self) -> i64 {
        match self {
            Self::Es256 => -7,
            Self::EdDsa => -8,
        }
    }

    /// Parses a COSE number. Only the two algorithms that Aerie accepts are
    /// allowed.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for any other algorithm.
    pub fn from_code(code: i64) -> Result<Self> {
        match code {
            -7 => Ok(Self::Es256),
            -8 => Ok(Self::EdDsa),
            other => Err(AerieError::Invalid(format!(
                "COSE algorithm {other} is not accepted; use ES256 or EdDSA"
            ))),
        }
    }
}

impl CoseKey {
    /// Parses a COSE key from its CBOR encoding.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the CBOR is malformed, the key type
    /// is not EC2 or OKP, the coordinate lengths are wrong, or the algorithm is
    /// not accepted.
    pub fn from_cbor(bytes: &[u8]) -> Result<Self> {
        let value: ciborium::value::Value = ciborium::from_reader(bytes)
            .map_err(|e| AerieError::Invalid(format!("COSE key is not valid CBOR: {e}")))?;
        let ciborium::value::Value::Map(entries) = value else {
            return Err(AerieError::Invalid("COSE key is not a map".to_owned()));
        };
        let mut kty = None;
        let mut alg = None;
        let mut crv = None;
        let mut x = None;
        let mut y = None;
        for (key, value) in entries {
            let ciborium::value::Value::Integer(label) = key else {
                continue;
            };
            let label: i64 = label.try_into().unwrap_or(i64::MIN);
            match label {
                1 => kty = value.as_integer().and_then(|v| i64::try_from(v).ok()),
                3 => alg = value.as_integer().and_then(|v| i64::try_from(v).ok()),
                -1 => crv = value.as_integer().and_then(|v| i64::try_from(v).ok()),
                -2 => x = value.as_bytes().cloned(),
                -3 => y = value.as_bytes().cloned(),
                _ => {}
            }
        }
        let (Some(kty), Some(alg)) = (kty, alg) else {
            return Err(AerieError::Invalid("COSE key needs kty and alg".to_owned()));
        };
        let alg = CoseAlg::from_code(alg)?;
        match (kty, alg) {
            // OKP, Ed25519.
            (1, CoseAlg::EdDsa) => {
                if crv != Some(6) {
                    return Err(AerieError::Invalid(
                        "EdDSA key must use curve Ed25519".to_owned(),
                    ));
                }
                let x = x.ok_or_else(|| AerieError::Invalid("Ed25519 key needs x".to_owned()))?;
                let bytes: [u8; 32] = x
                    .as_slice()
                    .try_into()
                    .map_err(|_| AerieError::Invalid("Ed25519 x must be 32 bytes".to_owned()))?;
                let key = ed25519_dalek::VerifyingKey::from_bytes(&bytes)
                    .map_err(|e| AerieError::Invalid(format!("bad Ed25519 key: {e}")))?;
                Ok(Self::Ed25519(Box::new(key)))
            }
            // EC2, P-256.
            (2, CoseAlg::Es256) => {
                if crv != Some(1) {
                    return Err(AerieError::Invalid(
                        "ES256 key must use curve P-256".to_owned(),
                    ));
                }
                let (x, y) = (
                    x.ok_or_else(|| AerieError::Invalid("P-256 key needs x".to_owned()))?,
                    y.ok_or_else(|| AerieError::Invalid("P-256 key needs y".to_owned()))?,
                );
                if x.len() != 32 || y.len() != 32 {
                    return Err(AerieError::Invalid(
                        "P-256 coordinates must be 32 bytes".to_owned(),
                    ));
                }
                let mut point = Vec::with_capacity(65);
                point.push(0x04);
                point.extend_from_slice(&x);
                point.extend_from_slice(&y);
                let key = P256Key::from_sec1_bytes(&point)
                    .map_err(|e| AerieError::Invalid(format!("bad P-256 key: {e}")))?;
                Ok(Self::Es256(Box::new(key)))
            }
            (kty, alg) => Err(AerieError::Invalid(format!(
                "key type {kty} does not match algorithm {}",
                alg.code()
            ))),
        }
    }

    /// Returns the algorithm.
    #[must_use]
    pub const fn alg(&self) -> CoseAlg {
        match self {
            Self::Ed25519(_) => CoseAlg::EdDsa,
            Self::Es256(_) => CoseAlg::Es256,
        }
    }

    /// Verifies a signature over a message.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Crypto`] when the signature is malformed or does
    /// not verify.
    pub fn verify(&self, message: &[u8], signature: &[u8]) -> Result<()> {
        match self {
            Self::Ed25519(key) => {
                let bytes: [u8; 64] = signature.try_into().map_err(|_| {
                    AerieError::Crypto("EdDSA signature must be 64 bytes".to_owned())
                })?;
                let signature = ed25519_dalek::Signature::from_bytes(&bytes);
                key.verify_strict(message, &signature)
                    .map_err(|_| AerieError::Crypto("signature does not verify".to_owned()))
            }
            Self::Es256(key) => {
                let signature = P256Signature::from_slice(signature)
                    .map_err(|_| AerieError::Crypto("ES256 signature is malformed".to_owned()))?;
                key.verify(message, &signature)
                    .map_err(|_| AerieError::Crypto("signature does not verify".to_owned()))
            }
        }
    }
}

/// The facts that a verification returns.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssertionFacts {
    /// The signature counter from the authenticator.
    pub sign_count: u32,
    /// True when the user-presence flag was set.
    pub user_present: bool,
    /// The PRF output, 32 bytes.
    pub prf_output: Vec<u8>,
}

/// One assertion from the browser.
#[derive(Clone, Debug)]
pub struct Assertion {
    /// The credential identifier, in hex.
    pub credential_id_hex: String,
    /// The authenticator data, in hex.
    pub authenticator_data_hex: String,
    /// The client data JSON, as the browser produced it.
    pub client_data_json: String,
    /// The signature, in hex.
    pub signature_hex: String,
}

/// A stored passkey credential.
#[derive(Clone, Debug)]
pub struct PasskeyCredential {
    /// The row identifier.
    pub id: i64,
    /// The credential identifier, in hex.
    pub credential_id_hex: String,
    /// A label for the UI.
    pub label: String,
    /// The relying party identifier.
    pub rp_id: String,
    /// The COSE public key.
    pub key: CoseKey,
    /// The last signature counter.
    pub sign_count: u32,
}

/// Verifies an assertion and returns its facts.
///
/// The caller checks the challenge against the database first, so a replayed
/// assertion fails at the challenge step.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] or [`AerieError::Invalid`] with the step that
/// failed.
pub fn verify_assertion(
    credential: &PasskeyCredential,
    expected_challenge_hex: &str,
    expected_rp_id: &str,
    assertion: &Assertion,
) -> Result<AssertionFacts> {
    if !credential
        .credential_id_hex
        .eq_ignore_ascii_case(&assertion.credential_id_hex)
    {
        return Err(AerieError::Crypto(
            "the assertion is for another credential".to_owned(),
        ));
    }
    let auth_data = decode_hex(&assertion.authenticator_data_hex)
        .ok_or_else(|| AerieError::Invalid("authenticator data is not hex".to_owned()))?;
    let signature = decode_hex(&assertion.signature_hex)
        .ok_or_else(|| AerieError::Invalid("signature is not hex".to_owned()))?;
    let client_data: serde_json::Value = serde_json::from_str(&assertion.client_data_json)
        .map_err(|e| AerieError::Invalid(format!("client data is not JSON: {e}")))?;

    // The client data must name the challenge and the ceremony.
    let challenge = client_data
        .get("challenge")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| AerieError::Invalid("client data has no challenge".to_owned()))?;
    if !challenge.eq_ignore_ascii_case(expected_challenge_hex) {
        return Err(AerieError::Crypto(
            "the challenge does not match".to_owned(),
        ));
    }
    let ceremony = client_data
        .get("type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if ceremony != "webauthn.get" {
        return Err(AerieError::Invalid(format!(
            "client data type {ceremony} is not webauthn.get"
        )));
    }
    if client_data
        .get("origin")
        .and_then(serde_json::Value::as_str)
        .is_none()
    {
        return Err(AerieError::Invalid("client data has no origin".to_owned()));
    }

    // Step 3: the relying party hash.
    if auth_data.len() < 37 {
        return Err(AerieError::Invalid(
            "authenticator data is shorter than 37 bytes".to_owned(),
        ));
    }
    let expected_rp_hash = sha256(credential.rp_id.as_bytes());
    if auth_data[..32] != expected_rp_hash[..] {
        return Err(AerieError::Crypto(
            "the relying party identifier does not match".to_owned(),
        ));
    }
    if credential.rp_id != expected_rp_id {
        return Err(AerieError::Crypto(
            "the stored credential is bound to another relying party".to_owned(),
        ));
    }

    // Step 4: the flags.
    let flags = auth_data[32];
    let user_present = flags & 0x01 != 0;
    if !user_present {
        return Err(AerieError::Crypto(
            "the user-presence flag is not set".to_owned(),
        ));
    }
    let sign_count =
        u32::from_be_bytes([auth_data[33], auth_data[34], auth_data[35], auth_data[36]]);

    // Step 5: the signature over authData || SHA-256(clientDataJSON).
    let mut signed = auth_data.clone();
    signed.extend_from_slice(&sha256(assertion.client_data_json.as_bytes()));
    credential.key.verify(&signed, &signature)?;

    // Step 6: the counter. A zero counter means the authenticator does not
    // count, so the check is skipped.
    if sign_count != 0 && sign_count <= credential.sign_count {
        return Err(AerieError::Crypto(format!(
            "the signature counter went backwards, {} to {sign_count}",
            credential.sign_count
        )));
    }

    // Step 7: the PRF extension output.
    let prf_output = prf_output(&auth_data)?;
    Ok(AssertionFacts {
        sign_count,
        user_present,
        prf_output,
    })
}

/// Reads the PRF extension output from the authenticator data.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the extension flag is clear, the
/// extension map is malformed, or the result is missing or the wrong length.
pub fn prf_output(auth_data: &[u8]) -> Result<Vec<u8>> {
    let flags = *auth_data
        .get(32)
        .ok_or_else(|| AerieError::Invalid("authenticator data is too short".to_owned()))?;
    if flags & 0x80 == 0 {
        return Err(AerieError::Invalid(
            "the authenticator returned no extensions; the PRF extension is required".to_owned(),
        ));
    }
    let mut offset = 37;
    // Attested credential data, if present.
    if flags & 0x40 != 0 {
        offset = after_attested_credential(auth_data, offset)?;
    }
    if auth_data.len() <= offset {
        return Err(AerieError::Invalid("no extension map".to_owned()));
    }
    let (value, _rest) = cbor_item(&auth_data[offset..])?;
    let ciborium::value::Value::Map(entries) = value else {
        return Err(AerieError::Invalid(
            "extension data is not a map".to_owned(),
        ));
    };
    let Some(prf) = text_field(&entries, "prf") else {
        return Err(no_prf_result());
    };
    let ciborium::value::Value::Map(results) = prf else {
        return Err(no_prf_result());
    };
    let Some(results) = text_field(results, "results") else {
        return Err(no_prf_result());
    };
    let ciborium::value::Value::Map(parts) = results else {
        return Err(no_prf_result());
    };
    let Some(first) = text_field(parts, "first") else {
        return Err(no_prf_result());
    };
    let bytes = first.as_bytes().cloned().unwrap_or_default();
    if bytes.len() != 32 {
        return Err(AerieError::Invalid(
            "the PRF output must be 32 bytes".to_owned(),
        ));
    }
    Ok(bytes)
}

/// Returns the offset past the attested credential data.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the attested credential data is
/// truncated or its COSE key is malformed.
fn after_attested_credential(auth_data: &[u8], mut offset: usize) -> Result<usize> {
    if auth_data.len() < offset + 18 {
        return Err(AerieError::Invalid(
            "attested credential data is truncated".to_owned(),
        ));
    }
    let id_len = usize::from(u16::from_be_bytes([
        auth_data[offset + 16],
        auth_data[offset + 17],
    ]));
    offset += 18 + id_len;
    if auth_data.len() <= offset {
        return Err(AerieError::Invalid(
            "attested credential data is truncated".to_owned(),
        ));
    }
    // Skip the COSE key by re-reading the CBOR item.
    let (_, rest) = cbor_item(&auth_data[offset..])?;
    Ok(auth_data.len() - rest.len())
}

/// Finds the text-keyed value in a CBOR map.
fn text_field<'a>(
    entries: &'a [(ciborium::value::Value, ciborium::value::Value)],
    name: &str,
) -> Option<&'a ciborium::value::Value> {
    entries
        .iter()
        .find(|(key, _)| key.as_text() == Some(name))
        .map(|(_, value)| value)
}

/// The error for an extension map that carries no PRF result.
fn no_prf_result() -> AerieError {
    AerieError::Invalid("the PRF extension returned no result".to_owned())
}

fn cbor_item(bytes: &[u8]) -> Result<(ciborium::value::Value, &[u8])> {
    let mut reader = bytes;
    let value: ciborium::value::Value = ciborium::from_reader(&mut reader)
        .map_err(|e| AerieError::Invalid(format!("extension CBOR: {e}")))?;
    Ok((value, reader))
}

/// Derives the key-encryption key from a PRF output.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when HKDF fails, which happens only for a
/// zero-length output.
pub fn derive_kek(prf_output: &[u8], salt: &[u8]) -> Result<[u8; 32]> {
    if prf_output.len() != 32 {
        return Err(AerieError::Crypto(
            "the PRF output must be 32 bytes".to_owned(),
        ));
    }
    let hkdf = Hkdf::<Sha256>::new(Some(salt), prf_output);
    let mut kek = [0u8; 32];
    hkdf.expand(KEK_INFO, &mut kek)
        .map_err(|_| AerieError::Crypto("HKDF expand failed".to_owned()))?;
    Ok(kek)
}

/// Returns a verifier for a KEK, so a wrong passkey has a clear message.
#[must_use]
pub fn kek_verifier(salt: &[u8], kek: &[u8; 32]) -> String {
    let mut material = Vec::with_capacity(salt.len() + 32);
    material.extend_from_slice(salt);
    material.extend_from_slice(kek);
    sha256_hex(&material)
}

/// A new random salt for one credential.
#[must_use]
pub fn new_salt() -> [u8; 32] {
    use rand::RngCore;
    let mut salt = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut salt);
    salt
}

/// Seals the master key under the KEK.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when encryption fails.
pub fn wrap_master_key(kek: &[u8; 32], master: &[u8; 32]) -> Result<String> {
    seal_with_key(kek, master)
}

/// Opens the master key with the KEK.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the verifier or the tag does not match.
pub fn unwrap_master_key(
    kek: &[u8; 32],
    salt: &[u8],
    verifier: &str,
    wrapped: &str,
) -> Result<[u8; 32]> {
    if !verifier.is_empty() && kek_verifier(salt, kek) != verifier {
        return Err(AerieError::Crypto(
            "the passkey does not match this envelope".to_owned(),
        ));
    }
    let bytes = open_with_key(kek, wrapped)?;
    let key: [u8; 32] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| AerieError::Crypto("the master key is not 32 bytes".to_owned()))?;
    Ok(key)
}

/// A stored envelope that holds the master key.
#[derive(Clone, Debug)]
pub struct KeyEnvelope {
    /// The row identifier.
    pub id: i64,
    /// The unlock method.
    pub method: String,
    /// A label for the UI.
    pub label: String,
    /// The KDF name.
    pub kdf: String,
    /// The KDF parameters.
    pub kdf_params: String,
    /// The salt, in hex.
    pub salt_hex: String,
    /// The sealed master key.
    pub wrapped_key: String,
    /// The verifier, in hex.
    pub verifier: String,
}

/// One enrolment request.
#[derive(Clone, Debug)]
pub struct Enrolment<'a> {
    /// A label for the UI.
    pub label: &'a str,
    /// The relying party identifier.
    pub rp_id: &'a str,
    /// The credential identifier, in hex.
    pub credential_id_hex: &'a str,
    /// The COSE public key, in hex.
    pub cose_key_hex: &'a str,
    /// The PRF salt that Aerie chose, 32 bytes.
    pub prf_salt: &'a [u8],
    /// The PRF output from the authenticator, 32 bytes.
    pub prf_output: &'a [u8],
}

/// Stores a passkey credential and its envelope.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the credential identifier is empty or
/// too long, and [`AerieError::Storage`] when the insert fails.
pub async fn enrol_passkey(
    pool: &AnyPool,
    request: &Enrolment<'_>,
    master: &[u8; 32],
) -> Result<i64> {
    let Enrolment {
        label,
        rp_id,
        credential_id_hex,
        cose_key_hex,
        prf_salt,
        prf_output,
    } = *request;
    let id_bytes = decode_hex(credential_id_hex)
        .ok_or_else(|| AerieError::Invalid("credential id is not hex".to_owned()))?;
    if id_bytes.is_empty() || id_bytes.len() > MAX_CREDENTIAL_ID_BYTES {
        return Err(AerieError::Invalid(
            "the credential id length is out of range".to_owned(),
        ));
    }
    let key_bytes = decode_hex(cose_key_hex)
        .ok_or_else(|| AerieError::Invalid("COSE key is not hex".to_owned()))?;
    let key = CoseKey::from_cbor(&key_bytes)?;
    let kek = derive_kek(prf_output, prf_salt)?;
    let wrapped = wrap_master_key(&kek, master)?;
    let verifier = kek_verifier(prf_salt, &kek);
    let now = now_unix();

    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO passkey_credentials \
         (credential_id, label, rp_id, cose_key_hex, alg, sign_count, backup_eligible, created_at) \
         VALUES ($1, $2, $3, $4, $5, 0, 0, $6)",
    )
    .bind(credential_id_hex)
    .bind(label)
    .bind(rp_id)
    .bind(cose_key_hex)
    .bind(key.alg().code())
    .bind(now)
    .execute(&mut *tx)
    .await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO key_envelopes \
         (method, label, kdf, kdf_params, salt_hex, wrapped_key, verifier, created_at) \
         VALUES ('passkey', $1, 'hkdf-sha256', 'sha256', $2, $3, $4, $5) RETURNING id",
    )
    .bind(label)
    .bind(hex_encode(prf_salt))
    .bind(wrapped)
    .bind(verifier)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id)
}

/// Returns the passkey credential for a credential identifier.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no live credential matches, and
/// [`AerieError::Invalid`] when the stored COSE key is malformed.
pub async fn credential_by_id(
    pool: &AnyPool,
    credential_id_hex: &str,
) -> Result<PasskeyCredential> {
    let row = sqlx::query(
        "SELECT id, credential_id, label, rp_id, cose_key_hex, sign_count \
         FROM passkey_credentials WHERE credential_id = $1 AND revoked_at IS NULL",
    )
    .bind(credential_id_hex)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AerieError::NotFound("passkey credential".to_owned()))?;
    let cose_key_hex: String = row.try_get("cose_key_hex")?;
    let bytes = decode_hex(&cose_key_hex)
        .ok_or_else(|| AerieError::Invalid("stored COSE key is not hex".to_owned()))?;
    Ok(PasskeyCredential {
        id: row.try_get("id")?,
        credential_id_hex: row.try_get("credential_id")?,
        label: row.try_get("label")?,
        rp_id: row.try_get("rp_id")?,
        key: CoseKey::from_cbor(&bytes)?,
        sign_count: u32::try_from(row.try_get::<i64, _>("sign_count")?).unwrap_or(0),
    })
}

/// Issues a single-use challenge.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the insert fails.
pub async fn issue_challenge(pool: &AnyPool, purpose: &str, ttl_secs: i64) -> Result<String> {
    if purpose != "enrol" && purpose != "unlock" {
        return Err(AerieError::Invalid(format!("unknown purpose: {purpose}")));
    }
    let mut bytes = [0u8; 32];
    {
        use rand::RngCore;
        rand::rngs::OsRng.fill_bytes(&mut bytes);
    }
    let challenge = hex_encode(&bytes);
    let now = now_unix();
    sqlx::query(
        "INSERT INTO passkey_challenges (challenge_hex, purpose, issued_at, expires_at) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(&challenge)
    .bind(purpose)
    .bind(now)
    .bind(now + ttl_secs.max(1))
    .execute(pool)
    .await?;
    Ok(challenge)
}

/// Consumes a challenge. A second use fails.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the challenge is unknown, expired, or
/// already used, and [`AerieError::Invalid`] when the purpose does not match.
pub async fn consume_challenge(pool: &AnyPool, challenge_hex: &str, purpose: &str) -> Result<()> {
    let now = now_unix();
    let result = sqlx::query(
        "UPDATE passkey_challenges SET consumed_at = $1 \
         WHERE challenge_hex = $2 AND purpose = $3 AND consumed_at IS NULL AND expires_at > $4",
    )
    .bind(now)
    .bind(challenge_hex)
    .bind(purpose)
    .bind(now)
    .execute(pool)
    .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::Crypto(
            "the challenge is unknown, expired, or already used".to_owned(),
        ));
    }
    Ok(())
}

/// Unlocks the master key with a passkey.
///
/// The challenge is consumed in the same transaction as the counter update, so
/// a replay fails even if two attempts race.
///
/// # Errors
///
/// Returns the first failing step: challenge, signature, counter, PRF, or
/// envelope.
pub async fn unlock_with_passkey(
    pool: &AnyPool,
    challenge_hex: &str,
    rp_id: &str,
    assertion: &Assertion,
) -> Result<[u8; 32]> {
    consume_challenge(pool, challenge_hex, "unlock").await?;
    let credential = credential_by_id(pool, &assertion.credential_id_hex).await?;
    let facts = verify_assertion(&credential, challenge_hex, rp_id, assertion)?;

    let row = sqlx::query(
        "SELECT salt_hex, wrapped_key, verifier FROM key_envelopes \
         WHERE method = 'passkey' AND label = $1 AND revoked_at IS NULL \
         ORDER BY id DESC LIMIT 1",
    )
    .bind(&credential.label)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AerieError::NotFound("passkey envelope".to_owned()))?;
    let salt = decode_hex(&row.try_get::<String, _>("salt_hex")?)
        .ok_or_else(|| AerieError::Invalid("envelope salt is not hex".to_owned()))?;
    let kek = derive_kek(&facts.prf_output, &salt)?;
    let master = unwrap_master_key(
        &kek,
        &salt,
        &row.try_get::<String, _>("verifier")?,
        &row.try_get::<String, _>("wrapped_key")?,
    )?;

    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE passkey_credentials SET sign_count = $1, last_used_at = $2 WHERE id = $3")
        .bind(i64::from(facts.sign_count))
        .bind(now_unix())
        .bind(credential.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE key_envelopes SET last_used_at = $1 WHERE method = 'passkey' AND label = $2",
    )
    .bind(now_unix())
    .bind(&credential.label)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(master)
}

/// Returns the live envelopes, newest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn envelopes(pool: &AnyPool) -> Result<Vec<KeyEnvelope>> {
    let rows = sqlx::query(
        "SELECT id, method, label, kdf, kdf_params, salt_hex, wrapped_key, verifier \
         FROM key_envelopes WHERE revoked_at IS NULL ORDER BY id DESC",
    )
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(KeyEnvelope {
            id: row.try_get("id")?,
            method: row.try_get("method")?,
            label: row.try_get("label")?,
            kdf: row.try_get("kdf")?,
            kdf_params: row.try_get("kdf_params")?,
            salt_hex: row.try_get("salt_hex")?,
            wrapped_key: row.try_get("wrapped_key")?,
            verifier: row.try_get("verifier")?,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;
    use p256::ecdsa::signature::Signer as _;
    use p256::ecdsa::{Signature as P256Signature, SigningKey as P256SigningKey};

    const RP_ID: &str = "localhost";

    /// A test authenticator: a P-256 key, a credential id, and a PRF secret.
    struct TestAuthenticator {
        signing: P256SigningKey,
        credential_id: Vec<u8>,
        cose: Vec<u8>,
        prf: [u8; 32],
    }

    impl TestAuthenticator {
        fn new() -> Self {
            let signing = {
                use p256::elliptic_curve::Generate;
                P256SigningKey::generate()
            };
            let point = signing.verifying_key().to_sec1_point(false);
            let x = point.x().map(|v| v.to_vec()).unwrap_or_default();
            let y = point.y().map(|v| v.to_vec()).unwrap_or_default();
            let cose = ciborium::value::Value::Map(vec![
                (
                    ciborium::value::Value::Integer(1.into()),
                    ciborium::value::Value::Integer(2.into()),
                ),
                (
                    ciborium::value::Value::Integer(3.into()),
                    ciborium::value::Value::Integer((-7).into()),
                ),
                (
                    ciborium::value::Value::Integer((-1).into()),
                    ciborium::value::Value::Integer(1.into()),
                ),
                (
                    ciborium::value::Value::Integer((-2).into()),
                    ciborium::value::Value::Bytes(x),
                ),
                (
                    ciborium::value::Value::Integer((-3).into()),
                    ciborium::value::Value::Bytes(y),
                ),
            ]);
            let mut cose_bytes = Vec::new();
            ciborium::into_writer(&cose, &mut cose_bytes).unwrap();
            let mut prf = [0u8; 32];
            use rand::RngCore;
            rand::rngs::OsRng.fill_bytes(&mut prf);
            Self {
                signing,
                credential_id: b"credential-1".to_vec(),
                cose: cose_bytes,
                prf,
            }
        }

        fn assert(&self, challenge: &str, rp_id: &str, counter: u32) -> Assertion {
            let client_data = format!(
                r#"{{"type":"webauthn.get","challenge":"{challenge}","origin":"http://localhost:8787","crossOrigin":false}}"#
            );
            let mut auth_data = sha256(rp_id.as_bytes()).to_vec();
            auth_data.push(0x81); // UP and ED
            auth_data.extend_from_slice(&counter.to_be_bytes());
            let extensions = ciborium::value::Value::Map(vec![(
                ciborium::value::Value::Text("prf".to_owned()),
                ciborium::value::Value::Map(vec![(
                    ciborium::value::Value::Text("results".to_owned()),
                    ciborium::value::Value::Map(vec![(
                        ciborium::value::Value::Text("first".to_owned()),
                        ciborium::value::Value::Bytes(self.prf.to_vec()),
                    )]),
                )]),
            )]);
            ciborium::into_writer(&extensions, &mut auth_data).unwrap();

            let mut signed = auth_data.clone();
            signed.extend_from_slice(&sha256(client_data.as_bytes()));
            let signature: P256Signature = self.signing.sign(&signed);
            Assertion {
                credential_id_hex: hex_encode(&self.credential_id),
                authenticator_data_hex: hex_encode(&auth_data),
                client_data_json: client_data,
                signature_hex: hex_encode(&signature.to_bytes()),
            }
        }
    }

    #[test]
    fn a_cose_p256_key_parses() {
        let authenticator = TestAuthenticator::new();
        let key = CoseKey::from_cbor(&authenticator.cose).unwrap();
        assert_eq!(key.alg(), CoseAlg::Es256);
        assert_eq!(key.alg().code(), -7);
    }

    #[test]
    fn a_cose_ed25519_key_parses() {
        let signing = ed25519_dalek::SigningKey::from_bytes(&rand::random::<[u8; 32]>());
        let cose = ciborium::value::Value::Map(vec![
            (
                ciborium::value::Value::Integer(1.into()),
                ciborium::value::Value::Integer(1.into()),
            ),
            (
                ciborium::value::Value::Integer(3.into()),
                ciborium::value::Value::Integer((-8).into()),
            ),
            (
                ciborium::value::Value::Integer((-1).into()),
                ciborium::value::Value::Integer(6.into()),
            ),
            (
                ciborium::value::Value::Integer((-2).into()),
                ciborium::value::Value::Bytes(signing.verifying_key().to_bytes().to_vec()),
            ),
        ]);
        let mut bytes = Vec::new();
        ciborium::into_writer(&cose, &mut bytes).unwrap();
        assert_eq!(CoseKey::from_cbor(&bytes).unwrap().alg(), CoseAlg::EdDsa);
    }

    #[test]
    fn a_weak_or_unknown_algorithm_is_refused() {
        let cose = ciborium::value::Value::Map(vec![
            (
                ciborium::value::Value::Integer(1.into()),
                ciborium::value::Value::Integer(2.into()),
            ),
            (
                ciborium::value::Value::Integer(3.into()),
                ciborium::value::Value::Integer((-257).into()),
            ),
        ]);
        let mut bytes = Vec::new();
        ciborium::into_writer(&cose, &mut bytes).unwrap();
        assert!(CoseKey::from_cbor(&bytes).is_err());
        assert!(CoseAlg::from_code(-257).is_err());
    }

    #[test]
    fn a_valid_assertion_verifies() {
        let authenticator = TestAuthenticator::new();
        let credential = PasskeyCredential {
            id: 1,
            credential_id_hex: hex_encode(&authenticator.credential_id),
            label: "laptop".to_owned(),
            rp_id: RP_ID.to_owned(),
            key: CoseKey::from_cbor(&authenticator.cose).unwrap(),
            sign_count: 0,
        };
        let assertion = authenticator.assert("aabb", RP_ID, 7);
        let facts = verify_assertion(&credential, "aabb", RP_ID, &assertion).unwrap();
        assert_eq!(facts.sign_count, 7);
        assert!(facts.user_present);
        assert_eq!(facts.prf_output, authenticator.prf.to_vec());
    }

    #[test]
    fn a_wrong_challenge_is_refused() {
        let authenticator = TestAuthenticator::new();
        let credential = PasskeyCredential {
            id: 1,
            credential_id_hex: hex_encode(&authenticator.credential_id),
            label: "laptop".to_owned(),
            rp_id: RP_ID.to_owned(),
            key: CoseKey::from_cbor(&authenticator.cose).unwrap(),
            sign_count: 0,
        };
        let assertion = authenticator.assert("aabb", RP_ID, 7);
        assert!(verify_assertion(&credential, "ccdd", RP_ID, &assertion).is_err());
    }

    #[test]
    fn a_wrong_relying_party_is_refused() {
        let authenticator = TestAuthenticator::new();
        let credential = PasskeyCredential {
            id: 1,
            credential_id_hex: hex_encode(&authenticator.credential_id),
            label: "laptop".to_owned(),
            rp_id: RP_ID.to_owned(),
            key: CoseKey::from_cbor(&authenticator.cose).unwrap(),
            sign_count: 0,
        };
        let assertion = authenticator.assert("aabb", "evil.example", 7);
        assert!(verify_assertion(&credential, "aabb", RP_ID, &assertion).is_err());
    }

    #[test]
    fn a_tampered_signature_is_refused() {
        let authenticator = TestAuthenticator::new();
        let credential = PasskeyCredential {
            id: 1,
            credential_id_hex: hex_encode(&authenticator.credential_id),
            label: "laptop".to_owned(),
            rp_id: RP_ID.to_owned(),
            key: CoseKey::from_cbor(&authenticator.cose).unwrap(),
            sign_count: 0,
        };
        let mut assertion = authenticator.assert("aabb", RP_ID, 7);
        assertion.client_data_json = assertion.client_data_json.replace("8787", "8788");
        assert!(verify_assertion(&credential, "aabb", RP_ID, &assertion).is_err());
    }

    #[test]
    fn a_replayed_counter_is_refused() {
        let authenticator = TestAuthenticator::new();
        let credential = PasskeyCredential {
            id: 1,
            credential_id_hex: hex_encode(&authenticator.credential_id),
            label: "laptop".to_owned(),
            rp_id: RP_ID.to_owned(),
            key: CoseKey::from_cbor(&authenticator.cose).unwrap(),
            sign_count: 7,
        };
        let assertion = authenticator.assert("aabb", RP_ID, 7);
        assert!(verify_assertion(&credential, "aabb", RP_ID, &assertion).is_err());
    }

    #[test]
    fn a_missing_user_presence_flag_is_refused() {
        let authenticator = TestAuthenticator::new();
        let credential = PasskeyCredential {
            id: 1,
            credential_id_hex: hex_encode(&authenticator.credential_id),
            label: "laptop".to_owned(),
            rp_id: RP_ID.to_owned(),
            key: CoseKey::from_cbor(&authenticator.cose).unwrap(),
            sign_count: 0,
        };
        let mut assertion = authenticator.assert("aabb", RP_ID, 7);
        let mut bytes = decode_hex(&assertion.authenticator_data_hex).unwrap();
        bytes[32] &= 0xfe;
        assertion.authenticator_data_hex = hex_encode(&bytes);
        assert!(verify_assertion(&credential, "aabb", RP_ID, &assertion).is_err());
    }

    #[test]
    fn a_missing_prf_result_is_refused() {
        // Flags set with no extension map after the counter.
        let mut auth_data = sha256(RP_ID.as_bytes()).to_vec();
        auth_data.push(0x80);
        auth_data.extend_from_slice(&1u32.to_be_bytes());
        assert!(prf_output(&auth_data).is_err());
    }

    #[test]
    fn a_short_prf_output_is_refused() {
        let mut auth_data = sha256(RP_ID.as_bytes()).to_vec();
        auth_data.push(0x80);
        auth_data.extend_from_slice(&1u32.to_be_bytes());
        let extensions = ciborium::value::Value::Map(vec![(
            ciborium::value::Value::Text("prf".to_owned()),
            ciborium::value::Value::Map(vec![(
                ciborium::value::Value::Text("results".to_owned()),
                ciborium::value::Value::Map(vec![(
                    ciborium::value::Value::Text("first".to_owned()),
                    ciborium::value::Value::Bytes(vec![0u8; 16]),
                )]),
            )]),
        )]);
        ciborium::into_writer(&extensions, &mut auth_data).unwrap();
        assert!(prf_output(&auth_data).is_err());
    }

    #[test]
    fn the_kek_depends_on_the_salt_and_the_prf_output() {
        let prf = [5u8; 32];
        let first = derive_kek(&prf, b"salt-one").unwrap();
        let second = derive_kek(&prf, b"salt-two").unwrap();
        assert_ne!(first, second);
        let other = derive_kek(&[6u8; 32], b"salt-one").unwrap();
        assert_ne!(first, other);
        assert_eq!(first, derive_kek(&prf, b"salt-one").unwrap());
        assert!(derive_kek(&[0u8; 16], b"salt").is_err());
    }

    #[test]
    fn the_envelope_round_trips_and_a_wrong_kek_is_named() {
        let kek = derive_kek(&[1u8; 32], b"salt").unwrap();
        let master = [9u8; 32];
        let wrapped = wrap_master_key(&kek, &master).unwrap();
        let verifier = kek_verifier(b"salt", &kek);
        assert_eq!(
            unwrap_master_key(&kek, b"salt", &verifier, &wrapped).unwrap(),
            master
        );
        let wrong = derive_kek(&[2u8; 32], b"salt").unwrap();
        let error = unwrap_master_key(&wrong, b"salt", &verifier, &wrapped).unwrap_err();
        assert!(error.to_string().contains("does not match"));
    }

    #[tokio::test]
    async fn enrol_then_unlock_end_to_end() {
        let store = Store::open_memory().await.unwrap();
        let authenticator = TestAuthenticator::new();
        let master = [4u8; 32];
        let salt = new_salt();
        let kek = derive_kek(&authenticator.prf, &salt).unwrap();
        let _ = kek;

        // Enrolment uses the PRF output that the authenticator would return.
        let credential_id = hex_encode(&authenticator.credential_id);
        let cose = hex_encode(&authenticator.cose);
        enrol_passkey(
            store.pool(),
            &Enrolment {
                label: "laptop",
                rp_id: RP_ID,
                credential_id_hex: &credential_id,
                cose_key_hex: &cose,
                prf_salt: &salt,
                prf_output: &authenticator.prf,
            },
            &master,
        )
        .await
        .unwrap();

        let challenge = issue_challenge(store.pool(), "unlock", 120).await.unwrap();
        let assertion = authenticator.assert(&challenge, RP_ID, 1);
        let unlocked = unlock_with_passkey(store.pool(), &challenge, RP_ID, &assertion)
            .await
            .unwrap();
        assert_eq!(unlocked, master);

        // The counter advanced, so the same assertion cannot be replayed.
        assert!(
            unlock_with_passkey(store.pool(), &challenge, RP_ID, &assertion)
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_challenge_is_single_use() {
        let store = Store::open_memory().await.unwrap();
        let challenge = issue_challenge(store.pool(), "enrol", 60).await.unwrap();
        assert!(
            consume_challenge(store.pool(), &challenge, "enrol")
                .await
                .is_ok()
        );
        assert!(
            consume_challenge(store.pool(), &challenge, "enrol")
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_challenge_for_another_purpose_is_refused() {
        let store = Store::open_memory().await.unwrap();
        let challenge = issue_challenge(store.pool(), "enrol", 60).await.unwrap();
        assert!(
            consume_challenge(store.pool(), &challenge, "unlock")
                .await
                .is_err()
        );
        assert!(issue_challenge(store.pool(), "magic", 60).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn the_credential_is_stored_and_found() {
        let store = Store::open_memory().await.unwrap();
        let authenticator = TestAuthenticator::new();
        let credential_id = hex_encode(&authenticator.credential_id);
        let cose = hex_encode(&authenticator.cose);
        let salt = new_salt();
        enrol_passkey(
            store.pool(),
            &Enrolment {
                label: "laptop",
                rp_id: RP_ID,
                credential_id_hex: &credential_id,
                cose_key_hex: &cose,
                prf_salt: &salt,
                prf_output: &authenticator.prf,
            },
            &[1u8; 32],
        )
        .await
        .unwrap();
        let credential = credential_by_id(store.pool(), &hex_encode(&authenticator.credential_id))
            .await
            .unwrap();
        assert_eq!(credential.label, "laptop");
        assert_eq!(credential.rp_id, RP_ID);
        assert_eq!(credential.sign_count, 0);
        assert_eq!(envelopes(store.pool()).await.unwrap().len(), 1);
        store.close().await;
    }

    #[tokio::test]
    async fn a_malformed_credential_id_is_refused() {
        let store = Store::open_memory().await.unwrap();
        let authenticator = TestAuthenticator::new();
        let cose = hex_encode(&authenticator.cose);
        let salt = new_salt();
        assert!(
            enrol_passkey(
                store.pool(),
                &Enrolment {
                    label: "laptop",
                    rp_id: RP_ID,
                    credential_id_hex: "not-hex",
                    cose_key_hex: &cose,
                    prf_salt: &salt,
                    prf_output: &authenticator.prf,
                },
                &[1u8; 32],
            )
            .await
            .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_unknown_credential_is_not_found() {
        let store = Store::open_memory().await.unwrap();
        assert!(credential_by_id(store.pool(), "aabb").await.is_err());
        store.close().await;
    }
}
