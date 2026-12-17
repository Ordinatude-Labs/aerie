//! Groups of bots inside one squad, for §7.26's group message.
//!
//! A group is a **name in one squad**: `mailbox_groups.squad_id` is the scope, and
//! `UNIQUE (squad_id, name)` lets every squad have its own `reviewers`. The members are the rows in
//! `mailbox_group_members`, and every add is refused unless the bot is in that same squad. A group
//! therefore cannot name a bot another squad owns, and one squad cannot send to another squad's
//! group.
//!
//! **A group is a routing label, not a permission.** It grants no capability, and a message reaches
//! only the enabled members that are still in the squad. The sender is removed by
//! [`members_for`]; the caller checks that the sender is in the squad before it names the group. A
//! member that left the squad is skipped by the join rather than delivered to a stale mailbox.
//!
//! Deleting a group deletes its membership rows. Removing a bot from a squad does not rewrite
//! groups: the next send resolves against the squad's current members, which is the only membership
//! that can route.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row as _};

/// The longest name a group may have, in characters. It is a label, not a paragraph.
pub const MAX_NAME: usize = 64;

/// One group, with the bots currently in it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Group {
    /// The identifier.
    pub id: String,
    /// The squad that owns the group.
    pub squad_id: String,
    /// The name a sender uses, unique inside the squad.
    pub name: String,
    /// When it was made, in Unix seconds.
    pub created_at: i64,
    /// The bots that are in it, in name order.
    pub members: Vec<GroupMember>,
}

/// One bot in a group.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GroupMember {
    /// The bot's identifier.
    pub id: String,
    /// The name a person types.
    pub name: String,
}

/// Checks a group name. It is the same shape as a squad name because both are names a person types.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty name, one longer than [`MAX_NAME`], or one holding a
/// control character.
pub fn validate(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AerieError::Invalid("a group needs a name".to_owned()));
    }
    if name.chars().count() > MAX_NAME {
        return Err(AerieError::Invalid(format!(
            "a group name is at most {MAX_NAME} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(AerieError::Invalid(
            "a group name holds a control character".to_owned(),
        ));
    }
    Ok(name)
}

/// Returns the name of a squad, or the sentence that says there is no such squad.
async fn squad_name(pool: &AnyPool, squad: &str) -> Result<String> {
    sqlx::query_scalar("SELECT name FROM squads WHERE id = $1")
        .bind(squad.trim())
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| {
            AerieError::NotFound(format!(
                "there is no squad with identifier {:?} to hold a group",
                squad.trim()
            ))
        })
}

/// Reads one group in one squad by its name or identifier.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the squad has no such group. A group that belongs to a
/// different squad is that same answer: its identifier is not a name this squad may use.
pub async fn get(pool: &AnyPool, squad: &str, group: &str) -> Result<Group> {
    let row = sqlx::query(
        "SELECT id, squad_id, name, created_at FROM mailbox_groups \
         WHERE squad_id = $1 AND (id = $2 OR name = $2)",
    )
    .bind(squad.trim())
    .bind(group.trim())
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| {
        AerieError::NotFound(format!(
            "squad {:?} has no group called {:?}",
            squad.trim(),
            group.trim()
        ))
    })?;
    let id: String = row.try_get("id")?;
    let members = members_of(pool, &id).await?;
    Ok(Group {
        id,
        squad_id: row.try_get("squad_id")?,
        name: row.try_get("name")?,
        created_at: row.try_get("created_at")?,
        members,
    })
}

/// Returns the bots in one group, in name order.
async fn members_of(pool: &AnyPool, group_id: &str) -> Result<Vec<GroupMember>> {
    let rows = sqlx::query(
        "SELECT b.id, b.name FROM mailbox_group_members m JOIN bots b ON b.id = m.bot_id \
         WHERE m.group_id = $1 ORDER BY b.name, b.id",
    )
    .bind(group_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| GroupMember {
            id: row.get::<String, _>("id"),
            name: row.get::<String, _>("name"),
        })
        .collect())
}

/// Creates one group in one squad.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the squad does not exist, [`AerieError::Invalid`] for a
/// name the store will not take or one the squad already uses, and [`AerieError::Storage`] when the
/// row cannot be written.
pub async fn create(pool: &AnyPool, squad: &str, name: &str) -> Result<Group> {
    let name = validate(name)?;
    let squad = squad.trim();
    let squad_name = squad_name(pool, squad).await?;
    let taken: Option<String> =
        sqlx::query_scalar("SELECT id FROM mailbox_groups WHERE squad_id = $1 AND name = $2")
            .bind(squad)
            .bind(name)
            .fetch_optional(pool)
            .await?;
    if taken.is_some() {
        return Err(AerieError::Invalid(format!(
            "squad {squad_name:?} already has a group called {name:?}"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let created_at = now_unix();
    sqlx::query(
        "INSERT INTO mailbox_groups (id, squad_id, name, created_at) VALUES ($1, $2, $3, $4)",
    )
    .bind(&id)
    .bind(squad)
    .bind(name)
    .bind(created_at)
    .execute(pool)
    .await?;
    Ok(Group {
        id,
        squad_id: squad.to_owned(),
        name: name.to_owned(),
        created_at,
        members: Vec::new(),
    })
}

/// Returns every group in one squad, in creation order, with its members.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the squad does not exist, and [`AerieError::Storage`] when
/// the rows cannot be read.
pub async fn list(pool: &AnyPool, squad: &str) -> Result<Vec<Group>> {
    let squad = squad.trim();
    squad_name(pool, squad).await?;
    let rows = sqlx::query(
        "SELECT id, squad_id, name, created_at FROM mailbox_groups \
         WHERE squad_id = $1 ORDER BY created_at, name, id",
    )
    .bind(squad)
    .fetch_all(pool)
    .await?;
    let mut groups = Vec::with_capacity(rows.len());
    for row in &rows {
        let id: String = row.try_get("id")?;
        groups.push(Group {
            members: members_of(pool, &id).await?,
            id,
            squad_id: row.try_get("squad_id")?,
            name: row.try_get("name")?,
            created_at: row.try_get("created_at")?,
        });
    }
    Ok(groups)
}

/// Deletes one group and its membership rows.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the squad has no such group, and [`AerieError::Storage`]
/// when the rows cannot be deleted.
pub async fn delete(pool: &AnyPool, squad: &str, group: &str) -> Result<()> {
    let group = get(pool, squad, group).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM mailbox_group_members WHERE group_id = $1")
        .bind(&group.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM mailbox_groups WHERE id = $1")
        .bind(&group.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Adds one bot to one group, refusing a bot that is not in the group's squad.
///
/// Adding a bot that is already a member changes nothing and is not an error: a person clicking
/// twice is not two members.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the group or bot does not exist, [`AerieError::Invalid`]
/// when the bot is in another squad, and [`AerieError::Storage`] when the row cannot be written.
pub async fn add_member(pool: &AnyPool, squad: &str, group: &str, bot: &str) -> Result<Group> {
    let group = get(pool, squad, group).await?;
    let squad_name = squad_name(pool, &group.squad_id).await?;
    let bot = crate::bots::resolve(pool, bot).await?;
    if bot.squad != group.squad_id {
        return Err(AerieError::Invalid(format!(
            "{} is not in squad {squad_name:?}; only a member of the squad can be in one of its \
             groups",
            bot.name
        )));
    }
    let exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM mailbox_group_members WHERE group_id = $1 AND bot_id = $2",
    )
    .bind(&group.id)
    .bind(&bot.id)
    .fetch_one(pool)
    .await?;
    if exists == 0 {
        sqlx::query("INSERT INTO mailbox_group_members (group_id, bot_id) VALUES ($1, $2)")
            .bind(&group.id)
            .bind(&bot.id)
            .execute(pool)
            .await?;
    }
    get(pool, &group.squad_id, &group.id).await
}

/// Removes one bot from one group. Removing a bot that is not a member changes nothing.
///
/// The bot is resolved by name or identifier anywhere, because it may have left the squad since it
/// was added; the membership row is still the group's to remove.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the group or bot does not exist, and
/// [`AerieError::Storage`] when the row cannot be deleted.
pub async fn remove_member(pool: &AnyPool, squad: &str, group: &str, bot: &str) -> Result<Group> {
    let group = get(pool, squad, group).await?;
    let bot = crate::bots::resolve(pool, bot).await?;
    sqlx::query("DELETE FROM mailbox_group_members WHERE group_id = $1 AND bot_id = $2")
        .bind(&group.id)
        .bind(&bot.id)
        .execute(pool)
        .await?;
    get(pool, &group.squad_id, &group.id).await
}

/// Returns the enabled members of a group that a sender in its squad may reach, excluding the sender.
///
/// This is the routing answer a group message uses: the group must belong to the sender's squad, the
/// sender must be in that squad, and only bots still in the squad and enabled are returned. A member
/// that left the squad is skipped, and the sender is never one of its own recipients.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the squad has no such group, [`AerieError::Invalid`] when
/// the sender is not in the squad, and [`AerieError::Storage`] when the rows cannot be read.
pub async fn members_for(
    pool: &AnyPool,
    squad: &str,
    group: &str,
    sender: &str,
) -> Result<Vec<String>> {
    let squad = squad.trim();
    let group = get(pool, squad, group).await?;
    let squad_name = squad_name(pool, squad).await?;
    if !crate::membership::is_member(pool, squad, sender).await? {
        return Err(AerieError::Invalid(format!(
            "{sender:?} is not in squad {squad_name:?}; a group message must come from a member of \
             the group's squad"
        )));
    }
    let rows = sqlx::query(
        "SELECT b.name FROM mailbox_group_members m JOIN bots b ON b.id = m.bot_id \
         WHERE m.group_id = $1 AND b.squad_id = $2 AND b.enabled = 1 AND b.name <> $3 \
         ORDER BY b.name, b.id",
    )
    .bind(&group.id)
    .bind(squad)
    .bind(sender.trim())
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| row.get::<String, _>("name"))
        .collect())
}

/// Returns the enabled members of another squad's group for a sender under a live grant.
///
/// The sender must be a member of `from_squad`, and a live directional grant must exist from
/// `from_squad` to `to_squad`. The group is looked up in `to_squad`; members who left that squad or
/// are disabled are skipped, and the sender is never returned.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the target squad has no such group, [`AerieError::Invalid`]
/// when the sender is not in `from_squad` or no live grant permits the crossing, and
/// [`AerieError::Storage`] when the rows cannot be read.
pub async fn members_for_cross(
    pool: &AnyPool,
    from_squad: &str,
    to_squad: &str,
    group: &str,
    sender: &str,
) -> Result<Vec<String>> {
    let from_squad = from_squad.trim();
    let to_squad = to_squad.trim();
    if !crate::membership::is_member(pool, from_squad, sender).await? {
        return Err(AerieError::Invalid(format!(
            "{sender:?} is not in the sending squad; a cross-squad group message must come from \
             its own squad"
        )));
    }
    if crate::mailbox_grants::live(pool, from_squad, to_squad)
        .await?
        .is_none()
    {
        return Err(AerieError::Invalid(format!(
            "there is no live grant from the sender's squad to squad {to_squad:?}; a person makes \
             one with `aerie-hub message grant`"
        )));
    }
    let group = get(pool, to_squad, group).await?;
    let rows = sqlx::query(
        "SELECT b.name FROM mailbox_group_members m JOIN bots b ON b.id = m.bot_id \
         WHERE m.group_id = $1 AND b.squad_id = $2 AND b.enabled = 1 AND b.name <> $3 \
         ORDER BY b.name, b.id",
    )
    .bind(&group.id)
    .bind(to_squad)
    .bind(sender.trim())
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| row.get::<String, _>("name"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> crate::Store {
        crate::Store::open_memory().await.unwrap()
    }

    async fn squad(store: &crate::Store, name: &str) -> String {
        crate::squads::add(store.pool(), "owner", name)
            .await
            .unwrap()
    }

    async fn bot(store: &crate::Store, name: &str, squad: &str) -> String {
        let id = crate::bots::add(store.pool(), name, "", "").await.unwrap();
        if !squad.is_empty() {
            crate::membership::join(store.pool(), squad, name)
                .await
                .unwrap();
        }
        id
    }

    #[tokio::test]
    async fn a_group_belongs_to_one_squad_and_its_name_is_unique_there() {
        let store = store().await;
        let alpha = squad(&store, "alpha").await;
        let beta = squad(&store, "beta").await;
        let group = create(store.pool(), &alpha, "reviewers").await.unwrap();
        assert_eq!(group.squad_id, alpha);
        assert_eq!(list(store.pool(), &alpha).await.unwrap().len(), 1);
        assert!(list(store.pool(), &beta).await.unwrap().is_empty());
        assert!(
            create(store.pool(), &alpha, "reviewers").await.is_err(),
            "a name is unique inside the squad"
        );
        // The same name in another squad is a different group.
        let other = create(store.pool(), &beta, "reviewers").await.unwrap();
        assert_ne!(group.id, other.id);
        // A group identifier from beta is not addressable through alpha.
        let refused = get(store.pool(), &alpha, &other.id).await.unwrap_err();
        assert!(
            refused.message().contains("no group"),
            "{}",
            refused.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn only_a_member_of_the_squad_can_be_added() {
        let store = store().await;
        let alpha = squad(&store, "alpha").await;
        let beta = squad(&store, "beta").await;
        let group = create(store.pool(), &alpha, "reviewers").await.unwrap();
        bot(&store, "Local", &alpha).await;
        bot(&store, "Remote", &beta).await;
        let added = add_member(store.pool(), &alpha, &group.id, "Local")
            .await
            .unwrap();
        assert_eq!(added.members.len(), 1);
        let refused = add_member(store.pool(), &alpha, &group.id, "Remote")
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("not in squad"),
            "{}",
            refused.message()
        );
        // Removing a member is scoped too.
        let removed = remove_member(store.pool(), &alpha, &group.id, "Local")
            .await
            .unwrap();
        assert!(removed.members.is_empty());
        // A foreign group cannot be changed through this squad.
        let beta_group = create(store.pool(), &beta, "reviewers").await.unwrap();
        assert!(
            add_member(store.pool(), &alpha, &beta_group.id, "Local")
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_send_reaches_enabled_squad_members_and_never_the_sender() {
        let store = store().await;
        let alpha = squad(&store, "alpha").await;
        let beta = squad(&store, "beta").await;
        let group = create(store.pool(), &alpha, "reviewers").await.unwrap();
        bot(&store, "Sender", &alpha).await;
        bot(&store, "Verifier One", &alpha).await;
        bot(&store, "Verifier Two", &alpha).await;
        bot(&store, "Outsider", &beta).await;
        for member in ["Sender", "Verifier One", "Verifier Two"] {
            add_member(store.pool(), &alpha, &group.id, member)
                .await
                .unwrap();
        }
        // A bot in another squad is refused before it can join.
        assert!(
            add_member(store.pool(), &alpha, &group.id, "Outsider")
                .await
                .is_err()
        );
        crate::bots::set_enabled(store.pool(), "Verifier Two", false)
            .await
            .unwrap();
        let reached = members_for(store.pool(), &alpha, &group.id, "Sender")
            .await
            .unwrap();
        assert_eq!(reached, vec!["Verifier One".to_owned()]);
        // The sender must be in the group's squad.
        let refused = members_for(store.pool(), &alpha, &group.id, "Outsider")
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("not in squad"),
            "{}",
            refused.message()
        );
        // The same group name in another squad is not reachable through alpha.
        create(store.pool(), &beta, "reviewers").await.unwrap();
        let foreign = members_for(store.pool(), &beta, &group.id, "Outsider")
            .await
            .unwrap_err();
        assert!(
            foreign.message().contains("no group"),
            "{}",
            foreign.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn deleting_a_group_deletes_its_membership() {
        let store = store().await;
        let alpha = squad(&store, "alpha").await;
        let group = create(store.pool(), &alpha, "reviewers").await.unwrap();
        bot(&store, "Verifier", &alpha).await;
        add_member(store.pool(), &alpha, &group.id, "Verifier")
            .await
            .unwrap();
        delete(store.pool(), &alpha, &group.id).await.unwrap();
        assert!(list(store.pool(), &alpha).await.unwrap().is_empty());
        let members: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mailbox_group_members")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(members, 0);
        // Deleting it again is a not-found answer, not a silent success.
        assert!(delete(store.pool(), &alpha, &group.id).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn a_granted_group_crossing_reaches_only_the_target_squads_members() {
        let store = store().await;
        let bootstrap = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let owner = bootstrap.user_id.to_string();
        let alpha = squad(&store, "alpha").await;
        let beta = squad(&store, "beta").await;
        let group = create(store.pool(), &beta, "reviewers").await.unwrap();
        bot(&store, "Sender", &alpha).await;
        bot(&store, "Beta One", &beta).await;
        bot(&store, "Beta Two", &beta).await;
        add_member(store.pool(), &beta, &group.id, "Beta One")
            .await
            .unwrap();
        add_member(store.pool(), &beta, &group.id, "Beta Two")
            .await
            .unwrap();
        crate::bots::set_enabled(store.pool(), "Beta Two", false)
            .await
            .unwrap();
        // Without a grant the foreign group is refused.
        let refused = members_for_cross(store.pool(), &alpha, &beta, "reviewers", "Sender")
            .await
            .unwrap_err();
        assert!(refused.message().contains("grant"), "{}", refused.message());
        // A grant from alpha to beta permits the crossing; the reverse does not.
        crate::mailbox_grants::create(store.pool(), &alpha, &beta, &owner)
            .await
            .unwrap();
        let reached = members_for_cross(store.pool(), &alpha, &beta, "reviewers", "Sender")
            .await
            .unwrap();
        assert_eq!(reached, vec!["Beta One".to_owned()]);
        assert!(
            members_for_cross(store.pool(), &beta, &alpha, "reviewers", "Sender")
                .await
                .is_err()
        );
        // A sender outside the sending squad is refused even with a grant.
        assert!(
            members_for_cross(store.pool(), &alpha, &beta, "reviewers", "Beta One")
                .await
                .is_err()
        );
    }
}
