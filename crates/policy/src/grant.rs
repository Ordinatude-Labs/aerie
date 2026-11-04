//! The signed, single-use approval grant.
//!
//! The hub signs a grant with its Ed25519 key. The agent verifies the
//! signature, the action hash, the expiry, and the single-use flag, then
//! consumes the nonce. A mismatch stops the action.
//!
//! The model, an agent, an API key, and an MCP server cannot create a grant,
//! because they do not hold the hub signing key.

use aerie_core::hash::{hex_encode, sha256_hex};
use aerie_core::{Nonce, Result, UserId};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::risk::RiskClass;

/// Returns the SHA-256 of an argument vector, in hex.
///
/// The parts are joined with one NUL byte. A NUL cannot appear inside an
/// argument, so two different vectors never hash the same input. The hub and
/// the agent both use this function, so a grant names one exact command.
#[must_use]
pub fn action_hash(argv: &[String]) -> String {
    let mut joined = Vec::new();
    for (index, part) in argv.iter().enumerate() {
        if index > 0 {
            joined.push(0);
        }
        joined.extend_from_slice(part.as_bytes());
    }
    sha256_hex(&joined)
}

/// Returns the argument vector that names one approved persistence change.
///
/// A persistence approval is bound to a path and to the SHA-256 of the content that was live
/// when it was issued, and nothing else. The pair is written as an argument vector so that it
/// goes through [`action_hash`] like every other approval: one hashing rule, one place that
/// can be wrong. The first part is a word a command cannot be, so a grant for a path and a
/// hash never verifies as a grant for a program called `persist-approve`.
#[must_use]
pub fn persist_argv(path: &str, live_hash: &str) -> Vec<String> {
    vec![
        "persist-approve".to_owned(),
        path.to_owned(),
        live_hash.to_owned(),
    ]
}

/// Signs the parts with the key and returns the hex HMAC-SHA256.
///
/// The parts are joined with one NUL byte, the same rule as
/// [`action_hash`], so two different lists never sign the same input. An
/// approval row uses the parts `(id, machine_id, action_hash, expires_at)`,
/// so a hand edit to any of them breaks the signature.
#[must_use]
pub fn sign(key: &[u8], parts: &[&str]) -> String {
    hex_encode(&crate::hmac::hmac_sha256(key, &joined(parts)))
}

/// Returns true only when `signature` is the signature of `parts` under `key`.
///
/// The comparison takes the same time for every well-formed signature, so a
/// caller cannot learn the expected value byte by byte.
#[must_use]
pub fn verify(key: &[u8], parts: &[&str], signature: &str) -> bool {
    let Some(provided) = decode_hex(signature) else {
        return false;
    };
    let expected = crate::hmac::hmac_sha256(key, &joined(parts));
    constant_time_eq(&expected, &provided)
}

/// Returns true when the two byte strings are equal.
///
/// Every byte is compared and the results are folded with `|`, so there is no
/// early return. A length difference returns false before the loop, because
/// there is no byte at the same index to compare.
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        difference |= a ^ b;
    }
    difference == 0
}

fn joined(parts: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            out.push(0);
        }
        out.extend_from_slice(part.as_bytes());
    }
    out
}

/// Checks that the approval rule allows this action.
///
/// An R2 or R3 action is allowed only when `grant` is present and its body
/// names the same action hash as `argv`. An R0 or R1 action needs no grant.
///
/// This function does not verify the signature. Call
/// [`ApprovalGrant::verify`] for that.
///
/// # Errors
///
/// Returns [`GrantError::Missing`] when the risk class needs a grant and none
/// is supplied, and [`GrantError::ActionMismatch`] when the grant is for
/// another argument vector.
pub fn approval_permits(
    risk: RiskClass,
    argv: &[String],
    grant: Option<&ApprovalGrant>,
) -> std::result::Result<(), GrantError> {
    if !risk.always_needs_approval() {
        return Ok(());
    }
    let Some(grant) = grant else {
        return Err(GrantError::Missing);
    };
    if grant.body.action_hash != action_hash(argv) {
        return Err(GrantError::ActionMismatch);
    }
    Ok(())
}

/// What is signed. The signature covers the canonical JSON of this struct.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GrantBody {
    /// The approval identifier in the hub database.
    pub approval_id: String,
    /// The machine that may run the action.
    ///
    /// The value is inside the signature, so a grant for one machine does not
    /// verify on another even though every agent holds the same public key.
    pub machine_id: String,
    /// The SHA-256 of the action descriptor, in hex.
    pub action_hash: String,
    /// The user who allowed the action.
    pub approver_user_id: UserId,
    /// The single-use value.
    pub nonce: Nonce,
    /// When the grant stops being valid, in Unix seconds.
    pub expires_at: i64,
    /// Always true. The field is explicit so a verifier must check it.
    pub single_use: bool,
}

/// A signed approval.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalGrant {
    /// The signed facts.
    pub body: GrantBody,
    /// The Ed25519 signature of the canonical body, in hex.
    pub signature: String,
    /// The hub key that signed the grant.
    pub key_id: String,
}

/// Why a grant was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GrantError {
    /// The grant has already been spent.
    AlreadyUsed,
    /// The risk class needs a grant and the caller supplied none.
    Missing,
    /// The grant is past its expiry.
    Expired,
    /// The grant belongs to another action.
    ActionMismatch,
    /// The signature does not verify under the pinned key.
    BadSignature,
    /// The grant is not marked single-use.
    NotSingleUse,
    /// The body cannot be written in canonical form.
    Malformed,
}

impl std::fmt::Display for GrantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::Missing => "the action needs an approval, and none was supplied",
            Self::Expired => "the grant expired",
            Self::ActionMismatch => "the grant is for another action",
            Self::BadSignature => "the grant signature is not valid",
            Self::NotSingleUse => "the grant is not single-use",
            Self::Malformed => "the grant body is malformed",
            Self::AlreadyUsed => "the grant has already been spent",
        };
        f.write_str(text)
    }
}

impl std::error::Error for GrantError {}

impl ApprovalGrant {
    /// Signs a grant body with the hub key.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Crypto`] when the body cannot be
    /// written in canonical form.
    pub fn sign(signing_key: &SigningKey, key_id: &str, body: GrantBody) -> Result<Self> {
        let bytes = canonical_body(&body)?;
        let signature: Signature = signing_key.sign(&bytes);
        Ok(Self {
            body,
            signature: hex_encode(&signature.to_bytes()),
            key_id: key_id.to_owned(),
        })
    }

    /// Verifies the grant for one action at one time.
    ///
    /// The caller checks the nonce against its consumed set after this call
    /// succeeds, and consumes it in the same transaction as the action.
    ///
    /// # Errors
    ///
    /// Returns [`GrantError`] when the grant is expired, belongs to another
    /// action, is not single-use, or has a bad signature.
    pub fn verify(
        &self,
        verifying_key: &VerifyingKey,
        action_hash: &str,
        now: i64,
    ) -> std::result::Result<(), GrantError> {
        if !self.body.single_use {
            return Err(GrantError::NotSingleUse);
        }
        if self.body.action_hash != action_hash {
            return Err(GrantError::ActionMismatch);
        }
        if self.body.expires_at <= now {
            return Err(GrantError::Expired);
        }
        self.verify_signature(verifying_key)
    }

    /// Verifies the signature alone, without checking the expiry or the action.
    ///
    /// A caller that holds a stored row rather than a live request uses this to
    /// prove that the facts it is about to send were not edited. Everything else
    /// a grant promises is checked by [`Self::verify`].
    ///
    /// # Errors
    ///
    /// Returns [`GrantError::BadSignature`] or [`GrantError::Malformed`].
    pub fn verify_signature(
        &self,
        verifying_key: &VerifyingKey,
    ) -> std::result::Result<(), GrantError> {
        let bytes = canonical_body(&self.body).map_err(|_| GrantError::Malformed)?;
        let signature_bytes = decode_hex(&self.signature).ok_or(GrantError::BadSignature)?;
        let signature =
            Signature::from_slice(&signature_bytes).map_err(|_| GrantError::BadSignature)?;
        verifying_key
            .verify(&bytes, &signature)
            .map_err(|_| GrantError::BadSignature)
    }

    /// Returns the nonce of this grant.
    ///
    /// The nonce is what a ledger records, so a caller that keeps its own
    /// ledger can refuse a repeat without holding the whole grant.
    #[must_use]
    pub fn nonce(&self) -> Nonce {
        self.body.nonce
    }

    /// Builds an unsigned grant. Tests and protocol fixtures use it.
    ///
    /// A real grant always comes from [`ApprovalGrant::sign`].
    #[doc(hidden)]
    #[must_use]
    pub fn unsigned_for_test(action_hash: &str, expires_at: i64) -> Self {
        Self {
            body: GrantBody {
                approval_id: "test".to_owned(),
                machine_id: "test".to_owned(),
                action_hash: action_hash.to_owned(),
                approver_user_id: UserId::new(),
                nonce: Nonce::new(),
                expires_at,
                single_use: true,
            },
            signature: "0".repeat(128),
            key_id: "test".to_owned(),
        }
    }
}

fn canonical_body(body: &GrantBody) -> Result<Vec<u8>> {
    let value = serde_json::to_value(body)
        .map_err(|e| aerie_core::AerieError::Crypto(format!("grant body: {e}")))?;
    aerie_core::canonical::to_canonical_bytes(&value)
        .map_err(|e| aerie_core::AerieError::Crypto(format!("grant body: {e}")))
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

/// Returns the SHA-256 of the canonical body, in hex.
///
/// The hub stores it with the audit row, so a re-signed grant with the same
/// body is detectable.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Crypto`] when the body cannot be written
/// in canonical form.
pub fn grant_body_sha256(body: &GrantBody) -> Result<String> {
    Ok(sha256_hex(&canonical_body(body)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::OsRng;

    fn signing_key() -> SigningKey {
        SigningKey::generate(&mut OsRng)
    }

    fn body(action_hash: &str, expires_at: i64) -> GrantBody {
        GrantBody {
            approval_id: "a1".to_owned(),
            machine_id: "m-1".to_owned(),
            action_hash: action_hash.to_owned(),
            approver_user_id: UserId::new(),
            nonce: Nonce::new(),
            expires_at,
            single_use: true,
        }
    }

    #[test]
    fn a_persistence_approval_names_one_path_and_one_hash() {
        let first = action_hash(&persist_argv("/etc/ssh/sshd_config", "aa"));
        let same = action_hash(&persist_argv("/etc/ssh/sshd_config", "aa"));
        let other_hash = action_hash(&persist_argv("/etc/ssh/sshd_config", "ab"));
        let other_path = action_hash(&persist_argv("/etc/cron.d/x", "aa"));
        assert_eq!(first, same, "the same pair must hash the same");
        assert_ne!(
            first, other_hash,
            "a different content needs a different approval"
        );
        assert_ne!(
            first, other_path,
            "a different path needs a different approval"
        );
        // The leading word keeps a persistence approval out of the space of commands:
        // no program is called this, and the policy bundle would classify it as unknown.
        assert_eq!(persist_argv("/a", "b")[0], "persist-approve");
    }

    #[test]
    fn valid_grant_verifies() {
        let key = signing_key();
        let grant = ApprovalGrant::sign(&key, "key1", body("abc", 100)).unwrap();
        assert!(grant.verify(&key.verifying_key(), "abc", 99).is_ok());
    }

    #[test]
    fn expired_grant_is_refused() {
        let key = signing_key();
        let grant = ApprovalGrant::sign(&key, "key1", body("abc", 100)).unwrap();
        assert_eq!(
            grant.verify(&key.verifying_key(), "abc", 100),
            Err(GrantError::Expired)
        );
    }

    #[test]
    fn grant_for_another_action_is_refused() {
        let key = signing_key();
        let grant = ApprovalGrant::sign(&key, "key1", body("abc", 100)).unwrap();
        assert_eq!(
            grant.verify(&key.verifying_key(), "def", 99),
            Err(GrantError::ActionMismatch)
        );
    }

    #[test]
    fn bad_signature_is_refused() {
        let key = signing_key();
        let other = signing_key();
        let grant = ApprovalGrant::sign(&key, "key1", body("abc", 100)).unwrap();
        assert_eq!(
            grant.verify(&other.verifying_key(), "abc", 99),
            Err(GrantError::BadSignature)
        );
    }

    #[test]
    fn tampered_body_is_refused() {
        let key = signing_key();
        let mut grant = ApprovalGrant::sign(&key, "key1", body("abc", 100)).unwrap();
        grant.body.expires_at = 10_000;
        assert_eq!(
            grant.verify(&key.verifying_key(), "abc", 99),
            Err(GrantError::BadSignature)
        );
    }

    #[test]
    fn non_single_use_grant_is_refused() {
        let key = signing_key();
        let mut facts = body("abc", 100);
        facts.single_use = false;
        let grant = ApprovalGrant::sign(&key, "key1", facts).unwrap();
        assert_eq!(
            grant.verify(&key.verifying_key(), "abc", 99),
            Err(GrantError::NotSingleUse)
        );
    }

    #[test]
    fn malformed_signature_hex_is_refused() {
        let key = signing_key();
        let mut grant = ApprovalGrant::sign(&key, "key1", body("abc", 100)).unwrap();
        grant.signature = "zz".to_owned();
        assert_eq!(
            grant.verify(&key.verifying_key(), "abc", 99),
            Err(GrantError::BadSignature)
        );
    }

    #[test]
    fn body_hash_is_stable() {
        let facts = body("abc", 100);
        assert_eq!(
            grant_body_sha256(&facts).unwrap(),
            grant_body_sha256(&facts).unwrap()
        );
    }

    #[test]
    fn grant_json_round_trips() {
        let key = signing_key();
        let grant = ApprovalGrant::sign(&key, "key1", body("abc", 100)).unwrap();
        let json = serde_json::to_string(&grant).unwrap();
        let back: ApprovalGrant = serde_json::from_str(&json).unwrap();
        assert_eq!(back, grant);
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_owned()).collect()
    }

    #[test]
    fn the_action_hash_covers_every_argument() {
        let base = action_hash(&argv(&["rm", "-rf", "/srv/app"]));
        assert_eq!(base.len(), 64);
        assert_eq!(base, action_hash(&argv(&["rm", "-rf", "/srv/app"])));
        assert_ne!(base, action_hash(&argv(&["rm", "-rf", "/srv/app2"])));
        assert_ne!(base, action_hash(&argv(&["rm", "-rf"])));
    }

    #[test]
    fn a_nul_join_keeps_the_parts_apart() {
        assert_ne!(
            action_hash(&argv(&["ab", "c"])),
            action_hash(&argv(&["a", "bc"]))
        );
    }

    #[test]
    fn an_r2_action_without_a_grant_is_refused() {
        let argv = argv(&["rm", "-rf", "/srv/app"]);
        assert_eq!(
            approval_permits(RiskClass::R2, &argv, None),
            Err(GrantError::Missing)
        );
        assert_eq!(
            approval_permits(RiskClass::R3, &argv, None),
            Err(GrantError::Missing)
        );
    }

    #[test]
    fn an_r2_action_with_a_matching_grant_is_allowed() {
        let argv = argv(&["rm", "-rf", "/srv/app"]);
        let hash = action_hash(&argv);
        let grant = ApprovalGrant::unsigned_for_test(&hash, 100);
        assert_eq!(approval_permits(RiskClass::R2, &argv, Some(&grant)), Ok(()));
    }

    #[test]
    fn a_grant_for_another_argv_is_refused() {
        let arguments = argv(&["rm", "-rf", "/srv/app"]);
        let other = action_hash(&argv(&["rm", "-rf", "/srv/other"]));
        let grant = ApprovalGrant::unsigned_for_test(&other, 100);
        assert_eq!(
            approval_permits(RiskClass::R2, &arguments, Some(&grant)),
            Err(GrantError::ActionMismatch)
        );
    }

    #[test]
    fn a_signed_row_verifies() {
        let key = b"a test key";
        let parts = ["id-1", "m-1", "abc", "100"];
        let signature = sign(key, &parts);
        assert!(verify(key, &parts, &signature));
    }

    #[test]
    fn a_changed_part_does_not_verify() {
        let key = b"a test key";
        let parts = ["id-1", "m-1", "abc", "100"];
        let signature = sign(key, &parts);
        let edited = ["id-1", "m-1", "abc", "200"];
        assert!(!verify(key, &edited, &signature));
        assert!(!verify(b"another key", &parts, &signature));
    }

    #[test]
    fn a_comparison_of_two_lengths_is_false() {
        assert!(!constant_time_eq(b"short", b"a longer value"));
        assert!(constant_time_eq(b"same", b"same"));
    }

    #[test]
    fn a_nul_separated_key_set_keeps_the_parts_apart() {
        assert_ne!(sign(b"k", &["ab", "c"]), sign(b"k", &["a", "bc"]));
    }

    #[test]
    fn an_r0_action_needs_no_grant() {
        assert_eq!(
            approval_permits(RiskClass::R0, &argv(&["ls"]), None),
            Ok(())
        );
        assert_eq!(
            approval_permits(RiskClass::R1, &argv(&["touch", "x"]), None),
            Ok(())
        );
    }
}

/// The set of grants that have been used, so a second use is refused.
///
/// [`ApprovalGrant::verify`] is a pure check: it answers "does this grant cover
/// this action, and is it in date". It cannot answer "has this grant been used",
/// because it holds no state. Single use needs a record, and this is the one the
/// policy layer offers.
///
/// The hub and the agent each keep their own record. The hub spends the approval
/// row in the same transaction that queues the job, and the agent keeps an
/// append-only file, so a grant cannot be spent twice from either side. A caller
/// that has neither spends its ledger here.
#[derive(Debug, Default)]
pub struct GrantLedger {
    used: std::collections::HashSet<Nonce>,
}

impl GrantLedger {
    /// Returns an empty ledger.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Verifies one grant and records it as used.
    ///
    /// The check and the record happen together, so a grant that verifies is
    /// spent by the same call.
    ///
    /// # Errors
    ///
    /// Returns [`GrantError::AlreadyUsed`] when the nonce is in the ledger, and
    /// every error that [`ApprovalGrant::verify`] returns.
    pub fn verify_once(
        &mut self,
        grant: &ApprovalGrant,
        verifying_key: &VerifyingKey,
        action_hash: &str,
        now: i64,
    ) -> std::result::Result<(), GrantError> {
        if self.used.contains(&grant.nonce()) {
            return Err(GrantError::AlreadyUsed);
        }
        grant.verify(verifying_key, action_hash, now)?;
        self.used.insert(grant.nonce());
        Ok(())
    }

    /// Returns how many grants the ledger has spent.
    #[must_use]
    pub fn len(&self) -> usize {
        self.used.len()
    }

    /// Returns true when no grant has been spent.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.used.is_empty()
    }
}
