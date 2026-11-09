//! Owner-signed acceptance criteria.
//!
//! A criterion is a testable statement with a stable identifier, a positive
//! case, and a negative case. The owner signs the whole set of one project,
//! and the signature covers a content hash of the set. A change to any
//! criterion changes the hash, so work that was built against the old set is
//! stale.
//!
//! Only the owner can change the set. A bot reports a gap and never writes a
//! criterion.
//!
//! # Content hash
//!
//! [`criteria_hash`] reads the criteria of one project in identifier order and
//! hashes their canonical JSON form with SHA-256. The form holds the
//! identifier, the text, the positive case, and the negative case. Key order,
//! whitespace, and row insertion order do not affect the result.
//!
//! # Signature
//!
//! [`sign_criteria`] signs the hash with an HMAC-SHA256 key that it derives
//! from the master key. The derivation uses its own label, so a criteria
//! signature and an approval signature never share a key. [`verify_criteria`]
//! checks the signature of the stored hash and fails closed when it does not
//! match.

use aerie_core::canonical::canonical_sha256_hex;
use aerie_core::{AerieError, Result, now_unix};
use serde_json::{Value, json};
use sqlx::{AnyPool, Row};

use crate::kdf::{KEY_LEN, expand_sha256_32};
use crate::secret_store::MasterKey;

/// One acceptance criterion.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Criterion {
    /// The stable criterion identifier, for example `AC-LOBBY-007`.
    pub id: String,
    /// The project that owns the criterion.
    pub project: String,
    /// The short, testable statement.
    pub text: String,
    /// The case that must pass.
    pub positive_case: String,
    /// The case that must fail.
    pub negative_case: String,
    /// When the criterion was added, in Unix seconds.
    pub created_at: i64,
}

/// One signed criteria set.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CriteriaSet {
    /// The project that owns the set.
    pub project: String,
    /// The hash of the set at signing time, in hex.
    pub criteria_hash: String,
    /// The HMAC-SHA256 signature of the hash, in hex.
    pub signature: String,
    /// The user who signed the set.
    pub signer: String,
    /// When the set was signed, in Unix seconds.
    pub signed_at: i64,
}

/// The columns that [`Criterion`] needs, in the order of [`criterion_from_row`].
const COLUMNS: &str = "id, project, text, positive_case, negative_case, created_at";

fn criterion_from_row(row: &sqlx::any::AnyRow) -> Result<Criterion> {
    Ok(Criterion {
        id: row.try_get("id")?,
        project: row.try_get("project")?,
        text: row.try_get("text")?,
        positive_case: row.try_get("positive_case")?,
        negative_case: row.try_get("negative_case")?,
        created_at: row.try_get("created_at")?,
    })
}

/// Adds one criterion to a project.
///
/// The identifier is the key, so a second call with the same identifier is
/// refused and the stored criterion stays unchanged.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a field is empty or the identifier
/// already exists, and [`AerieError::Storage`] when the insert fails.
pub async fn add_criterion(
    pool: &AnyPool,
    project: &str,
    id: &str,
    text: &str,
    positive_case: &str,
    negative_case: &str,
) -> Result<()> {
    if project.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a criterion needs a project".to_owned(),
        ));
    }
    if id.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a criterion needs an identifier".to_owned(),
        ));
    }
    if text.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a criterion needs a statement".to_owned(),
        ));
    }
    if positive_case.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a criterion needs a positive case".to_owned(),
        ));
    }
    if negative_case.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a criterion needs a negative case".to_owned(),
        ));
    }
    let result = sqlx::query(
        "INSERT INTO acceptance_criteria \
             (id, project, text, positive_case, negative_case, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(id)
    .bind(project)
    .bind(text)
    .bind(positive_case)
    .bind(negative_case)
    .bind(now_unix())
    .execute(pool)
    .await?;
    if result.rows_affected() == 0 {
        return Err(AerieError::Invalid(format!(
            "criterion {id} already exists"
        )));
    }
    Ok(())
}

/// Lists the criteria of one project, in identifier order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list_criteria(pool: &AnyPool, project: &str) -> Result<Vec<Criterion>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM acceptance_criteria WHERE project = $1 ORDER BY id ASC"
    )))
    .bind(project)
    .fetch_all(pool)
    .await?;
    rows.iter().map(criterion_from_row).collect()
}

/// Returns the content hash of the criteria set of one project.
///
/// The hash covers the identifier, the text, the positive case, and the
/// negative case of every criterion in the project. The criteria are read in
/// identifier order, so the hash does not change when a row is inserted again
/// in another order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails, and
/// [`AerieError::Invalid`] when a value cannot be written as canonical JSON.
pub async fn criteria_hash(pool: &AnyPool, project: &str) -> Result<String> {
    let rows = sqlx::query(
        "SELECT id, text, positive_case, negative_case FROM acceptance_criteria \
         WHERE project = $1 ORDER BY id ASC",
    )
    .bind(project)
    .fetch_all(pool)
    .await?;
    let mut criteria = Vec::with_capacity(rows.len());
    for row in rows {
        criteria.push(json!({
            "id": row.try_get::<String, _>("id")?,
            "text": row.try_get::<String, _>("text")?,
            "positive_case": row.try_get::<String, _>("positive_case")?,
            "negative_case": row.try_get::<String, _>("negative_case")?,
        }));
    }
    canonical_sha256_hex(&Value::Array(criteria))
}

/// Derives the criteria signing key from the master key.
///
/// The derivation is HKDF-SHA256 with its own label, so the criteria key and
/// the approval key are independent.
fn derive_signing_key(master: &MasterKey) -> [u8; KEY_LEN] {
    expand_sha256_32(
        b"aerie criteria signature",
        b"criteria-set-hmac-v1",
        master.expose(),
    )
}

/// Signs the current criteria set of one project and returns its hash.
///
/// The named account signs the hash, and the signature covers the hash only. The
/// row replaces an earlier signature for the same project, so the newest set is
/// the valid one.
///
/// The signer is a parameter rather than "the owner" because an installation can
/// hold several accounts now, and a record that says the oldest account signed
/// everything is a record that cannot be used to ask who approved a change.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails, and
/// [`AerieError::Invalid`] when a value cannot be written as canonical JSON.
pub async fn sign_criteria(
    pool: &AnyPool,
    master_key: &MasterKey,
    project: &str,
    signer: &str,
) -> Result<String> {
    let hash = criteria_hash(pool, project).await?;
    let key = derive_signing_key(master_key);
    let signature = aerie_policy::grant::sign(&key, &[hash.as_str()]);
    sqlx::query(
        "INSERT INTO criteria_sets (project, criteria_hash, signature, signer, signed_at) \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (project) DO UPDATE SET \
             criteria_hash = excluded.criteria_hash, \
             signature = excluded.signature, \
             signer = excluded.signer, \
             signed_at = excluded.signed_at",
    )
    .bind(project)
    .bind(&hash)
    .bind(&signature)
    .bind(signer)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(hash)
}

/// Returns the signed criteria set of one project.
///
/// Returns `None` when the project has no signed set. A stored signature that
/// does not verify is an error, so a hand edit to the row stops the caller.
/// The stored hash may differ from the current hash; that is the stale
/// condition, and the caller compares the two values.
///
/// # Errors
///
/// Returns [`AerieError::Integrity`] when the signature does not verify, and
/// [`AerieError::Storage`] when the query fails.
pub async fn verify_criteria(
    pool: &AnyPool,
    master_key: &MasterKey,
    project: &str,
) -> Result<Option<CriteriaSet>> {
    let row = sqlx::query(
        "SELECT project, criteria_hash, signature, signer, signed_at FROM criteria_sets \
         WHERE project = $1",
    )
    .bind(project)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let set = CriteriaSet {
        project: row.try_get("project")?,
        criteria_hash: row.try_get("criteria_hash")?,
        signature: row.try_get("signature")?,
        signer: row.try_get("signer")?,
        signed_at: row.try_get("signed_at")?,
    };
    let key = derive_signing_key(master_key);
    if !aerie_policy::grant::verify(&key, &[set.criteria_hash.as_str()], &set.signature) {
        return Err(AerieError::Integrity(format!(
            "the criteria signature for project {project} does not verify"
        )));
    }
    Ok(Some(set))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn store() -> (Store, MasterKey) {
        let store = Store::open_memory().await.unwrap();
        crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        (store, MasterKey::from_bytes([7u8; 32]))
    }

    async fn add(pool: &AnyPool, project: &str, id: &str) {
        add_criterion(pool, project, id, "text", "positive", "negative")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_duplicate_identifier_is_refused() {
        let (store, _) = store().await;
        add(store.pool(), "lobby", "AC-LOBBY-001").await;
        let error = add_criterion(
            store.pool(),
            "lobby",
            "AC-LOBBY-001",
            "other text",
            "other positive",
            "other negative",
        )
        .await
        .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)));
        let criteria = list_criteria(store.pool(), "lobby").await.unwrap();
        assert_eq!(criteria.len(), 1);
        assert_eq!(criteria[0].text, "text");
    }

    #[tokio::test]
    async fn a_list_is_ordered_by_identifier() {
        let (store, _) = store().await;
        add(store.pool(), "lobby", "AC-LOBBY-002").await;
        add(store.pool(), "lobby", "AC-LOBBY-001").await;
        let criteria = list_criteria(store.pool(), "lobby").await.unwrap();
        assert_eq!(criteria[0].id, "AC-LOBBY-001");
        assert_eq!(criteria[1].id, "AC-LOBBY-002");
    }

    #[tokio::test]
    async fn the_hash_does_not_depend_on_insertion_order() {
        let (first, _) = store().await;
        add(first.pool(), "lobby", "AC-LOBBY-001").await;
        add(first.pool(), "lobby", "AC-LOBBY-002").await;

        let (second, _) = store().await;
        add(second.pool(), "lobby", "AC-LOBBY-002").await;
        add(second.pool(), "lobby", "AC-LOBBY-001").await;

        assert_eq!(
            criteria_hash(first.pool(), "lobby").await.unwrap(),
            criteria_hash(second.pool(), "lobby").await.unwrap()
        );
    }

    #[tokio::test]
    async fn the_hash_changes_with_every_field() {
        let (store, _) = store().await;
        let pool = store.pool();
        add(pool, "lobby", "AC-LOBBY-001").await;
        let base = criteria_hash(pool, "lobby").await.unwrap();

        add(pool, "lobby", "AC-LOBBY-002").await;
        let with_id = criteria_hash(pool, "lobby").await.unwrap();
        assert_ne!(base, with_id);

        sqlx::query("UPDATE acceptance_criteria SET text = 'changed' WHERE id = 'AC-LOBBY-002'")
            .execute(pool)
            .await
            .unwrap();
        let with_text = criteria_hash(pool, "lobby").await.unwrap();
        assert_ne!(with_id, with_text);

        sqlx::query(
            "UPDATE acceptance_criteria SET positive_case = 'changed' WHERE id = 'AC-LOBBY-002'",
        )
        .execute(pool)
        .await
        .unwrap();
        let with_positive = criteria_hash(pool, "lobby").await.unwrap();
        assert_ne!(with_text, with_positive);

        sqlx::query(
            "UPDATE acceptance_criteria SET negative_case = 'changed' WHERE id = 'AC-LOBBY-002'",
        )
        .execute(pool)
        .await
        .unwrap();
        let with_negative = criteria_hash(pool, "lobby").await.unwrap();
        assert_ne!(with_positive, with_negative);
    }

    #[tokio::test]
    async fn a_signature_round_trips() {
        let (store, master) = store().await;
        add(store.pool(), "lobby", "AC-LOBBY-001").await;
        let hash = sign_criteria(store.pool(), &master, "lobby", "u-owner")
            .await
            .unwrap();
        assert_eq!(hash, criteria_hash(store.pool(), "lobby").await.unwrap());

        let set = verify_criteria(store.pool(), &master, "lobby")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(set.project, "lobby");
        assert_eq!(set.criteria_hash, hash);
        assert!(!set.signer.is_empty());
        assert!(set.signed_at >= 0);
    }

    #[tokio::test]
    async fn an_edited_set_is_stale() {
        let (store, master) = store().await;
        add(store.pool(), "lobby", "AC-LOBBY-001").await;
        let signed = sign_criteria(store.pool(), &master, "lobby", "u-owner")
            .await
            .unwrap();

        add(store.pool(), "lobby", "AC-LOBBY-002").await;

        let set = verify_criteria(store.pool(), &master, "lobby")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(set.criteria_hash, signed);
        assert_ne!(
            criteria_hash(store.pool(), "lobby").await.unwrap(),
            set.criteria_hash
        );
    }

    #[tokio::test]
    async fn a_tampered_signature_is_an_error() {
        let (store, master) = store().await;
        add(store.pool(), "lobby", "AC-LOBBY-001").await;
        sign_criteria(store.pool(), &master, "lobby", "u-owner")
            .await
            .unwrap();

        sqlx::query("UPDATE criteria_sets SET signature = '00' WHERE project = 'lobby'")
            .execute(store.pool())
            .await
            .unwrap();

        let error = verify_criteria(store.pool(), &master, "lobby")
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Integrity(_)));
    }

    #[tokio::test]
    async fn an_unsigned_project_has_no_set() {
        let (store, master) = store().await;
        add(store.pool(), "lobby", "AC-LOBBY-001").await;
        assert!(
            verify_criteria(store.pool(), &master, "lobby")
                .await
                .unwrap()
                .is_none()
        );
    }
}
