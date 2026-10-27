//! Immutable audit export with a signed manifest.
//!
//! An export is two files: a body of one JSON object per line, in identifier
//! order, and a manifest that names the range, the hash of the body, and the
//! head of the chain. The manifest is signed with an HMAC-SHA256 key derived from
//! the master key, so a reader who holds the same master key can tell an
//! unchanged export from an edited one, and a reader who does not can still
//! compare the body hash by hand against a value recorded elsewhere.
//!
//! The chain is checked twice on purpose. The body is verified against its own
//! hashes before it is written, and the manifest carries the head hash, so an
//! export that is trimmed at the end fails the manifest check even though every
//! remaining row still links to the one before it.

use aerie_core::{AerieError, Result};
use aerie_store::audit::AuditRow;
use aerie_store::secret_store::MasterKey;
use serde::{Deserialize, Serialize};

/// The salt for the export manifest key.
const SALT: &[u8] = b"aerie audit export";
/// The label for the export manifest key.
const INFO: &[u8] = b"audit-export-manifest-v1";

/// The manifest that travels with an export.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// The first row identifier in the body.
    pub from_id: i64,
    /// The last row identifier in the body.
    pub to_id: i64,
    /// How many rows the body holds.
    pub count: i64,
    /// The hash that the first row links to.
    pub from_prev_hash: String,
    /// The hash of the last row, which is the head of the chain as exported.
    pub head_hash: String,
    /// The SHA-256 of the body file, in hex.
    pub body_sha256: String,
    /// When the export was made, in Unix seconds.
    pub exported_at: i64,
    /// The HMAC-SHA256 of the fields above, in hex.
    pub signature: String,
}

impl Manifest {
    /// Returns the parts that the signature covers, in order.
    fn signed_parts(&self) -> [String; 7] {
        [
            self.from_id.to_string(),
            self.to_id.to_string(),
            self.count.to_string(),
            self.from_prev_hash.clone(),
            self.head_hash.clone(),
            self.body_sha256.clone(),
            self.exported_at.to_string(),
        ]
    }
}

/// Derives the manifest key from the master key.
#[must_use]
pub fn derive_key(master: &MasterKey) -> [u8; aerie_store::kdf::KEY_LEN] {
    aerie_store::kdf::expand_sha256_32(SALT, INFO, master.expose())
}

/// Renders the body of an export: one JSON object per line.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a row cannot be written as JSON.
pub fn body(rows: &[AuditRow]) -> Result<String> {
    let mut out = String::new();
    for row in rows {
        let line = serde_json::to_string(row)
            .map_err(|e| AerieError::Invalid(format!("audit row {}: {e}", row.id)))?;
        out.push_str(&line);
        out.push('\n');
    }
    Ok(out)
}

/// Builds the manifest for a body.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body holds no rows. An export of
/// nothing is a mistake in a runbook, so it is refused instead of written.
pub fn manifest(rows: &[AuditRow], body_text: &str, master: &MasterKey) -> Result<Manifest> {
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
        return Err(AerieError::Invalid(
            "an export of no rows has nothing to sign".to_owned(),
        ));
    };
    let mut manifest = Manifest {
        from_id: first.id,
        to_id: last.id,
        count: i64::try_from(rows.len()).unwrap_or(i64::MAX),
        from_prev_hash: first.prev_hash.clone(),
        head_hash: last.hash.clone(),
        body_sha256: aerie_core::hash::sha256_hex(body_text.as_bytes()),
        exported_at: aerie_core::now_unix(),
        signature: String::new(),
    };
    let key = derive_key(master);
    let parts = manifest.signed_parts();
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    manifest.signature = aerie_policy::grant::sign(&key, &refs);
    Ok(manifest)
}

/// Checks an export body against a manifest.
///
/// Returns the number of rows that were checked.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body is not an export, when a count
/// or an identifier disagrees with the manifest, or when the signature or the
/// body hash does not match.
pub fn verify(body_text: &str, manifest: &Manifest, master: &MasterKey) -> Result<i64> {
    let key = derive_key(master);
    let parts = manifest.signed_parts();
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    if !aerie_policy::grant::verify(&key, &refs, &manifest.signature) {
        return Err(AerieError::Invalid(
            "the manifest signature does not match its own fields".to_owned(),
        ));
    }
    let actual = aerie_core::hash::sha256_hex(body_text.as_bytes());
    if actual != manifest.body_sha256 {
        return Err(AerieError::Invalid(format!(
            "the body hash is {actual} and the manifest names {}",
            manifest.body_sha256
        )));
    }

    let mut rows = Vec::new();
    for (index, line) in body_text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let row: AuditRow = serde_json::from_str(line).map_err(|e| {
            AerieError::Invalid(format!(
                "the body line {} is not an audit row: {e}",
                index + 1
            ))
        })?;
        rows.push(row);
    }
    if i64::try_from(rows.len()).unwrap_or(i64::MAX) != manifest.count {
        return Err(AerieError::Invalid(format!(
            "the body holds {} rows and the manifest names {}",
            rows.len(),
            manifest.count
        )));
    }
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
        return Err(AerieError::Invalid("the body holds no rows".to_owned()));
    };
    if first.id != manifest.from_id || last.id != manifest.to_id {
        return Err(AerieError::Invalid(format!(
            "the body runs from {} to {} and the manifest names {} to {}",
            first.id, last.id, manifest.from_id, manifest.to_id
        )));
    }
    if first.prev_hash != manifest.from_prev_hash || last.hash != manifest.head_hash {
        return Err(AerieError::Invalid(
            "the body does not end at the hash the manifest names".to_owned(),
        ));
    }
    aerie_store::audit::check_rows(&rows, &manifest.from_prev_hash)?;
    Ok(manifest.count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    fn master() -> MasterKey {
        MasterKey::from_bytes([11u8; 32])
    }

    /// Builds a store with a few audit rows and returns them.
    async fn rows(store: &Store) -> Vec<AuditRow> {
        for index in 0..3 {
            aerie_store::audit::append_audit(
                store.pool(),
                None,
                None,
                "test.action",
                &serde_json::json!({ "index": index }),
            )
            .await
            .unwrap();
        }
        aerie_store::audit::rows_after(store.pool(), 0, 100)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn an_export_round_trips_and_names_its_range() {
        let store = Store::open_memory().await.unwrap();
        let rows = rows(&store).await;
        let text = body(&rows).unwrap();
        let manifest = manifest(&rows, &text, &master()).unwrap();
        assert_eq!(manifest.count, 3);
        assert_eq!(manifest.from_id, 1);
        assert_eq!(manifest.to_id, 3);
        assert_eq!(verify(&text, &manifest, &master()).unwrap(), 3);
        store.close().await;
    }

    #[tokio::test]
    async fn an_edited_row_is_refused() {
        let store = Store::open_memory().await.unwrap();
        let rows = rows(&store).await;
        let text = body(&rows).unwrap();
        let manifest = manifest(&rows, &text, &master()).unwrap();
        let edited = text.replacen("\"action\":\"test.action\"", "\"action\":\"test.other\"", 1);
        let error = verify(&edited, &manifest, &master()).unwrap_err();
        assert!(
            error.to_string().contains("body hash"),
            "the edited body was accepted: {error}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_trimmed_export_is_refused() {
        let store = Store::open_memory().await.unwrap();
        let rows = rows(&store).await;
        let text = body(&rows).unwrap();
        let manifest = manifest(&rows, &text, &master()).unwrap();
        let trimmed: String = text
            .lines()
            .take(2)
            .map(|line| format!("{line}\n"))
            .collect();
        let error = verify(&trimmed, &manifest, &master()).unwrap_err();
        assert!(
            error.to_string().contains("hash"),
            "a trimmed export was accepted: {error}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_manifest_edited_to_match_a_trimmed_export_is_refused() {
        let store = Store::open_memory().await.unwrap();
        let rows = rows(&store).await;
        let text = body(&rows).unwrap();
        let mut manifest = manifest(&rows, &text, &master()).unwrap();
        let trimmed: String = text
            .lines()
            .take(2)
            .map(|line| format!("{line}\n"))
            .collect();
        // An attacker with the body and the manifest but not the key edits the
        // manifest to describe the shorter body.
        manifest.count = 2;
        manifest.to_id = 2;
        manifest.head_hash = rows[1].hash.clone();
        manifest.body_sha256 = aerie_core::hash::sha256_hex(trimmed.as_bytes());
        let error = verify(&trimmed, &manifest, &master()).unwrap_err();
        assert!(
            error.to_string().contains("signature"),
            "an edited manifest was accepted: {error}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn another_master_key_cannot_verify_the_export() {
        let store = Store::open_memory().await.unwrap();
        let rows = rows(&store).await;
        let text = body(&rows).unwrap();
        let manifest = manifest(&rows, &text, &master()).unwrap();
        let error = verify(&text, &manifest, &MasterKey::from_bytes([12u8; 32])).unwrap_err();
        assert!(error.to_string().contains("signature"), "{error}");
        store.close().await;
    }

    #[tokio::test]
    async fn an_export_of_nothing_is_refused() {
        let store = Store::open_memory().await.unwrap();
        let error = manifest(&[], "", &master()).unwrap_err();
        assert_eq!(error.code(), "invalid");
        store.close().await;
    }

    #[tokio::test]
    async fn a_second_export_continues_where_the_first_ended() {
        let store = Store::open_memory().await.unwrap();
        let first = rows(&store).await;
        aerie_store::audit::append_audit(
            store.pool(),
            None,
            None,
            "test.later",
            &serde_json::json!({}),
        )
        .await
        .unwrap();
        let rest = aerie_store::audit::rows_after(store.pool(), first.last().unwrap().id, 100)
            .await
            .unwrap();
        assert_eq!(rest.len(), 1, "the cursor re-exported a row");
        assert_eq!(rest[0].prev_hash, first.last().unwrap().hash);
        store.close().await;
    }
}
