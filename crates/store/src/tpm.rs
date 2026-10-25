//! The TPM 2.0 unlock backend.
//!
//! The master key is sealed to the TPM. The sealed blob lives in
//! `key_envelopes`; the plaintext key never touches the disk.
//!
//! The parent is a primary storage key under the owner hierarchy, created from
//! a fixed template. A TPM primary key is deterministic for the same template
//! and the same hierarchy seed, so the sealed blob loads again after a reboot
//! without storing the parent.
//!
//! Build and test inside `devcontainer/tpm`, which supplies the TSS 2.0
//! libraries and a software TPM.

use aerie_core::hash::hex_encode;
use aerie_core::{AerieError, Result, now_unix};
use sqlx::{Row, SqlitePool};
use tss_esapi::Context;
use tss_esapi::attributes::ObjectAttributesBuilder;
use tss_esapi::constants::SessionType;
use tss_esapi::handles::ObjectHandle;
use tss_esapi::interface_types::algorithm::{HashingAlgorithm, PublicAlgorithm};
use tss_esapi::interface_types::key_bits::RsaKeyBits;
use tss_esapi::interface_types::resource_handles::Hierarchy;
use tss_esapi::interface_types::session_handles::{AuthSession, PolicySession};
use tss_esapi::structures::{
    Digest, KeyedHashScheme, PcrSelectionList, PcrSelectionListBuilder, Private, Public,
    PublicBuilder, PublicKeyedHashParameters, PublicRsaParametersBuilder, SensitiveData,
    SymmetricDefinition, SymmetricDefinitionObject,
};
use tss_esapi::tcti_ldr::TctiNameConf;
use tss_esapi::traits::{Marshall, UnMarshall};

/// The environment variable that names the TCTI.
pub const TCTI_ENV: &str = "TSS2_TCTI";

/// The default TCTI for a hardware TPM.
pub const DEFAULT_TCTI: &str = "device:/dev/tpmrm0";

/// The sealed blob, as stored.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SealedBlob {
    /// The marshalled private part, in hex.
    pub private_hex: String,
    /// The marshalled public part, in hex.
    pub public_hex: String,
}

/// Returns the TCTI configuration from the environment.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the variable names an unsupported TCTI.
fn tcti() -> Result<TctiNameConf> {
    let text = std::env::var(TCTI_ENV).unwrap_or_else(|_| DEFAULT_TCTI.to_owned());
    tcti_from(&text)
}

/// Parses a TCTI name and configuration.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the text is not a supported TCTI.
pub fn tcti_from(text: &str) -> Result<TctiNameConf> {
    text.parse::<TctiNameConf>().map_err(|error| {
        AerieError::Config(format!("{TCTI_ENV}={text} is not a usable TCTI: {error:?}"))
    })
}

fn context() -> Result<Context> {
    let configuration = tcti()?;
    Context::new(configuration).map_err(|error| {
        AerieError::Config(format!(
            "cannot open a TPM 2.0 context: {error}; set {TCTI_ENV} to device:<path> or swtpm:host=<host>,port=<port>"
        ))
    })
}

/// The PCR that the sealed blob is bound to.
///
/// PCR 7 holds the secure-boot state. It is stable across a normal reboot and
/// changes when the boot chain changes, which is the point: a changed boot
/// state cannot unseal the key.
pub const POLICY_PCR_SLOTS: [tss_esapi::structures::PcrSlot; 1] =
    [tss_esapi::structures::PcrSlot::Slot7];

/// Builds the PCR selection list that the policy covers.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the TPM refuses the selection.
fn pcr_selection() -> Result<PcrSelectionList> {
    PcrSelectionListBuilder::new()
        .with_selection(HashingAlgorithm::Sha256, &POLICY_PCR_SLOTS)
        .build()
        .map_err(|error| AerieError::Crypto(format!("PCR selection: {error}")))
}

/// Returns the policy digest for the current selection.
///
/// The digest depends on the selection only, not on the PCR values. The TPM
/// compares the digest with the live PCR values when the policy is used.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the TPM refuses the trial session.
fn policy_digest(context: &mut Context) -> Result<Digest> {
    let selection = pcr_selection()?;
    let session = context
        .start_auth_session(
            None,
            None,
            None,
            SessionType::Trial,
            SymmetricDefinition::AES_128_CFB,
            HashingAlgorithm::Sha256,
        )
        .map_err(|error| AerieError::Crypto(format!("trial policy session: {error}")))?;
    let Some(AuthSession::PolicySession(policy)) = session else {
        return Err(AerieError::Crypto(
            "the TPM did not return a policy session".to_owned(),
        ));
    };
    let digest = context
        .policy_pcr(policy, Digest::default(), selection)
        .and_then(|()| context.policy_get_digest(policy));
    context
        .flush_context(tss_esapi::handles::SessionHandle::from(policy).into())
        .map_err(|error| AerieError::Crypto(format!("flush trial session: {error}")))?;
    digest.map_err(|error| AerieError::Crypto(format!("policy digest: {error}")))
}

/// Opens a policy session that satisfies the PCR policy.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the TPM refuses the session.
fn policy_session(context: &mut Context) -> Result<PolicySession> {
    let selection = pcr_selection()?;
    let session = context
        .start_auth_session(
            None,
            None,
            None,
            SessionType::Policy,
            SymmetricDefinition::AES_128_CFB,
            HashingAlgorithm::Sha256,
        )
        .map_err(|error| AerieError::Crypto(format!("policy session: {error}")))?;
    let Some(AuthSession::PolicySession(policy)) = session else {
        return Err(AerieError::Crypto(
            "the TPM did not return a policy session".to_owned(),
        ));
    };
    context
        .policy_pcr(policy, Digest::default(), selection)
        .map_err(|error| AerieError::Crypto(format!("policy PCR: {error}")))?;
    Ok(policy)
}

/// Builds the primary storage key template.
///
/// The template is fixed, so the primary key is the same on every start.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the TPM refuses the template.
fn primary_template() -> Result<Public> {
    let attributes = ObjectAttributesBuilder::new()
        .with_fixed_tpm(true)
        .with_fixed_parent(true)
        .with_sensitive_data_origin(true)
        .with_user_with_auth(true)
        .with_restricted(true)
        .with_decrypt(true)
        .build()
        .map_err(|error| AerieError::Crypto(format!("primary attributes: {error}")))?;
    let parameters = PublicRsaParametersBuilder::new_restricted_decryption_key(
        SymmetricDefinitionObject::AES_128_CFB,
        RsaKeyBits::Rsa2048,
        Default::default(),
    )
    .build()
    .map_err(|error| AerieError::Crypto(format!("primary parameters: {error}")))?;
    PublicBuilder::new()
        .with_public_algorithm(PublicAlgorithm::Rsa)
        .with_name_hashing_algorithm(HashingAlgorithm::Sha256)
        .with_object_attributes(attributes)
        .with_rsa_parameters(parameters)
        .with_rsa_unique_identifier(Default::default())
        .build()
        .map_err(|error| AerieError::Crypto(format!("primary template: {error}")))
}

/// Builds the sealed object template.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the TPM refuses the template.
fn sealed_template(policy: Digest) -> Result<Public> {
    let attributes = ObjectAttributesBuilder::new()
        .with_fixed_tpm(true)
        .with_fixed_parent(true)
        // `user_with_auth` stays clear on purpose. With it clear, the USER role
        // is governed by `auth_policy`, so an unseal without a policy session
        // fails. With it set, a plain password would open the object and the
        // PCR policy would not apply to `unseal`.
        .build()
        .map_err(|error| AerieError::Crypto(format!("sealed attributes: {error}")))?;
    PublicBuilder::new()
        .with_public_algorithm(PublicAlgorithm::KeyedHash)
        .with_name_hashing_algorithm(HashingAlgorithm::Sha256)
        .with_object_attributes(attributes)
        .with_auth_policy(policy)
        .with_keyed_hash_parameters(PublicKeyedHashParameters::new(KeyedHashScheme::Null))
        .with_keyed_hash_unique_identifier(Default::default())
        .build()
        .map_err(|error| AerieError::Crypto(format!("sealed template: {error}")))
}

/// Seals the master key to the TPM and returns the blob to store.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the TPM refuses any step, and
/// [`AerieError::Config`] when no TPM is reachable.
pub fn seal(master: &[u8; 32]) -> Result<SealedBlob> {
    let mut context = context()?;
    let primary = primary_template()?;
    let sealed = sealed_template(policy_digest(&mut context)?)?;
    let sensitive = SensitiveData::try_from(master.to_vec())
        .map_err(|error| AerieError::Crypto(format!("sealed data: {error}")))?;

    let result = context.execute_with_nullauth_session(|context| {
        let parent = context.create_primary(Hierarchy::Owner, primary, None, None, None, None)?;
        let created =
            context.create(parent.key_handle, sealed, None, Some(sensitive), None, None)?;
        let private_hex = hex_encode(created.out_private.value());
        let public_hex = hex_encode(&created.out_public.marshall()?);
        context.flush_context(parent.key_handle.into())?;
        Ok::<SealedBlob, tss_esapi::Error>(SealedBlob {
            private_hex,
            public_hex,
        })
    });
    result.map_err(|error| {
        AerieError::Crypto(format!("the TPM refused to seal the master key: {error}"))
    })
}

/// Unseals the master key from a stored blob.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the blob is malformed or the TPM refuses
/// the unseal, and [`AerieError::Config`] when no TPM is reachable.
pub fn unseal(blob: &SealedBlob) -> Result<[u8; 32]> {
    let private_bytes = decode_hex(&blob.private_hex)
        .ok_or_else(|| AerieError::Crypto("sealed private part is not hex".to_owned()))?;
    let public_bytes = decode_hex(&blob.public_hex)
        .ok_or_else(|| AerieError::Crypto("sealed public part is not hex".to_owned()))?;
    let private = Private::try_from(private_bytes)
        .map_err(|error| AerieError::Crypto(format!("sealed private part: {error}")))?;
    let public = Public::unmarshall(&public_bytes)
        .map_err(|error| AerieError::Crypto(format!("sealed public part: {error}")))?;
    let primary = primary_template()?;
    let mut context = context()?;
    let policy = policy_session(&mut context)?;

    let result = context
        .execute_with_nullauth_session(|context| {
            let parent =
                context.create_primary(Hierarchy::Owner, primary, None, None, None, None)?;
            let loaded = context.load(parent.key_handle, private, public)?;
            // The sealed object needs the policy session, not a password.
            context.set_sessions((Some(AuthSession::PolicySession(policy)), None, None));
            let unsealed = context.unseal(ObjectHandle::from(loaded))?;
            context.flush_context(loaded.into())?;
            context.flush_context(parent.key_handle.into())?;
            Ok::<Vec<u8>, tss_esapi::Error>(unsealed.value().to_vec())
        })
        .and_then(|bytes| {
            context.clear_sessions();
            Ok(bytes)
        });
    let bytes = result.map_err(|error| {
        AerieError::Crypto(format!(
            "the TPM refused to unseal, which also happens when the PCR policy does not match: {error}"
        ))
    })?;
    let key: [u8; 32] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| AerieError::Crypto("the unsealed key is not 32 bytes".to_owned()))?;
    Ok(key)
}

/// Returns a description of the reachable TPM, for the doctor.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when no TPM is reachable.
pub fn describe() -> Result<String> {
    let mut context = context()?;
    context
        .execute_with_nullauth_session(|context| {
            let random = context.get_random(8)?;
            Ok::<String, tss_esapi::Error>(format!(
                "TPM 2.0 reachable through {}; {} random bytes returned",
                std::env::var(TCTI_ENV).unwrap_or_else(|_| DEFAULT_TCTI.to_owned()),
                random.len()
            ))
        })
        .map_err(|error| AerieError::Config(format!("TPM self-check failed: {error}")))
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(text.len() / 2);
    let mut index = 0;
    while index < bytes.len() {
        let high = (bytes[index] as char).to_digit(16)?;
        let low = (bytes[index + 1] as char).to_digit(16)?;
        out.push(u8::try_from(high * 16 + low).ok()?);
        index += 2;
    }
    Some(out)
}

/// Stores a TPM envelope that seals the master key to this TPM.
///
/// The envelope holds the two marshalled parts of the sealed object. The parent
/// key is recreated from the fixed template at unlock time, so nothing else is
/// stored.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the seal fails and
/// [`AerieError::Storage`] when the insert fails.
pub async fn enrol_tpm(pool: &SqlitePool, master: &[u8; 32], label: &str) -> Result<i64> {
    let blob = seal(master)?;
    let result = sqlx::query(
        "INSERT INTO key_envelopes \
         (method, label, kdf, kdf_params, salt_hex, wrapped_key, verifier, created_at) \
         VALUES ('tpm', ?, 'none', '', '', ?, '', ?)",
    )
    .bind(label)
    .bind(format!("{}|{}", blob.private_hex, blob.public_hex))
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(result.last_insert_rowid())
}

/// Returns true when a TPM envelope exists.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn has_tpm(pool: &SqlitePool) -> Result<bool> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM key_envelopes WHERE method = 'tpm' AND revoked_at IS NULL",
    )
    .fetch_one(pool)
    .await?;
    Ok(count > 0)
}

/// Unseals the master key from the newest live TPM envelope.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no envelope exists,
/// [`AerieError::Invalid`] when the stored form is malformed, and
/// [`AerieError::Crypto`] when the TPM refuses the unseal.
pub async fn unlock_tpm(pool: &SqlitePool) -> Result<[u8; 32]> {
    let row = sqlx::query(
        "SELECT wrapped_key FROM key_envelopes \
         WHERE method = 'tpm' AND revoked_at IS NULL ORDER BY id DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AerieError::NotFound("tpm envelope".to_owned()))?;
    let wrapped: String = row.try_get("wrapped_key")?;
    let (private_hex, public_hex) = wrapped
        .split_once('|')
        .ok_or_else(|| AerieError::Invalid("the TPM envelope is not private|public".to_owned()))?;
    let master = unseal(&SealedBlob {
        private_hex: private_hex.to_owned(),
        public_hex: public_hex.to_owned(),
    })?;
    sqlx::query(
        "UPDATE key_envelopes SET last_used_at = ? WHERE method = 'tpm' AND revoked_at IS NULL",
    )
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(master)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A TPM has a small number of transient object and session slots. Run one
    /// test at a time, or a parallel test run exhausts them and the TPM returns
    /// `TPM_RC_OBJECT_MEMORY`.
    ///
    /// An async mutex lets a synchronous test hold the guard with
    /// `blocking_lock` and an async test hold it across an `await` without
    /// tripping `clippy::await_holding_lock`.
    static TPM_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    // These tests need a TPM. Run them inside devcontainer/tpm.
    #[test]
    fn a_sealed_key_unseals_to_the_same_bytes() {
        let _guard = TPM_LOCK.blocking_lock();
        let master = [0x5au8; 32];
        let blob = seal(&master).expect("seal");
        assert_ne!(blob.private_hex, blob.public_hex);
        assert_eq!(unseal(&blob).expect("unseal"), master);
    }

    #[test]
    fn the_blob_does_not_hold_the_key_in_clear() {
        let _guard = TPM_LOCK.blocking_lock();
        let master = [0x5au8; 32];
        let blob = seal(&master).expect("seal");
        assert!(!blob.private_hex.contains(&hex_encode(&master)));
        assert!(!blob.public_hex.contains(&hex_encode(&master)));
    }

    #[test]
    fn a_tampered_public_part_is_refused() {
        let _guard = TPM_LOCK.blocking_lock();
        let master = [0x11u8; 32];
        let mut blob = seal(&master).expect("seal");
        blob.public_hex = "00".repeat(8);
        assert!(unseal(&blob).is_err());
    }

    #[test]
    fn a_tampered_private_part_is_refused() {
        let _guard = TPM_LOCK.blocking_lock();
        let master = [0x22u8; 32];
        let mut blob = seal(&master).expect("seal");
        let mut bytes = decode_hex(&blob.private_hex).expect("hex");
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        blob.private_hex = hex_encode(&bytes);
        assert!(unseal(&blob).is_err());
    }

    #[test]
    fn a_bad_tcti_is_a_configuration_error() {
        let error = tcti_from("nonsense:port=none").unwrap_err();
        assert!(matches!(error, AerieError::Config(_)));
        assert!(error.to_string().contains(TCTI_ENV));
    }

    #[test]
    fn the_device_and_swtpm_tctis_parse() {
        for text in ["device:/dev/tpmrm0", "swtpm:host=127.0.0.1,port=2321"] {
            assert!(tcti_from(text).is_ok(), "{text}");
        }
    }

    #[tokio::test]
    async fn enrol_then_unlock_through_the_database() {
        let _guard = TPM_LOCK.lock().await;
        let store = crate::pool::Store::open_memory().await.unwrap();
        let master = [0x7eu8; 32];
        let id = enrol_tpm(store.pool(), &master, "this machine")
            .await
            .unwrap();
        assert!(id > 0);
        assert!(has_tpm(store.pool()).await.unwrap());
        assert_eq!(unlock_tpm(store.pool()).await.unwrap(), master);
        store.close().await;
    }

    #[tokio::test]
    async fn unlock_without_an_envelope_is_an_error() {
        let store = crate::pool::Store::open_memory().await.unwrap();
        assert!(!has_tpm(store.pool()).await.unwrap());
        assert!(unlock_tpm(store.pool()).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn a_malformed_envelope_is_refused() {
        let store = crate::pool::Store::open_memory().await.unwrap();
        sqlx::query(
            "INSERT INTO key_envelopes (method, label, kdf, kdf_params, salt_hex, wrapped_key, verifier, created_at) \
             VALUES ('tpm', 'bad', 'none', '', '', 'nopipe', '', 0)",
        )
        .execute(store.pool())
        .await
        .unwrap();
        assert!(unlock_tpm(store.pool()).await.is_err());
        store.close().await;
    }

    #[test]
    fn the_tpm_describes_itself() {
        let _guard = TPM_LOCK.blocking_lock();
        let summary = describe().expect("a TPM must be reachable in this container");
        assert!(summary.contains("TPM 2.0"));
    }
}
