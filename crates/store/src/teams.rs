//! Teams, members, roles, and the bindings that grant something.
//!
//! Version 1 has one owner, and this module is the first slice of the layer that
//! lets other people in without weakening that. Three ideas carry it, and the
//! separation between the second and the third is the whole design:
//!
//! - A **team** is a named group of members.
//! - A **role** is data: a name and a list of permissions. A role grants nothing
//!   on its own, which is why it is not the thing a member holds.
//! - A **binding** is where a grant lives: a role, a member, and a scope. Without
//!   a binding, a member with a role has no permission anywhere, and a query that
//!   returned permissions from roles alone would be wrong in the permissive
//!   direction — the direction that matters.
//!
//! A permission is a string like `project.approve`. It is a name and not a bit
//! field so that a review can read it, and so that a role added by a team is the
//! same kind of thing as one that was shipped.
//!
//! Visibility is the other half. A record that a team can reach carries a
//! visibility level, and `private` is the default: the owner of the row is the
//! only reader, and that includes a `team_owner`, who administers members and
//! roles and does not read their work. `conversations_visible_to` is the one
//! place that decides, so an API route cannot answer the question differently
//! from the interface.

use std::collections::BTreeSet;

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// One team member.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Member {
    /// The membership identifier. Bindings name this, not the user.
    pub id: String,
    /// The user account.
    pub user_id: String,
    /// The name shown in the interface.
    pub display_name: String,
    /// `invited`, `active`, `suspended`, or `left`.
    pub status: String,
    /// When the membership started, in Unix seconds.
    pub joined_at: i64,
}

/// One role, as the store holds it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Role {
    /// The role identifier.
    pub id: String,
    /// The role name, which is what a binding names.
    pub name: String,
    /// True when the role was seeded rather than created by a team.
    pub is_builtin: bool,
    /// The permissions, in the order the row holds them.
    pub permissions: Vec<String>,
}

/// A visibility level that a record can carry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Visibility {
    /// The owner of the row, and nobody else.
    Private,
    /// Active members of the row's team.
    Team,
}

impl Visibility {
    /// Returns the stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Team => "team",
        }
    }
}

/// Creates a team and returns its identifier.
///
/// The creator becomes an active member with the `team_owner` role, because a
/// team with no owner is a team that cannot be administered from the first
/// moment — and the rule that keeps an owner is enforced when bindings change.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the name or the slug is empty, and
/// [`AerieError::Storage`] when the insert fails, for example on a slug that is
/// already taken.
pub async fn create(pool: &AnyPool, name: &str, slug: &str, created_by: &str) -> Result<String> {
    let name = name.trim();
    let slug = slug.trim();
    if name.is_empty() {
        return Err(AerieError::Invalid("the team name is empty".to_owned()));
    }
    if slug.is_empty() {
        return Err(AerieError::Invalid("the team slug is empty".to_owned()));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    sqlx::query(
        "INSERT INTO teams (id, name, slug, created_by, created_at) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(&id)
    .bind(name)
    .bind(slug)
    .bind(created_by)
    .bind(now)
    .execute(pool)
    .await?;
    let member = add_member(pool, &id, created_by, "active").await?;
    bind(pool, &id, &member, "team_owner", "team", &id, created_by).await?;
    Ok(id)
}

/// Adds one person to a team and returns the membership identifier.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an unknown status, and
/// [`AerieError::Storage`] when the insert fails, for example when the person is
/// already a member.
pub async fn add_member(
    pool: &AnyPool,
    team_id: &str,
    user_id: &str,
    status: &str,
) -> Result<String> {
    if !matches!(status, "invited" | "active" | "suspended" | "left") {
        return Err(AerieError::Invalid(format!(
            "a membership status is invited, active, suspended, or left, not {status:?}"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO team_members (id, team_id, user_id, status, joined_at) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(&id)
    .bind(team_id)
    .bind(user_id)
    .bind(status)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(id)
}

/// Returns a team's members, in the order they joined.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn members(pool: &AnyPool, team_id: &str) -> Result<Vec<Member>> {
    let rows = sqlx::query(
        "SELECT id, user_id, display_name, status, joined_at FROM team_members \
         WHERE team_id = $1 ORDER BY joined_at, id",
    )
    .bind(team_id)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        out.push(Member {
            id: row.try_get("id")?,
            user_id: row.try_get("user_id")?,
            display_name: row.try_get("display_name")?,
            status: row.try_get("status")?,
            joined_at: row.try_get("joined_at")?,
        });
    }
    Ok(out)
}

/// Returns the roles a team can use: the seeded ones and its own.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query or a permissions row fails to
/// parse.
pub async fn roles(pool: &AnyPool, team_id: &str) -> Result<Vec<Role>> {
    let rows = sqlx::query(
        "SELECT id, name, is_builtin, permissions_json FROM roles \
         WHERE team_id IS NULL OR team_id = $1 ORDER BY name",
    )
    .bind(team_id)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let json: String = row.try_get("permissions_json")?;
        let permissions: Vec<String> = serde_json::from_str(&json).map_err(|e| {
            AerieError::Storage(format!("the permissions of a role are not a list: {e}"))
        })?;
        out.push(Role {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            is_builtin: row.try_get::<i64, _>("is_builtin")? == 1,
            permissions,
        });
    }
    Ok(out)
}

/// Grants one role to one member on one scope, and returns the binding.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the team, the member, or the role does
/// not exist, and [`AerieError::Storage`] when the insert fails.
pub async fn bind(
    pool: &AnyPool,
    team_id: &str,
    member_id: &str,
    role_name: &str,
    scope_type: &str,
    scope_id: &str,
    granted_by: &str,
) -> Result<String> {
    if !matches!(scope_type, "project" | "team" | "machine") {
        return Err(AerieError::Invalid(format!(
            "a binding scope is project, team, or machine, not {scope_type:?}"
        )));
    }
    let role: Option<(String,)> = sqlx::query_as(
        "SELECT id FROM roles WHERE name = $1 AND (team_id IS NULL OR team_id = $2) \
         ORDER BY team_id IS NULL LIMIT 1",
    )
    .bind(role_name)
    .bind(team_id)
    .fetch_optional(pool)
    .await?;
    let Some((role_id,)) = role else {
        return Err(AerieError::NotFound(format!("a role named {role_name:?}")));
    };
    let member: Option<(String,)> =
        sqlx::query_as("SELECT id FROM team_members WHERE id = $1 AND team_id = $2")
            .bind(member_id)
            .bind(team_id)
            .fetch_optional(pool)
            .await?;
    if member.is_none() {
        return Err(AerieError::NotFound(format!(
            "a member {member_id} in team {team_id}"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO role_bindings \
         (id, team_id, member_id, role_id, scope_type, scope_id, granted_by, granted_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(&id)
    .bind(team_id)
    .bind(member_id)
    .bind(&role_id)
    .bind(scope_type)
    .bind(scope_id)
    .bind(granted_by)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(id)
}

/// Removes one binding.
///
/// A team keeps at least one active member holding `team_owner` on the team
/// scope. The rule is here rather than in a trigger because it is a statement
/// about a set of rows — the same reason the account rule is in `users`.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the removal would leave the team
/// without an owner, and [`AerieError::NotFound`] when the binding is not there.
pub async fn unbind(pool: &AnyPool, binding_id: &str) -> Result<()> {
    let row = sqlx::query(
        "SELECT b.team_id, b.member_id, r.name, b.scope_type FROM role_bindings b \
         JOIN roles r ON r.id = b.role_id WHERE b.id = $1",
    )
    .bind(binding_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Err(AerieError::NotFound(format!("a binding {binding_id}")));
    };
    let team_id: String = row.try_get("team_id")?;
    let role: String = row.try_get("name")?;
    if role == "team_owner" {
        let others: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM role_bindings b \
             JOIN roles r ON r.id = b.role_id \
             JOIN team_members m ON m.id = b.member_id \
             WHERE b.team_id = $1 AND b.id != $2 AND r.name = 'team_owner' \
             AND m.status = 'active'",
        )
        .bind(&team_id)
        .bind(binding_id)
        .fetch_one(pool)
        .await?;
        if others.0 == 0 {
            return Err(AerieError::PolicyDenied(
                "this is the last team owner, and a team always has one".to_owned(),
            ));
        }
    }
    sqlx::query("DELETE FROM role_bindings WHERE id = $1")
        .bind(binding_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Returns the permissions a member holds on one scope.
///
/// A role that is not bound, or a binding that has expired, grants nothing. The
/// answer is a set, because two bindings may name the same permission.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query or a permissions row fails.
pub async fn permissions(
    pool: &AnyPool,
    member_id: &str,
    scope_type: &str,
    scope_id: &str,
) -> Result<BTreeSet<String>> {
    let rows = sqlx::query(
        "SELECT r.permissions_json FROM role_bindings b \
         JOIN roles r ON r.id = b.role_id \
         JOIN team_members m ON m.id = b.member_id \
         WHERE b.member_id = $1 AND b.scope_type = $2 AND b.scope_id = $3 \
         AND m.status = 'active' \
         AND (b.expires_at IS NULL OR b.expires_at > $4)",
    )
    .bind(member_id)
    .bind(scope_type)
    .bind(scope_id)
    .bind(now_unix())
    .fetch_all(pool)
    .await?;
    let mut out = BTreeSet::new();
    for row in &rows {
        let json: String = row.try_get("permissions_json")?;
        let permissions: Vec<String> = serde_json::from_str(&json).map_err(|e| {
            AerieError::Storage(format!("the permissions of a role are not a list: {e}"))
        })?;
        out.extend(permissions);
    }
    Ok(out)
}

/// Sets the visibility of one conversation.
///
/// A conversation becomes team-visible only when it belongs to a team, and a
/// conversation that belongs to no team cannot be shared — a share without a
/// group to share with is a mistake in the request, not a level to store.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the conversation is not there, and
/// [`AerieError::Invalid`] when the level cannot apply to it.
pub async fn set_conversation_visibility(
    pool: &AnyPool,
    conversation_id: &str,
    visibility: Visibility,
) -> Result<()> {
    let row = sqlx::query("SELECT team_id FROM conversations WHERE id = $1")
        .bind(conversation_id)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Err(AerieError::NotFound(format!(
            "a conversation {conversation_id}"
        )));
    };
    let team_id: Option<String> = row.try_get("team_id")?;
    if visibility == Visibility::Team && team_id.is_none() {
        return Err(AerieError::Invalid(
            "a conversation that belongs to no team cannot be shared".to_owned(),
        ));
    }
    sqlx::query("UPDATE conversations SET visibility = $1 WHERE id = $2")
        .bind(visibility.as_str())
        .bind(conversation_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Returns the identifiers of the conversations one person can read.
///
/// Three ways in, and no fourth: the person owns the row; or the row is
/// team-visible and the person is an active member of that team. A `team_owner`
/// is a member like any other here, because administration is not reading — the
/// level is `private` until the owner of the row shares the row.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn conversations_visible_to(pool: &AnyPool, user_id: &str) -> Result<Vec<String>> {
    let rows = sqlx::query(
        "SELECT DISTINCT c.id, c.created_at FROM conversations c \
         LEFT JOIN team_members m ON m.team_id = c.team_id \
         WHERE c.owner_user_id = $1 \
            OR (c.visibility = 'team' AND m.user_id = $1 AND m.status = 'active') \
         ORDER BY c.created_at DESC, c.id",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        out.push(row.try_get::<String, _>("id")?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    /// A store with two accounts, so a team has somebody to hold a role.
    async fn store_with_two_people() -> (Store, String, String) {
        let store = Store::open_memory().await.unwrap();
        let alice = crate::users::create(
            store.pool(),
            "alice",
            "a long team password 1",
            crate::users::Role::Owner,
        )
        .await
        .unwrap();
        let bob = crate::users::create(
            store.pool(),
            "bob",
            "a long team password 2",
            crate::users::Role::Member,
        )
        .await
        .unwrap();
        (store, alice.id, bob.id)
    }

    #[tokio::test]
    async fn a_creator_owns_the_team_it_creates() {
        let (store, alice, _bob) = store_with_two_people().await;
        let team = create(store.pool(), "Lab", "lab", &alice).await.unwrap();
        let members = members(store.pool(), &team).await.unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].user_id, alice);
        let permissions = permissions(store.pool(), &members[0].id, "team", &team)
            .await
            .unwrap();
        assert!(permissions.contains("members.manage"), "{permissions:?}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_role_with_no_binding_grants_nothing() {
        let (store, alice, bob) = store_with_two_people().await;
        let team = create(store.pool(), "Lab", "lab", &alice).await.unwrap();
        let bob_member = add_member(store.pool(), &team, &bob, "active")
            .await
            .unwrap();
        // The reviewer role exists and is listed for the team; bob holds no
        // binding on it, so it grants nothing anywhere.
        let names: Vec<String> = roles(store.pool(), &team)
            .await
            .unwrap()
            .into_iter()
            .map(|role| role.name)
            .collect();
        assert!(names.contains(&"reviewer".to_owned()), "{names:?}");
        let permissions = permissions(store.pool(), &bob_member, "team", &team)
            .await
            .unwrap();
        assert!(permissions.is_empty(), "{permissions:?}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_bound_role_grants_its_permissions_on_its_scope_only() {
        let (store, alice, bob) = store_with_two_people().await;
        let team = create(store.pool(), "Lab", "lab", &alice).await.unwrap();
        let bob_member = add_member(store.pool(), &team, &bob, "active")
            .await
            .unwrap();
        bind(
            store.pool(),
            &team,
            &bob_member,
            "reviewer",
            "project",
            "p-1",
            &alice,
        )
        .await
        .unwrap();
        let on_project = permissions(store.pool(), &bob_member, "project", "p-1")
            .await
            .unwrap();
        assert!(on_project.contains("review.sign"), "{on_project:?}");
        let elsewhere = permissions(store.pool(), &bob_member, "project", "p-2")
            .await
            .unwrap();
        assert!(elsewhere.is_empty(), "{elsewhere:?}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_suspended_member_holds_nothing() {
        let (store, alice, bob) = store_with_two_people().await;
        let team = create(store.pool(), "Lab", "lab", &alice).await.unwrap();
        let bob_member = add_member(store.pool(), &team, &bob, "active")
            .await
            .unwrap();
        bind(
            store.pool(),
            &team,
            &bob_member,
            "reviewer",
            "project",
            "p-1",
            &alice,
        )
        .await
        .unwrap();
        sqlx::query("UPDATE team_members SET status = 'suspended' WHERE id = $1")
            .bind(&bob_member)
            .execute(store.pool())
            .await
            .unwrap();
        let permissions = permissions(store.pool(), &bob_member, "project", "p-1")
            .await
            .unwrap();
        assert!(permissions.is_empty(), "{permissions:?}");
        store.close().await;
    }

    #[tokio::test]
    async fn an_expired_binding_grants_nothing() {
        let (store, alice, bob) = store_with_two_people().await;
        let team = create(store.pool(), "Lab", "lab", &alice).await.unwrap();
        let bob_member = add_member(store.pool(), &team, &bob, "active")
            .await
            .unwrap();
        let binding = bind(
            store.pool(),
            &team,
            &bob_member,
            "reviewer",
            "project",
            "p-1",
            &alice,
        )
        .await
        .unwrap();
        sqlx::query("UPDATE role_bindings SET expires_at = $1 WHERE id = $2")
            .bind(now_unix() - 1)
            .bind(&binding)
            .execute(store.pool())
            .await
            .unwrap();
        let permissions = permissions(store.pool(), &bob_member, "project", "p-1")
            .await
            .unwrap();
        assert!(permissions.is_empty(), "{permissions:?}");
        store.close().await;
    }

    #[tokio::test]
    async fn the_last_team_owner_cannot_be_removed() {
        let (store, alice, bob) = store_with_two_people().await;
        let team = create(store.pool(), "Lab", "lab", &alice).await.unwrap();
        let owner_binding: (String,) = sqlx::query_as(
            "SELECT b.id FROM role_bindings b JOIN roles r ON r.id = b.role_id \
             WHERE b.team_id = $1 AND r.name = 'team_owner'",
        )
        .bind(&team)
        .fetch_one(store.pool())
        .await
        .unwrap();
        let refused = unbind(store.pool(), &owner_binding.0).await;
        assert!(refused.is_err(), "the only owner was removed");

        // A second owner makes the first one removable, and then the second is
        // the last and is refused in its turn.
        let bob_member = add_member(store.pool(), &team, &bob, "active")
            .await
            .unwrap();
        let second = bind(
            store.pool(),
            &team,
            &bob_member,
            "team_owner",
            "team",
            &team,
            &alice,
        )
        .await
        .unwrap();
        unbind(store.pool(), &owner_binding.0).await.unwrap();
        assert!(unbind(store.pool(), &second).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn a_private_conversation_is_read_by_its_owner_and_no_one_else() {
        let (store, alice, bob) = store_with_two_people().await;
        let team = create(store.pool(), "Lab", "lab", &alice).await.unwrap();
        add_member(store.pool(), &team, &bob, "active")
            .await
            .unwrap();
        let conversation = crate::conversations::create(store.pool(), &alice, "notes")
            .await
            .unwrap();
        sqlx::query("UPDATE conversations SET team_id = $1 WHERE id = $2")
            .bind(&team)
            .bind(&conversation)
            .execute(store.pool())
            .await
            .unwrap();

        // The owner of the team administers members and roles. It does not read
        // the work of another person.
        let alice_sees = conversations_visible_to(store.pool(), &alice)
            .await
            .unwrap();
        assert!(alice_sees.contains(&conversation));
        let bob_sees = conversations_visible_to(store.pool(), &bob).await.unwrap();
        assert!(
            !bob_sees.contains(&conversation),
            "a team member read a private conversation"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_team_visible_conversation_is_read_by_active_members_only() {
        let (store, alice, bob) = store_with_two_people().await;
        let team = create(store.pool(), "Lab", "lab", &alice).await.unwrap();
        let bob_member = add_member(store.pool(), &team, &bob, "active")
            .await
            .unwrap();
        let conversation = crate::conversations::create(store.pool(), &alice, "shared notes")
            .await
            .unwrap();
        sqlx::query("UPDATE conversations SET team_id = $1 WHERE id = $2")
            .bind(&team)
            .bind(&conversation)
            .execute(store.pool())
            .await
            .unwrap();
        set_conversation_visibility(store.pool(), &conversation, Visibility::Team)
            .await
            .unwrap();

        let bob_sees = conversations_visible_to(store.pool(), &bob).await.unwrap();
        assert!(bob_sees.contains(&conversation), "{bob_sees:?}");

        sqlx::query("UPDATE team_members SET status = 'suspended' WHERE id = $1")
            .bind(&bob_member)
            .execute(store.pool())
            .await
            .unwrap();
        let bob_sees = conversations_visible_to(store.pool(), &bob).await.unwrap();
        assert!(
            !bob_sees.contains(&conversation),
            "a suspended member kept reading a shared conversation"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_conversation_in_no_team_cannot_be_shared() {
        let (store, alice, _bob) = store_with_two_people().await;
        let conversation = crate::conversations::create(store.pool(), &alice, "mine")
            .await
            .unwrap();
        let refused =
            set_conversation_visibility(store.pool(), &conversation, Visibility::Team).await;
        assert!(refused.is_err(), "a personal conversation was shared");
        store.close().await;
    }
}
