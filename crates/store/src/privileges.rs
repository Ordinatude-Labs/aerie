//! A privilege the person granted, bound to the exact action it allows.
//!
//! ADR 0044. A tool call the policy does not allow outright becomes a **request**; the window draws a
//! card and a person answers with one of four things. Three of them are grants and one is a refusal,
//! and the difference between the grants is only how long they last:
//!
//! - `once` — this exact action, this time. Spent when the call runs.
//! - `session` — this exact action until the hub process exits. The hub holds it in memory; this
//!   module records that the answer was given, and never reads it back as a grant.
//! - `always` — this exact action until it is revoked. A row, listed in Settings.
//!
//! **The action, not the tool.** `run` with one argument vector is not `run` with any other, and a
//! write to one path is not a write anywhere. [`action_hash`] is what the decision is keyed on, and
//! `action_json` is what the card shows, so a person sees the argv they are allowing.
//!
//! A refusal is kept rather than deleted: "the person said no to this exact action" is a fact the
//! transcript should be able to show, and a refusal that vanished would be asked again at once.

use aerie_core::{AerieError, Result, now_unix};
use serde_json::Value;
use sqlx::{AnyPool, Row as _};

/// What a person answered.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Answer {
    /// This exact action, this time.
    Once,
    /// This exact action until the hub exits.
    Session,
    /// This exact action until it is revoked.
    Always,
    /// Not this action.
    Refused,
}

impl Answer {
    /// The word the row stores.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Session => "session",
            Self::Always => "always",
            Self::Refused => "refused",
        }
    }

    /// Reads an answer, or `None` when the text is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "once" | "allow-once" => Some(Self::Once),
            "session" | "allow-session" => Some(Self::Session),
            "always" | "allow-always" => Some(Self::Always),
            "refused" | "refuse" => Some(Self::Refused),
            _ => None,
        }
    }
}

/// One privilege request or grant, as the window draws it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Privilege {
    /// The row.
    pub id: String,
    /// The bot it was asked for.
    pub subject: String,
    /// The tool.
    pub tool: String,
    /// The hash of the exact action.
    pub action_hash: String,
    /// The action as the card shows it.
    pub action_json: String,
    /// `pending`, `once`, `session`, `always`, or `refused`.
    pub scope: String,
    /// Who answered it, when somebody did.
    pub granted_by: Option<String>,
    /// When it was asked.
    pub created_at: i64,
}

/// The hash a decision is keyed on: the action's canonical JSON, hashed.
///
/// JSON text is canonicalised by `serde_json`'s own writer, so two callers that build the same object
/// in a different key order produce the same hash. That matters: an `always` grant has to match the
/// action the model asks for later, and a hash that changed with key order would ask again.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the action cannot be encoded.
pub fn action_hash(action: &Value) -> Result<String> {
    let text = serde_json::to_string(action)
        .map_err(|e| AerieError::Invalid(format!("the action is not encodable: {e}")))?;
    Ok(aerie_core::hash::sha256_hex(text.as_bytes()))
}

/// Records a request and returns its identifier.
///
/// A request is not a grant: it waits, and the window draws it. Asking twice for the same action while
/// one is waiting returns the request that is already there, because two cards for one decision is a
/// person answering the same question twice.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the subject or the tool is empty, and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn request(pool: &AnyPool, subject: &str, tool: &str, action: &Value) -> Result<String> {
    // No class is known here, so the most careful one is recorded: a row with no class is treated
    // as R2 by [`decide`], and the card's expiry is then the shorter of the two ordinary limits.
    request_under(pool, subject, tool, action, "R2").await
}

/// Records a request the gate made under one risk class, and returns its identifier.
///
/// The class is what the decision is made under, and [`decide`] turns it into the grant's expiry: a
/// class whose limit is shorter than another's produces the shorter grant. It is stored with the
/// request because the class cannot be recovered from the tool and the action afterwards — `run`
/// with one argv is R1 and with another R3.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the subject or the tool is empty, and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn request_under(
    pool: &AnyPool,
    subject: &str,
    tool: &str,
    action: &Value,
    risk: &str,
) -> Result<String> {
    let subject = subject.trim();
    let tool = tool.trim();
    if subject.is_empty() || tool.is_empty() {
        return Err(AerieError::Invalid(
            "a privilege request names the bot and the tool".to_owned(),
        ));
    }
    let hash = action_hash(action)?;
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT id FROM privileges WHERE subject = $1 AND tool = $2 AND action_hash = $3 \
         AND scope = 'pending' ORDER BY created_at LIMIT 1",
    )
    .bind(subject)
    .bind(tool)
    .bind(&hash)
    .fetch_optional(pool)
    .await?;
    if let Some(id) = existing {
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4().to_string();
    let action_json = serde_json::to_string(action)
        .map_err(|e| AerieError::Invalid(format!("the action is not encodable: {e}")))?;
    sqlx::query(
        "INSERT INTO privileges (id, subject, tool, action_hash, action_json, scope, risk, \
         created_at) VALUES ($1, $2, $3, $4, $5, 'pending', $6, $7)",
    )
    .bind(&id)
    .bind(subject)
    .bind(tool)
    .bind(&hash)
    .bind(&action_json)
    .bind(risk)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(id)
}

/// Answers one request.
///
/// The answer is written with the **expiry its class allows**: `decide` reads the risk class the card
/// was raised under and adds [`aerie_policy::RiskClass::max_grant_secs`] to the moment of the answer,
/// so an `always` grant is a grant until it is revoked *or* its limit passes, and even a `once` that
/// nobody spent stops being one.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when there is no such request, [`AerieError::PolicyDenied`] when
/// it has already been answered — an answer is not changed by a second one — and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn decide(pool: &AnyPool, id: &str, answer: Answer, by: &str) -> Result<()> {
    let row = sqlx::query("SELECT scope, risk FROM privileges WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Err(AerieError::NotFound(format!(
            "a privilege request with the identifier {id:?}"
        )));
    };
    let scope: String = row.get("scope");
    if scope != "pending" {
        return Err(AerieError::PolicyDenied(format!(
            "that request was already answered ({scope}); a decision is not changed by a second one"
        )));
    }
    // The grant lasts as long as the class it was decided under allows, and not forever. A row from
    // before migration 0127 has no class; R2 is what the policy crate gives an action nobody
    // classified, so the older row gets the more careful limit rather than no limit at all.
    let class = match row.get::<Option<String>, _>("risk").as_deref() {
        Some("R0") => aerie_policy::RiskClass::R0,
        Some("R1") => aerie_policy::RiskClass::R1,
        Some("R2") => aerie_policy::RiskClass::R2,
        Some("R3") => aerie_policy::RiskClass::R3,
        _ => aerie_policy::RiskClass::R2,
    };
    let decided_at = now_unix();
    let expires_at = decided_at.saturating_add(class.max_grant_secs());
    sqlx::query(
        "UPDATE privileges SET scope = $1, granted_by = $2, decided_at = $3, expires_at = $4 \
         WHERE id = $5",
    )
    .bind(answer.as_str())
    .bind(by.trim())
    .bind(decided_at)
    .bind(expires_at)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Which standing answer covers this exact action, if any.
///
/// `always` is a row that is neither spent nor expired; `once` is a row that has not been spent yet.
/// An installation with neither answers `None` and the call is a request.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn standing(
    pool: &AnyPool,
    subject: &str,
    tool: &str,
    action: &Value,
) -> Result<Option<Answer>> {
    let hash = action_hash(action)?;
    let row = sqlx::query(
        "SELECT scope FROM privileges WHERE subject = $1 AND tool = $2 AND action_hash = $3 \
         AND consumed_at IS NULL AND (expires_at IS NULL OR expires_at > $4) \
         AND scope IN ('once', 'always') ORDER BY scope = 'once' DESC, created_at DESC LIMIT 1",
    )
    .bind(subject.trim())
    .bind(tool.trim())
    .bind(&hash)
    .bind(now_unix())
    .fetch_optional(pool)
    .await?;
    Ok(row.and_then(|row| Answer::parse(&row.get::<String, _>("scope"))))
}

/// Spends a `once` grant, and returns whether **this call** spent one.
///
/// Called immediately before the action runs, in the same breath: a grant that is checked and then
/// spent a moment later is a grant two calls could both pass. The answer is the row count, not "a row
/// was there when I looked": two calls that race both see the unspent row, and only the one whose
/// `UPDATE` changed a row may run. The other gets `Ok(false)` and must not run.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn spend(pool: &AnyPool, subject: &str, tool: &str, action: &Value) -> Result<bool> {
    let hash = action_hash(action)?;
    let now = now_unix();
    let id: Option<String> = sqlx::query_scalar(
        "SELECT id FROM privileges WHERE subject = $1 AND tool = $2 AND action_hash = $3 \
         AND scope = 'once' AND consumed_at IS NULL \
         AND (expires_at IS NULL OR expires_at > $4) ORDER BY created_at LIMIT 1",
    )
    .bind(subject.trim())
    .bind(tool.trim())
    .bind(&hash)
    .bind(now)
    .fetch_optional(pool)
    .await?;
    let Some(id) = id else {
        return Ok(false);
    };
    let changed =
        sqlx::query("UPDATE privileges SET consumed_at = $1 WHERE id = $2 AND consumed_at IS NULL")
            .bind(now)
            .bind(&id)
            .execute(pool)
            .await?
            .rows_affected();
    Ok(changed == 1)
}

/// Every request that is waiting, newest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn pending(pool: &AnyPool) -> Result<Vec<Privilege>> {
    let rows = sqlx::query(
        "SELECT id, subject, tool, action_hash, action_json, scope, granted_by, created_at \
         FROM privileges WHERE scope = 'pending' ORDER BY created_at DESC",
    )
    .fetch_all(pool)
    .await?;
    rows.iter().map(privilege_of).collect()
}

/// Every standing grant, oldest first, for the listing a person revokes from.
///
/// A spent `once`, and any grant past the expiry its class allowed, is not standing and is not
/// listed: a row a person is asked to revoke that no longer grants anything would make the list lie.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn standing_grants(pool: &AnyPool) -> Result<Vec<Privilege>> {
    let rows = sqlx::query(
        "SELECT id, subject, tool, action_hash, action_json, scope, granted_by, created_at \
         FROM privileges WHERE scope IN ('once', 'always') AND consumed_at IS NULL \
         AND (expires_at IS NULL OR expires_at > $1) ORDER BY created_at",
    )
    .bind(now_unix())
    .fetch_all(pool)
    .await?;
    rows.iter().map(privilege_of).collect()
}

/// Every `session` answer that was recorded, oldest first.
///
/// The row says the person answered "for this session"; the grant itself is the hub process's
/// memory, so a caller must check that memory before showing one of these as standing. A row whose
/// grant is gone from memory is an answer that no longer stands.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn session_grants(pool: &AnyPool) -> Result<Vec<Privilege>> {
    let rows = sqlx::query(
        "SELECT id, subject, tool, action_hash, action_json, scope, granted_by, created_at \
         FROM privileges WHERE scope = 'session' AND consumed_at IS NULL ORDER BY created_at",
    )
    .fetch_all(pool)
    .await?;
    rows.iter().map(privilege_of).collect()
}

/// Forgets one recorded `session` answer, and returns whether there was one.
///
/// The grant was the hub process's memory; this is the row that recorded the answer. It is deleted
/// only after the memory is gone, so a crash between the two leaves nothing that stands.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be deleted.
pub async fn forget_session(pool: &AnyPool, id: &str) -> Result<bool> {
    let changed = sqlx::query("DELETE FROM privileges WHERE id = $1 AND scope = 'session'")
        .bind(id)
        .execute(pool)
        .await?
        .rows_affected();
    Ok(changed > 0)
}

/// Takes a standing grant back.
///
/// The row is deleted rather than marked: a revoked grant has no history worth keeping beyond the
/// audit row the hub writes (`privilege.revoke`, in `crates/hub/src/privileges.rs`), and a deleted
/// row cannot be read as a grant by mistake.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when there is no such grant, and [`AerieError::Storage`] when the
/// row cannot be deleted.
pub async fn revoke(pool: &AnyPool, id: &str) -> Result<()> {
    let changed =
        sqlx::query("DELETE FROM privileges WHERE id = $1 AND scope IN ('once', 'always')")
            .bind(id)
            .execute(pool)
            .await?
            .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(format!(
            "a standing grant with the identifier {id:?}"
        )));
    }
    Ok(())
}

/// Reads one row into the shape the window draws.
fn privilege_of(row: &sqlx::any::AnyRow) -> Result<Privilege> {
    Ok(Privilege {
        id: row.try_get("id")?,
        subject: row.try_get("subject")?,
        tool: row.try_get("tool")?,
        action_hash: row.try_get("action_hash")?,
        action_json: row.try_get("action_json")?,
        scope: row.try_get("scope")?,
        granted_by: row.try_get("granted_by")?,
        created_at: row.try_get("created_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use serde_json::json;

    fn action() -> Value {
        json!({ "argv": ["cargo", "test"], "cwd": "/src/aerie" })
    }

    async fn store() -> Store {
        Store::open_memory().await.unwrap()
    }

    #[tokio::test]
    async fn a_request_waits_and_asking_twice_returns_the_same_card() {
        let store = store().await;
        let first = request(store.pool(), "Aerie", "run", &action())
            .await
            .unwrap();
        let again = request(store.pool(), "Aerie", "run", &action())
            .await
            .unwrap();
        assert_eq!(first, again, "one decision is one card");
        let waiting = pending(store.pool()).await.unwrap();
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].tool, "run");
        assert!(
            waiting[0].action_json.contains("cargo"),
            "the card shows the argv: {}",
            waiting[0].action_json
        );
        assert!(
            standing(store.pool(), "Aerie", "run", &action())
                .await
                .unwrap()
                .is_none()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn once_is_spent_by_the_call_it_allowed() {
        let store = store().await;
        let id = request(store.pool(), "Aerie", "run", &action())
            .await
            .unwrap();
        decide(store.pool(), &id, Answer::Once, "owner")
            .await
            .unwrap();
        assert_eq!(
            standing(store.pool(), "Aerie", "run", &action())
                .await
                .unwrap(),
            Some(Answer::Once)
        );
        assert!(
            spend(store.pool(), "Aerie", "run", &action())
                .await
                .unwrap()
        );
        assert!(
            standing(store.pool(), "Aerie", "run", &action())
                .await
                .unwrap()
                .is_none(),
            "a spent grant is not a grant"
        );
        assert!(
            !spend(store.pool(), "Aerie", "run", &action())
                .await
                .unwrap(),
            "it cannot be spent twice"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_grant_expires_by_the_class_it_was_decided_under() {
        // Migration 0106 promised `expires_at` and `decide` never wrote it, so an `always` was a
        // grant forever and an unspent `once` never lapsed. The class is the limit: R3 is 120s and
        // R2 is 300s. This test fails before the change because the column is NULL.
        let store = store().await;
        let id = request_under(store.pool(), "Aerie", "run", &action(), "R3")
            .await
            .unwrap();
        let before = now_unix();
        decide(store.pool(), &id, Answer::Once, "owner")
            .await
            .unwrap();
        let expires: Option<i64> =
            sqlx::query_scalar("SELECT expires_at FROM privileges WHERE id = $1")
                .bind(&id)
                .fetch_one(store.pool())
                .await
                .unwrap();
        let expires = expires.expect("a decided grant has an expiry");
        assert!(
            (before + 119..=now_unix() + 120).contains(&expires),
            "an R3 grant lasts at most 120s: {expires} against {before}"
        );

        // An expired `once` is not a grant.
        sqlx::query("UPDATE privileges SET expires_at = $2 WHERE id = $1")
            .bind(&id)
            .bind(now_unix() - 1)
            .execute(store.pool())
            .await
            .unwrap();
        assert!(
            standing(store.pool(), "Aerie", "run", &action())
                .await
                .unwrap()
                .is_none(),
            "a `once` that lapsed before it was spent is not a grant"
        );

        // And neither is an expired `always`.
        let id = request_under(store.pool(), "Aerie", "run", &action(), "R2")
            .await
            .unwrap();
        decide(store.pool(), &id, Answer::Always, "owner")
            .await
            .unwrap();
        assert_eq!(
            standing(store.pool(), "Aerie", "run", &action())
                .await
                .unwrap(),
            Some(Answer::Always)
        );
        sqlx::query("UPDATE privileges SET expires_at = $2 WHERE id = $1")
            .bind(&id)
            .bind(now_unix() - 1)
            .execute(store.pool())
            .await
            .unwrap();
        assert!(
            standing(store.pool(), "Aerie", "run", &action())
                .await
                .unwrap()
                .is_none(),
            "an `always` past its class's limit is not a grant"
        );
        assert!(
            standing_grants(store.pool()).await.unwrap().is_empty(),
            "an expired grant is not listed as one a person should revoke"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn always_stands_until_it_is_revoked_and_only_for_that_action() {
        let store = store().await;
        let id = request(store.pool(), "Aerie", "run", &action())
            .await
            .unwrap();
        decide(store.pool(), &id, Answer::Always, "owner")
            .await
            .unwrap();
        assert_eq!(
            standing(store.pool(), "Aerie", "run", &action())
                .await
                .unwrap(),
            Some(Answer::Always)
        );
        // The same tool with another argument vector is another decision.
        let other = json!({ "argv": ["cargo", "test", "--all"], "cwd": "/src/aerie" });
        assert!(
            standing(store.pool(), "Aerie", "run", &other)
                .await
                .unwrap()
                .is_none(),
            "an always grant is bound to the exact action"
        );
        // And the grant is not transferable to another bot.
        assert!(
            standing(store.pool(), "Reviewer", "run", &action())
                .await
                .unwrap()
                .is_none()
        );

        let listed = standing_grants(store.pool()).await.unwrap();
        assert_eq!(listed.len(), 1);
        revoke(store.pool(), &id).await.unwrap();
        assert!(
            standing(store.pool(), "Aerie", "run", &action())
                .await
                .unwrap()
                .is_none()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_refusal_is_kept_and_never_becomes_a_grant() {
        let store = store().await;
        let id = request(store.pool(), "Aerie", "run", &action())
            .await
            .unwrap();
        decide(store.pool(), &id, Answer::Refused, "owner")
            .await
            .unwrap();
        assert!(
            standing(store.pool(), "Aerie", "run", &action())
                .await
                .unwrap()
                .is_none()
        );
        assert!(pending(store.pool()).await.unwrap().is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn a_second_answer_changes_nothing() {
        let store = store().await;
        let id = request(store.pool(), "Aerie", "run", &action())
            .await
            .unwrap();
        decide(store.pool(), &id, Answer::Once, "owner")
            .await
            .unwrap();
        let refused = decide(store.pool(), &id, Answer::Always, "owner")
            .await
            .expect_err("an answered request was answered again");
        assert!(
            refused.message().contains("already answered"),
            "{}",
            refused.message()
        );
        assert_eq!(
            standing(store.pool(), "Aerie", "run", &action())
                .await
                .unwrap(),
            Some(Answer::Once)
        );
        store.close().await;
    }

    #[test]
    fn the_hash_follows_the_action_and_not_its_key_order() {
        let one = json!({ "argv": ["ls"], "cwd": "/" });
        let two = json!({ "cwd": "/", "argv": ["ls"] });
        assert_eq!(
            action_hash(&one).unwrap(),
            action_hash(&two).unwrap(),
            "serde writes a map in its own order, so the same action hashes the same"
        );
        assert_ne!(
            action_hash(&one).unwrap(),
            action_hash(&json!({ "argv": ["ls", "-l"], "cwd": "/" })).unwrap()
        );
    }
}
