//! The two switches a manager owns: the management dashboard and the broadcast.
//!
//! Both are off in a fresh installation, which is the safe default: a management
//! surface that nobody asked for is not served, and a stream that could show the
//! hub to a television is not started. The owner turns each on independently, at
//! the machine that runs the hub.
//!
//! The broadcast token exists only while the broadcast is on. Enabling mints one
//! random value, stores its SHA-256, and returns the plaintext once; disabling
//! clears the hash, so an old URL has nothing left to match. A copy of the
//! database therefore does not contain a working stream token.
//!
//! Every change is one transaction that holds the settings row and the
//! `management.changed` audit row together. A switch that moved without a record
//! of who moved it would be the one thing this table must not allow.

use aerie_core::{AerieError, Result, now_unix};
use sha2::{Digest, Sha256};
use sqlx::{AnyPool, Row as _};

/// The one row the switches live in.
pub const ROW_ID: i64 = 1;

/// The audit event a switch writes.
pub const CHANGED_EVENT: &str = "management.changed";

/// The sentence a surface shows beside the switches.
pub const CHANGE_RULE: &str =
    "Only the owner at the machine that runs the hub may change these switches.";

/// Where the broadcast may be watched.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    /// The private network the hub already serves.
    Lan,
    /// A public address.
    Public,
}

impl Scope {
    /// The stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lan => "lan",
            Self::Public => "public",
        }
    }

    /// Reads a stored or requested name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for anything but `lan` or `public`.
    pub fn parse(text: &str) -> Result<Self> {
        match text.trim() {
            "lan" => Ok(Self::Lan),
            "public" => Ok(Self::Public),
            other => Err(AerieError::Invalid(format!(
                "the broadcast scope {other:?} is not one this build knows; use lan or public"
            ))),
        }
    }
}

/// What the window reads.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Settings {
    /// True when the management dashboard may be served.
    pub dashboard_enabled: bool,
    /// True when the broadcast may be started.
    pub broadcast_enabled: bool,
    /// Where the broadcast may be watched.
    pub broadcast_scope: Scope,
    /// True when a broadcast token is stored. The token itself is never here.
    pub broadcast_token_present: bool,
    /// When the row last changed.
    pub updated_at: i64,
    /// The account that last changed it.
    pub updated_by: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dashboard_enabled: false,
            broadcast_enabled: false,
            broadcast_scope: Scope::Lan,
            broadcast_token_present: false,
            updated_at: 0,
            updated_by: String::new(),
        }
    }
}

/// One switch the owner may flip.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    /// Serve the management dashboard.
    DashboardOn,
    /// Stop serving it.
    DashboardOff,
    /// Start the broadcast; the first enable mints a token.
    BroadcastOn,
    /// Stop the broadcast and revoke its token.
    BroadcastOff,
    /// Replace the broadcast token, revoking the old one. The broadcast
    /// process on this machine claims the new value from the hub, so the
    /// stream keeps running without a restart.
    BroadcastRotate,
}

impl Action {
    /// The name a request carries.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DashboardOn => "dashboard-on",
            Self::DashboardOff => "dashboard-off",
            Self::BroadcastOn => "broadcast-on",
            Self::BroadcastOff => "broadcast-off",
            Self::BroadcastRotate => "broadcast-rotate",
        }
    }

    /// Reads a requested action.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for an unknown action, with a sentence
    /// naming the five this build accepts.
    pub fn parse(text: &str) -> Result<Self> {
        match text.trim() {
            "dashboard-on" => Ok(Self::DashboardOn),
            "dashboard-off" => Ok(Self::DashboardOff),
            "broadcast-on" => Ok(Self::BroadcastOn),
            "broadcast-off" => Ok(Self::BroadcastOff),
            "broadcast-rotate" => Ok(Self::BroadcastRotate),
            other => Err(AerieError::Invalid(format!(
                "the management action {other:?} is not one this build knows; use \
                 dashboard-on, dashboard-off, broadcast-on, broadcast-off, or broadcast-rotate"
            ))),
        }
    }
}

/// The answer a change returns.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Changed {
    /// The settings after the change.
    pub settings: Settings,
    /// The plaintext broadcast token, only on the enable that minted it or the
    /// rotation that replaced one.
    pub broadcast_token: Option<String>,
    /// The hash of the token a rotation revoked, so the hub can recognise the
    /// broadcast process that still holds it. The plaintext old token is never
    /// stored, and neither is this after the claim window.
    pub previous_token_hash: Option<String>,
}

fn settings_from_row(row: &sqlx::any::AnyRow) -> Result<Settings> {
    Ok(Settings {
        dashboard_enabled: crate::pool::read_flag(row, "dashboard_enabled")?,
        broadcast_enabled: crate::pool::read_flag(row, "broadcast_enabled")?,
        broadcast_scope: Scope::parse(&row.try_get::<String, _>("broadcast_scope")?)?,
        broadcast_token_present: !row.try_get::<String, _>("broadcast_token_hash")?.is_empty(),
        updated_at: row.try_get("updated_at")?,
        updated_by: row.try_get("updated_by")?,
    })
}

/// Reads both switches.
///
/// A missing row reads as the defaults, which is off. The migration seeds the
/// row, so this is the answer for a hand-edited database rather than for a fresh
/// installation, and it fails private.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the stored scope is not one this build
/// knows, and [`AerieError::Storage`] when the read fails.
pub async fn read(pool: &AnyPool) -> Result<Settings> {
    let row = sqlx::query(
        "SELECT dashboard_enabled, broadcast_enabled, broadcast_scope, broadcast_token_hash, \
         updated_at, updated_by FROM management WHERE id = $1",
    )
    .bind(ROW_ID)
    .fetch_optional(pool)
    .await?;
    match row {
        Some(row) => settings_from_row(&row),
        None => Ok(Settings::default()),
    }
}

/// Changes one switch as one audited transaction.
///
/// `actor_user_id` must be an enabled owner. The route already answers only a
/// loopback peer, and this is the second check: a caller that reaches the store
/// by another path still cannot move a switch.
///
/// Enabling the broadcast mints a token only when none is stored. Enabling it
/// again keeps the existing token, because a second enable is not a second
/// secret; the owner disables it first to revoke one. Rotating replaces the
/// stored hash with a new token's, and the answer carries the hash of the token
/// it revoked so the hub can recognise the process that still holds it.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the actor is not an enabled owner,
/// [`AerieError::Invalid`] for an unknown action, a scope on an action that does
/// not take one, or a scope that is not `lan` or `public`, and
/// [`AerieError::Storage`] when a read or write fails.
pub async fn change(
    pool: &AnyPool,
    action: Action,
    scope: Option<&str>,
    actor_user_id: &str,
) -> Result<Changed> {
    if actor_user_id.trim().is_empty() {
        return Err(AerieError::PolicyDenied(
            "a management switch is changed by the owner, and no owner was named".to_owned(),
        ));
    }
    let owners: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM users WHERE id = $1 AND role = 'owner' AND disabled = 0",
    )
    .bind(actor_user_id)
    .fetch_one(pool)
    .await?;
    if owners == 0 {
        return Err(AerieError::PolicyDenied(
            "only an enabled owner may change the management switches".to_owned(),
        ));
    }
    if scope.is_some() && action != Action::BroadcastOn {
        return Err(AerieError::Invalid(format!(
            "a broadcast scope belongs with broadcast-on, not {}",
            action.as_str()
        )));
    }

    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT dashboard_enabled, broadcast_enabled, broadcast_scope, broadcast_token_hash \
         FROM management WHERE id = $1",
    )
    .bind(ROW_ID)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| {
        AerieError::Storage(format!("the management row could not be read: {error}"))
    })?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Err(AerieError::Storage(
            "the management row is missing; reopen the store so its migrations run".to_owned(),
        ));
    };
    let current_scope = Scope::parse(&row.try_get::<String, _>("broadcast_scope")?)?;
    let stored_hash: String = row.try_get("broadcast_token_hash")?;
    let dashboard_now = crate::pool::read_flag(&row, "dashboard_enabled")?;
    let enabled_now = crate::pool::read_flag(&row, "broadcast_enabled")?;
    let next_scope = match scope {
        Some(text) => Scope::parse(text)?,
        None => current_scope,
    };
    let now = now_unix();

    let (dashboard_enabled, broadcast_enabled, token_hash, broadcast_token, previous_token_hash) =
        match action {
            Action::DashboardOn => (true, enabled_now, stored_hash, None, None),
            Action::DashboardOff => (false, enabled_now, stored_hash, None, None),
            Action::BroadcastOn => {
                // `None` on a second enable: the token that already exists is the
                // token, and minting another would leave the first unrevoked and
                // unreturned.
                let token = stored_hash.is_empty().then(mint_token);
                let hash = token
                    .as_deref()
                    .map_or_else(|| stored_hash.clone(), crate::api_keys::hash_token);
                (dashboard_now, true, hash, token, None)
            }
            Action::BroadcastOff => (
                dashboard_now,
                false,
                // Clearing the hash is the revocation.
                String::new(),
                None,
                None,
            ),
            Action::BroadcastRotate => {
                // Rotation is a replacement of a live secret, not a way to start
                // the broadcast: with the switch off there is nothing to rotate.
                if !enabled_now || stored_hash.is_empty() {
                    tx.rollback().await?;
                    return Err(AerieError::Invalid(
                        "enable the broadcast before rotating its token".to_owned(),
                    ));
                }
                let token = mint_token();
                let hash = crate::api_keys::hash_token(&token);
                (dashboard_now, true, hash, Some(token), Some(stored_hash))
            }
        };

    sqlx::query(
        "UPDATE management SET dashboard_enabled = $1, broadcast_enabled = $2, \
         broadcast_scope = $3, broadcast_token_hash = $4, updated_at = $5, updated_by = $6 \
         WHERE id = $7",
    )
    .bind(i64::from(dashboard_enabled))
    .bind(i64::from(broadcast_enabled))
    .bind(next_scope.as_str())
    .bind(&token_hash)
    .bind(now)
    .bind(actor_user_id)
    .bind(ROW_ID)
    .execute(&mut *tx)
    .await?;

    let detail = serde_json::json!({
        "actor": actor_user_id,
        "action": action.as_str(),
        "dashboard_enabled": dashboard_enabled,
        "broadcast_enabled": broadcast_enabled,
        "broadcast_scope": next_scope.as_str(),
        "token_issued": broadcast_token.is_some(),
        "token_revoked": action == Action::BroadcastOff,
        "token_rotated": action == Action::BroadcastRotate,
    });
    crate::audit::append_audit_in_transaction(
        &mut tx,
        Some(actor_user_id),
        None,
        CHANGED_EVENT,
        &detail,
    )
    .await?;
    tx.commit().await?;

    Ok(Changed {
        settings: Settings {
            dashboard_enabled,
            broadcast_enabled,
            broadcast_scope: next_scope,
            broadcast_token_present: !token_hash.is_empty(),
            updated_at: now,
            updated_by: actor_user_id.to_owned(),
        },
        broadcast_token,
        previous_token_hash,
    })
}

/// Mints one broadcast token.
fn mint_token() -> String {
    format!("aerie-broadcast-{}", crate::api_keys::random_value())
}

/// Whether a broadcast token is the one this installation currently accepts.
///
/// A token is accepted only while the broadcast is on and the stored hash is non-empty. The
/// comparison is constant-time, so a caller cannot learn a prefix of the hash from timing.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn verify_token(pool: &AnyPool, token: &str) -> Result<bool> {
    let token = token.trim();
    if token.is_empty() {
        return Ok(false);
    }
    let row =
        sqlx::query("SELECT broadcast_enabled, broadcast_token_hash FROM management WHERE id = $1")
            .bind(ROW_ID)
            .fetch_optional(pool)
            .await?;
    let Some(row) = row else {
        return Ok(false);
    };
    let enabled = crate::pool::read_flag(&row, "broadcast_enabled")?;
    let stored: String = row.try_get("broadcast_token_hash")?;
    if !enabled || stored.is_empty() {
        return Ok(false);
    }
    let computed = hex::encode(Sha256::digest(token.as_bytes()));
    Ok(same_bytes(computed.as_bytes(), stored.as_bytes()))
}

/// Compares two byte strings without returning early on the first difference.
fn same_bytes(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right) {
        difference |= a ^ b;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn owner(store: &Store) -> String {
        crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap()
            .user_id
            .to_string()
    }

    async fn audit_rows(store: &Store) -> Vec<(String, Option<String>, String)> {
        sqlx::query_as(
            "SELECT action, actor_user_id, detail_json FROM audit_events ORDER BY id ASC",
        )
        .fetch_all(store.pool())
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_fresh_installation_is_private() {
        let store = Store::open_memory().await.unwrap();
        let settings = read(store.pool()).await.unwrap();
        assert!(!settings.dashboard_enabled);
        assert!(!settings.broadcast_enabled);
        assert_eq!(settings.broadcast_scope, Scope::Lan);
        assert!(!settings.broadcast_token_present);
        assert_eq!(settings.updated_at, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn the_dashboard_is_enabled_alone() {
        let store = Store::open_memory().await.unwrap();
        let actor = owner(&store).await;
        let changed = change(store.pool(), Action::DashboardOn, None, &actor)
            .await
            .unwrap();
        assert!(changed.settings.dashboard_enabled);
        assert!(
            !changed.settings.broadcast_enabled,
            "the broadcast moved too"
        );
        assert!(changed.broadcast_token.is_none());
        assert_eq!(changed.settings.updated_by, actor);
        let settings = read(store.pool()).await.unwrap();
        assert!(settings.dashboard_enabled);
        assert!(!settings.broadcast_token_present);

        let changed = change(store.pool(), Action::DashboardOff, None, &actor)
            .await
            .unwrap();
        assert!(!changed.settings.dashboard_enabled);
        assert!(!read(store.pool()).await.unwrap().dashboard_enabled);
        store.close().await;
    }

    #[tokio::test]
    async fn enabling_the_broadcast_returns_the_token_once() {
        let store = Store::open_memory().await.unwrap();
        let actor = owner(&store).await;
        let changed = change(store.pool(), Action::BroadcastOn, Some("public"), &actor)
            .await
            .unwrap();
        let token = changed.broadcast_token.clone().expect("a token was issued");
        assert!(token.starts_with("aerie-broadcast-"));
        assert!(changed.settings.broadcast_enabled);
        assert_eq!(changed.settings.broadcast_scope, Scope::Public);
        assert!(changed.settings.broadcast_token_present);

        // The stored value is the hash, not the token.
        let stored: String =
            sqlx::query_scalar("SELECT broadcast_token_hash FROM management WHERE id = 1")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(stored, crate::api_keys::hash_token(&token));
        assert_ne!(stored, token, "the plaintext token reached the database");

        // A read reports that a token exists and never the token.
        let settings = read(store.pool()).await.unwrap();
        assert!(settings.broadcast_token_present);
        assert_eq!(settings.broadcast_scope, Scope::Public);

        // Enabling again keeps the token rather than minting a second one.
        let again = change(store.pool(), Action::BroadcastOn, None, &actor)
            .await
            .unwrap();
        assert!(again.broadcast_token.is_none());
        assert_eq!(again.settings.broadcast_scope, Scope::Public);
        let stored_again: String =
            sqlx::query_scalar("SELECT broadcast_token_hash FROM management WHERE id = 1")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(stored_again, stored);
        store.close().await;
    }

    #[tokio::test]
    async fn disabling_the_broadcast_revokes_the_token() {
        let store = Store::open_memory().await.unwrap();
        let actor = owner(&store).await;
        change(store.pool(), Action::BroadcastOn, None, &actor)
            .await
            .unwrap();
        let changed = change(store.pool(), Action::BroadcastOff, None, &actor)
            .await
            .unwrap();
        assert!(!changed.settings.broadcast_enabled);
        assert!(!changed.settings.broadcast_token_present);
        let stored: String =
            sqlx::query_scalar("SELECT broadcast_token_hash FROM management WHERE id = 1")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert!(stored.is_empty(), "the token was not revoked");
        // A second enable is a new secret, not the old one.
        let second = change(store.pool(), Action::BroadcastOn, None, &actor)
            .await
            .unwrap();
        assert!(second.broadcast_token.is_some());
        assert!(second.settings.broadcast_token_present);
        store.close().await;
    }

    #[tokio::test]
    async fn rotating_replaces_the_token_and_hands_the_old_hash_to_the_caller() {
        let store = Store::open_memory().await.unwrap();
        let actor = owner(&store).await;
        let enabled = change(store.pool(), Action::BroadcastOn, None, &actor)
            .await
            .unwrap();
        let old = enabled.broadcast_token.expect("a token was issued");
        let old_hash = crate::api_keys::hash_token(&old);
        assert!(verify_token(store.pool(), &old).await.unwrap());

        let rotated = change(store.pool(), Action::BroadcastRotate, None, &actor)
            .await
            .unwrap();
        let new = rotated.broadcast_token.clone().expect("a token was issued");
        assert_ne!(new, old);
        assert_eq!(
            rotated.previous_token_hash.as_deref(),
            Some(old_hash.as_str()),
            "the hub needs the old hash to recognise the broadcast process"
        );
        assert!(rotated.settings.broadcast_enabled);
        assert!(rotated.settings.broadcast_token_present);

        // The rotation is the revocation of the old one and the acceptance of
        // the new one, in one change.
        assert!(!verify_token(store.pool(), &old).await.unwrap());
        assert!(verify_token(store.pool(), &new).await.unwrap());
        assert_eq!(
            rotated.settings.broadcast_scope,
            enabled.settings.broadcast_scope
        );
        let rows = audit_rows(&store).await;
        let detail: serde_json::Value = serde_json::from_str(&rows[1].2).unwrap();
        assert_eq!(detail["action"], "broadcast-rotate");
        assert_eq!(detail["token_rotated"], true);
        assert_eq!(detail["token_issued"], true);
        store.close().await;
    }

    #[tokio::test]
    async fn a_rotation_with_the_broadcast_off_is_refused() {
        let store = Store::open_memory().await.unwrap();
        let actor = owner(&store).await;
        let error = change(store.pool(), Action::BroadcastRotate, None, &actor)
            .await
            .unwrap_err();
        assert!(error.message().contains("enable the broadcast"), "{error}");
        assert!(!read(store.pool()).await.unwrap().broadcast_enabled);
        assert!(audit_rows(&store).await.is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn an_unknown_action_is_refused_in_a_sentence() {
        let error = Action::parse("broadcast-maybe").unwrap_err();
        let message = error.message();
        assert!(message.contains("broadcast-maybe"), "{message}");
        assert!(message.contains("dashboard-on"), "{message}");
        assert!(message.contains("broadcast-off"), "{message}");
    }

    #[tokio::test]
    async fn an_invalid_scope_is_refused() {
        let store = Store::open_memory().await.unwrap();
        let actor = owner(&store).await;
        let error = change(store.pool(), Action::BroadcastOn, Some("internet"), &actor)
            .await
            .unwrap_err();
        assert!(error.message().contains("lan or public"), "{error}");
        assert!(!read(store.pool()).await.unwrap().broadcast_enabled);

        let error = change(store.pool(), Action::DashboardOn, Some("lan"), &actor)
            .await
            .unwrap_err();
        assert!(
            error.message().contains("belongs with broadcast-on"),
            "{error}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_non_owner_cannot_change_a_switch() {
        let store = Store::open_memory().await.unwrap();
        owner(&store).await;
        let member = crate::users::create(
            store.pool(),
            "member",
            "another long password",
            crate::users::Role::Member,
        )
        .await
        .unwrap();
        let error = change(store.pool(), Action::DashboardOn, None, &member.id)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "policy_denied", "{error}");
        assert!(!read(store.pool()).await.unwrap().dashboard_enabled);
        assert!(
            audit_rows(&store).await.is_empty(),
            "a refused change was audited"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn every_change_writes_one_audited_row() {
        let store = Store::open_memory().await.unwrap();
        let actor = owner(&store).await;
        change(store.pool(), Action::DashboardOn, None, &actor)
            .await
            .unwrap();
        change(store.pool(), Action::BroadcastOn, Some("lan"), &actor)
            .await
            .unwrap();
        change(store.pool(), Action::BroadcastOff, None, &actor)
            .await
            .unwrap();

        let rows = audit_rows(&store).await;
        assert_eq!(rows.len(), 3, "{rows:?}");
        assert!(rows.iter().all(|(action, _, _)| action == CHANGED_EVENT));
        assert!(
            rows.iter()
                .all(|(_, actor_user_id, _)| actor_user_id.as_deref() == Some(actor.as_str()))
        );
        let details: Vec<serde_json::Value> = rows
            .iter()
            .map(|(_, _, detail)| serde_json::from_str(detail).unwrap())
            .collect();
        assert_eq!(details[0]["action"], "dashboard-on");
        assert_eq!(details[1]["action"], "broadcast-on");
        assert_eq!(details[1]["token_issued"], true);
        assert_eq!(details[2]["action"], "broadcast-off");
        assert_eq!(details[2]["token_revoked"], true);
        assert_eq!(details[1]["actor"], actor.as_str());
        crate::audit::verify_chain(store.pool()).await.unwrap();
        store.close().await;
    }

    #[tokio::test]
    async fn the_management_row_is_seeded_by_the_migration() {
        let store = Store::open_memory().await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM management")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(count, 1);
        store.close().await;
    }

    /// The same switches and the same transaction on a real server.
    ///
    /// `scripts/postgres-check.sh` creates the shared database. The owner is read
    /// when another `_on_postgres` test already bootstrapped it.
    #[tokio::test]
    async fn the_switches_work_on_postgres() {
        let Ok(url) = std::env::var("AERIE_PG_TEST") else {
            return;
        };
        let store = Store::open_url(&url, 5).await.unwrap();
        let actor: String = match sqlx::query_scalar(
            "SELECT id FROM users WHERE role = 'owner' AND disabled = 0 ORDER BY created_at, id LIMIT 1",
        )
        .fetch_optional(store.pool())
        .await
        .unwrap()
        {
            Some(id) => id,
            // The server is shared with the other `_on_postgres` tests, and each of them may
            // bootstrap the one owner first. The refusal can be the single-owner trigger or the
            // unique username, depending on which insert wins the race; either way the read-back
            // below asserts that an owner exists and this test then uses it.
            None => match crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
            {
                Ok(owner) => owner.user_id.to_string(),
                Err(_) => sqlx::query_scalar(
                    "SELECT id FROM users WHERE role = 'owner' AND disabled = 0 ORDER BY created_at, id LIMIT 1",
                )
                .fetch_one(store.pool())
                .await
                .unwrap(),
            },
        };
        let enabled = change(store.pool(), Action::BroadcastOn, Some("lan"), &actor)
            .await
            .unwrap();
        assert!(enabled.settings.broadcast_enabled);
        assert!(enabled.broadcast_token.is_some());
        assert!(read(store.pool()).await.unwrap().broadcast_token_present);
        let disabled = change(store.pool(), Action::BroadcastOff, None, &actor)
            .await
            .unwrap();
        assert!(!disabled.settings.broadcast_enabled);
        assert!(!read(store.pool()).await.unwrap().broadcast_token_present);
        crate::audit::verify_chain(store.pool()).await.unwrap();
        store.close().await;
    }

    #[tokio::test]
    async fn a_token_is_accepted_only_while_the_broadcast_is_on() {
        let store = Store::open_memory().await.unwrap();
        let owner = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let owner = owner.user_id.to_string();
        assert!(!verify_token(store.pool(), "anything").await.unwrap());
        let changed = change(store.pool(), Action::BroadcastOn, None, &owner)
            .await
            .unwrap();
        let token = changed.broadcast_token.expect("a token");
        assert!(verify_token(store.pool(), &token).await.unwrap());
        assert!(!verify_token(store.pool(), "wrong").await.unwrap());
        change(store.pool(), Action::BroadcastOff, None, &owner)
            .await
            .unwrap();
        assert!(!verify_token(store.pool(), &token).await.unwrap());
        store.close().await;
    }
}
