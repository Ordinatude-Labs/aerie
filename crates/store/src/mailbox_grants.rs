//! Explicit grants for a message to cross from one squad to another.
//!
//! §7.26 keeps a squad's traffic inside its squad. A direct message to a bot in another squad is
//! allowed only when a **person** has made a grant for that ordered pair of squads. The grant is one
//! direction: `A -> B` lets a bot in A write to a bot in B, and B writing to A needs its own row.
//!
//! A grant is visible to both squad owners. [`list`] returns every grant that names a squad on either
//! side, so an owner of B can see who was allowed to write into B as well as what B may send out.
//!
//! Revoking keeps the row. The state becomes `revoked`, the person and time are recorded, and a
//! message already sent under it keeps its `grant_id`; deleting the history would hide who was
//! allowed when. A live pair is unique, so granting twice is one grant, and a revoked pair can be
//! granted again as a new row.
//!
//! Every create and revoke appends one audit row, and a cross-squad send appends
//! [`CROSS_SQUAD_ACTION`] naming the grant, the sender, the recipient, and both squads.

use aerie_core::{AerieError, Result, now_unix};
use serde_json::json;
use sqlx::{AnyPool, Row};

use crate::users::Role;

/// The audit action a new grant writes.
pub const GRANT_ACTION: &str = "mailbox.grant.created";
/// The audit action a revocation writes.
pub const REVOKE_ACTION: &str = "mailbox.grant.revoked";
/// The audit action a message sent under a grant writes.
pub const CROSS_SQUAD_ACTION: &str = "mailbox.cross_squad";

/// One grant from one squad to another.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Grant {
    /// The identifier recorded on every message sent under it.
    pub id: String,
    /// The squad allowed to send.
    pub from_squad: String,
    /// The name of the sending squad, for a person reading the list.
    pub from_squad_name: String,
    /// The squad that may be written to.
    pub to_squad: String,
    /// The name of the receiving squad.
    pub to_squad_name: String,
    /// The account that made it.
    pub created_by: String,
    /// When it was made, in Unix seconds.
    pub created_at: i64,
    /// The account that revoked it, or empty.
    pub revoked_by: String,
    /// When it was revoked, or `None`.
    pub revoked_at: Option<i64>,
    /// `active` or `revoked`.
    pub state: String,
}

impl Grant {
    /// True while a message may be sent under it.
    #[must_use]
    pub fn is_live(&self) -> bool {
        self.state == "active"
    }
}

/// The columns every read selects, with the two names joined from `squads`.
const COLUMNS: &str = "g.id, g.from_squad, f.name AS from_squad_name, g.to_squad, \
     t.name AS to_squad_name, g.created_by, g.created_at, g.revoked_by, g.revoked_at, g.state";

/// The joins that give a grant its squad names.
const FROM: &str = "mailbox_squad_grants g JOIN squads f ON f.id = g.from_squad \
     JOIN squads t ON t.id = g.to_squad";

fn from_row(row: &sqlx::any::AnyRow) -> Result<Grant> {
    Ok(Grant {
        id: row.try_get("id")?,
        from_squad: row.try_get("from_squad")?,
        from_squad_name: row.try_get("from_squad_name")?,
        to_squad: row.try_get("to_squad")?,
        to_squad_name: row.try_get("to_squad_name")?,
        created_by: row.try_get("created_by")?,
        created_at: row.try_get("created_at")?,
        revoked_by: row.try_get("revoked_by")?,
        revoked_at: row.try_get("revoked_at")?,
        state: row.try_get("state")?,
    })
}

/// Returns the name of one squad, or the sentence that says there is none.
async fn squad_name(pool: &AnyPool, squad: &str) -> Result<String> {
    sqlx::query_scalar("SELECT name FROM squads WHERE id = $1")
        .bind(squad.trim())
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| {
            AerieError::NotFound(format!(
                "there is no squad with identifier {:?} to grant a message to",
                squad.trim()
            ))
        })
}

/// Checks that the person making or revoking a grant is an enabled owner.
///
/// A grant widens who a squad's messages may reach, so it is an owner's decision and not a member's.
/// The account is named, never implied, and a disabled account cannot make one.
async fn owner(pool: &AnyPool, user_id: &str) -> Result<String> {
    let id = user_id.trim();
    let user = crate::users::get_by_id(pool, id).await?.ok_or_else(|| {
        AerieError::NotFound(format!(
            "there is no account with identifier {id:?} to name as making the grant"
        ))
    })?;
    if user.disabled || user.role != Role::Owner {
        return Err(AerieError::PolicyDenied(
            "only an enabled owner can create or revoke a squad message grant".to_owned(),
        ));
    }
    Ok(user.id)
}

/// Returns the live grant for one ordered pair, if there is one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn live(pool: &AnyPool, from_squad: &str, to_squad: &str) -> Result<Option<Grant>> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM {FROM} \
         WHERE g.from_squad = $1 AND g.to_squad = $2 AND g.state = 'active'"
    )))
    .bind(from_squad.trim())
    .bind(to_squad.trim())
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(from_row).transpose()
}

/// Returns whether one squad may send a message to another right now.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn permits(pool: &AnyPool, from_squad: &str, to_squad: &str) -> Result<bool> {
    Ok(live(pool, from_squad, to_squad).await?.is_some())
}

/// Creates a grant from one squad to another, or returns the live one that already exists.
///
/// Granting the same pair twice changes nothing: a person clicking twice is not two grants.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the two squads are the same, [`AerieError::NotFound`] when a
/// squad or the account does not exist, [`AerieError::PolicyDenied`] when the account is not an
/// enabled owner, and [`AerieError::Storage`] when the row cannot be written.
pub async fn create(
    pool: &AnyPool,
    from_squad: &str,
    to_squad: &str,
    created_by: &str,
) -> Result<Grant> {
    let from_squad = from_squad.trim();
    let to_squad = to_squad.trim();
    if from_squad.is_empty() || to_squad.is_empty() {
        return Err(AerieError::Invalid(
            "a grant needs the squad that may send and the squad that may be written to".to_owned(),
        ));
    }
    if from_squad == to_squad {
        return Err(AerieError::Invalid(
            "a grant is between two squads; a message inside one squad needs no grant".to_owned(),
        ));
    }
    let from_squad_name = squad_name(pool, from_squad).await?;
    let to_squad_name = squad_name(pool, to_squad).await?;
    let created_by = owner(pool, created_by).await?;
    if let Some(existing) = live(pool, from_squad, to_squad).await? {
        return Ok(existing);
    }
    let id = uuid::Uuid::new_v4().to_string();
    let created_at = now_unix();
    sqlx::query(
        "INSERT INTO mailbox_squad_grants \
         (id, from_squad, to_squad, created_by, created_at, revoked_by, revoked_at, state) \
         VALUES ($1, $2, $3, $4, $5, '', NULL, 'active')",
    )
    .bind(&id)
    .bind(from_squad)
    .bind(to_squad)
    .bind(&created_by)
    .bind(created_at)
    .execute(pool)
    .await?;
    crate::append_audit(
        pool,
        Some(&created_by),
        None,
        GRANT_ACTION,
        &json!({
            "grant": id,
            "from_squad": from_squad,
            "from_squad_name": from_squad_name,
            "to_squad": to_squad,
            "to_squad_name": to_squad_name,
        }),
    )
    .await?;
    Ok(Grant {
        id,
        from_squad: from_squad.to_owned(),
        from_squad_name,
        to_squad: to_squad.to_owned(),
        to_squad_name,
        created_by,
        created_at,
        revoked_by: String::new(),
        revoked_at: None,
        state: "active".to_owned(),
    })
}

/// Revokes the live grant for one ordered pair.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the pair has no live grant or the account does not exist,
/// [`AerieError::PolicyDenied`] when the account is not an enabled owner, and
/// [`AerieError::Storage`] when the row cannot be updated.
pub async fn revoke(
    pool: &AnyPool,
    from_squad: &str,
    to_squad: &str,
    revoked_by: &str,
) -> Result<Grant> {
    let from_squad = from_squad.trim();
    let to_squad = to_squad.trim();
    let revoked_by = owner(pool, revoked_by).await?;
    let existing = live(pool, from_squad, to_squad).await?.ok_or_else(|| {
        AerieError::NotFound(format!(
            "there is no live grant from squad {from_squad:?} to squad {to_squad:?} to revoke"
        ))
    })?;
    let revoked_at = now_unix();
    sqlx::query(
        "UPDATE mailbox_squad_grants \
         SET state = 'revoked', revoked_by = $1, revoked_at = $2 \
         WHERE id = $3 AND state = 'active'",
    )
    .bind(&revoked_by)
    .bind(revoked_at)
    .bind(&existing.id)
    .execute(pool)
    .await?;
    crate::append_audit(
        pool,
        Some(&revoked_by),
        None,
        REVOKE_ACTION,
        &json!({
            "grant": existing.id,
            "from_squad": existing.from_squad,
            "from_squad_name": existing.from_squad_name,
            "to_squad": existing.to_squad,
            "to_squad_name": existing.to_squad_name,
        }),
    )
    .await?;
    Ok(Grant {
        revoked_by,
        revoked_at: Some(revoked_at),
        state: "revoked".to_owned(),
        ..existing
    })
}

/// Lists grants, newest last, optionally only those naming one squad on either side.
///
/// This is the read both squad owners share: a grant is visible from its sending side and its
/// receiving side. Passing `None` lists every grant on the installation.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool, squad: Option<&str>) -> Result<Vec<Grant>> {
    let rows = match squad.map(str::trim).filter(|squad| !squad.is_empty()) {
        Some(squad) => {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {COLUMNS} FROM {FROM} \
                 WHERE g.from_squad = $1 OR g.to_squad = $1 \
                 ORDER BY g.created_at, g.id"
            )))
            .bind(squad)
            .fetch_all(pool)
            .await?
        }
        None => {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {COLUMNS} FROM {FROM} ORDER BY g.created_at, g.id"
            )))
            .fetch_all(pool)
            .await?
        }
    };
    rows.iter().map(from_row).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store_with_owner() -> (crate::Store, String) {
        let store = crate::Store::open_memory().await.unwrap();
        let bootstrap = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        (store, bootstrap.user_id.to_string())
    }

    async fn squads(store: &crate::Store, owner: &str, names: &[&str]) -> Vec<String> {
        let mut ids = Vec::new();
        for name in names {
            ids.push(crate::squads::add(store.pool(), owner, name).await.unwrap());
        }
        ids
    }

    #[tokio::test]
    async fn a_grant_is_one_direction_and_is_visible_from_both_sides() {
        let (store, owner) = store_with_owner().await;
        let ids = squads(&store, &owner, &["alpha", "beta", "gamma"]).await;
        let (alpha, beta, gamma) = (&ids[0], &ids[1], &ids[2]);

        let grant = create(store.pool(), alpha, beta, &owner).await.unwrap();
        assert_eq!(grant.state, "active");
        assert_eq!(grant.from_squad_name, "alpha");
        assert_eq!(grant.to_squad_name, "beta");
        assert!(permits(store.pool(), alpha, beta).await.unwrap());
        assert!(
            !permits(store.pool(), beta, alpha).await.unwrap(),
            "the grant names a direction"
        );
        // Both owners can see it; a third squad sees neither.
        assert_eq!(list(store.pool(), Some(alpha)).await.unwrap().len(), 1);
        assert_eq!(list(store.pool(), Some(beta)).await.unwrap().len(), 1);
        assert!(
            list(store.pool(), Some(gamma)).await.unwrap().is_empty(),
            "no grant leaks to another pair"
        );
        // Granting the same pair twice is one grant.
        let again = create(store.pool(), alpha, beta, &owner).await.unwrap();
        assert_eq!(again.id, grant.id);
        assert_eq!(list(store.pool(), None).await.unwrap().len(), 1);
        // The same squad on both sides is not a grant.
        assert!(create(store.pool(), alpha, alpha, &owner).await.is_err());
        // The audit holds both creates and the grant, and never a message body.
        let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE action = $1")
            .bind(GRANT_ACTION)
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(events, 1, "a repeated grant is not a second event");
        store.close().await;
    }

    #[tokio::test]
    async fn revoking_stops_the_pair_and_keeps_the_history() {
        let (store, owner) = store_with_owner().await;
        let ids = squads(&store, &owner, &["alpha", "beta"]).await;
        let (alpha, beta) = (&ids[0], &ids[1]);
        create(store.pool(), alpha, beta, &owner).await.unwrap();
        let revoked = revoke(store.pool(), alpha, beta, &owner).await.unwrap();
        assert_eq!(revoked.state, "revoked");
        assert!(revoked.revoked_at.is_some());
        assert_eq!(revoked.revoked_by, owner);
        assert!(!permits(store.pool(), alpha, beta).await.unwrap());
        // The row is still listed, so a person can see what was allowed and who stopped it.
        let rows = list(store.pool(), Some(alpha)).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].is_live());
        // Revoking again has nothing live to revoke.
        assert!(revoke(store.pool(), alpha, beta, &owner).await.is_err());
        // Granting again is a new live row.
        let fresh = create(store.pool(), alpha, beta, &owner).await.unwrap();
        assert_ne!(fresh.id, revoked.id);
        assert!(permits(store.pool(), alpha, beta).await.unwrap());
        store.close().await;
    }

    #[tokio::test]
    async fn the_store_itself_refuses_a_cross_squad_message_without_a_live_grant() {
        let (store, owner) = store_with_owner().await;
        let ids = squads(&store, &owner, &["alpha", "beta"]).await;
        let (alpha, beta) = (&ids[0], &ids[1]);
        for (name, squad) in [("Sender", alpha), ("Target", beta)] {
            crate::bots::add(store.pool(), name, "", "").await.unwrap();
            crate::membership::join(store.pool(), squad, name)
                .await
                .unwrap();
        }
        fn message<'a>(id: &'a str, grant_id: &'a str) -> crate::mailbox::New<'a> {
            crate::mailbox::New {
                message_id: id,
                thread_id: id,
                from: "Sender",
                to: "Target",
                kind: "request",
                priority: "normal",
                reply_to: None,
                correlation_id: None,
                origin: crate::mailbox::Origin::Bot,
                deadline: None,
                ttl: None,
                visibility: "private",
                body: "please pick this up",
                attachments: &[],
                via: "",
                grant_id,
                relay_request: false,
                relay_target: "",
            }
        }
        let refused = crate::mailbox::send(store.pool(), &message("m-1", ""))
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("grant"),
            "the store refuses a crossing without a grant: {}",
            refused.message()
        );
        let grant = create(store.pool(), alpha, beta, &owner).await.unwrap();
        let sent = crate::mailbox::send(store.pool(), &message("m-2", &grant.id))
            .await
            .unwrap();
        assert_eq!(sent.grant_id, grant.id);
        revoke(store.pool(), alpha, beta, &owner).await.unwrap();
        assert!(
            crate::mailbox::send(store.pool(), &message("m-3", &grant.id))
                .await
                .is_err(),
            "a revoked grant is not a live one"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn only_an_enabled_owner_can_make_or_revoke_a_grant() {
        let (store, owner) = store_with_owner().await;
        let ids = squads(&store, &owner, &["alpha", "beta"]).await;
        let (alpha, beta) = (&ids[0], &ids[1]);
        let member =
            crate::users::create(store.pool(), "member", "a long password 2", Role::Member)
                .await
                .unwrap();
        let refused = create(store.pool(), alpha, beta, &member.id)
            .await
            .unwrap_err();
        assert!(refused.message().contains("owner"), "{}", refused.message());
        let grant = create(store.pool(), alpha, beta, &owner).await.unwrap();
        assert!(revoke(store.pool(), alpha, beta, &member.id).await.is_err());
        assert!(permits(store.pool(), alpha, beta).await.unwrap());
        // A grant naming a squad that does not exist is refused.
        assert!(
            create(store.pool(), alpha, "no-such-squad", &owner)
                .await
                .is_err()
        );
        assert!(grant.is_live());
        store.close().await;
    }
}
