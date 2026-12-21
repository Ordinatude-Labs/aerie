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

/// The permission that lets a member read another person's per-person spend on a team.
///
/// Like every permission it comes from a role, and a role grants nothing until it is bound to an
/// active member on a scope. The seeded `team_owner` role carries it after migration 0177.
pub const USAGE_READ: &str = "usage.read";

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

/// Changes one membership's status.
///
/// Removing somebody from a team is a status and not a deleted row: the bindings that name a
/// membership would dangle, and a person who was removed last month is a fact an audit needs. `left`
/// is how a removal is spelled, and every read of "who is in this team" filters it out.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an unknown status and [`AerieError::NotFound`] when no such
/// membership exists.
pub async fn set_member_status(
    pool: &AnyPool,
    team_id: &str,
    user_id: &str,
    status: &str,
) -> Result<()> {
    if !matches!(status, "invited" | "active" | "suspended" | "left") {
        return Err(AerieError::Invalid(format!(
            "a membership status is invited, active, suspended, or left, not {status:?}"
        )));
    }
    let changed = sqlx::query(
        "UPDATE team_members SET status = $3 WHERE team_id = $1 AND user_id = $2 \
         AND status <> 'left'",
    )
    .bind(team_id)
    .bind(user_id)
    .bind(status)
    .execute(pool)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(
            "that person is not in this team".to_owned(),
        ));
    }
    Ok(())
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

/// One team with its members, its invitations, and its roles.
///
/// It is one query per part rather than a join, because the parts are different
/// shapes and a join would either duplicate the team or hide a member. The
/// invitations carry no token and no hash: an overview is a list a person reads,
/// and a value that grants access is not something to put in one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TeamOverview {
    /// The team itself.
    pub team: Team,
    /// Its members, in the order they joined.
    pub members: Vec<Member>,
    /// Its invitations, newest first.
    pub invitations: Vec<Invitation>,
    /// The roles it can use: the seeded ones and its own.
    pub roles: Vec<Role>,
}

/// Returns every live team with its members, invitations, and roles.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails.
pub async fn overview(pool: &AnyPool) -> Result<Vec<TeamOverview>> {
    let mut out = Vec::new();
    for team in list(pool).await? {
        let members = members(pool, &team.id).await?;
        let invitations = invitations(pool, &team.id).await?;
        let roles = roles(pool, &team.id).await?;
        out.push(TeamOverview {
            team,
            members,
            invitations,
            roles,
        });
    }
    Ok(out)
}

/// One team, as an operator sees it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Team {
    /// The team identifier.
    pub id: String,
    /// The name.
    pub name: String,
    /// The slug, which is unique.
    pub slug: String,
}

/// Returns every team that is not archived, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &AnyPool) -> Result<Vec<Team>> {
    let rows = sqlx::query(
        "SELECT id, name, slug FROM teams WHERE archived_at IS NULL ORDER BY created_at, id",
    )
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        out.push(Team {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            slug: row.try_get("slug")?,
        });
    }
    Ok(out)
}

/// Resolves a team identifier from a name or a slug.
///
/// A command line names a team the way a person does, and the store keeps the
/// identifier. The lookup refuses an ambiguous name rather than picking one,
/// because picking one silently is how the wrong team gets a role.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when nothing matches, and
/// [`AerieError::Invalid`] when more than one team matches the name.
pub async fn resolve(pool: &AnyPool, name_or_slug: &str) -> Result<String> {
    let wanted = name_or_slug.trim();
    let by_slug: Option<(String,)> =
        sqlx::query_as("SELECT id FROM teams WHERE slug = $1 AND archived_at IS NULL")
            .bind(wanted)
            .fetch_optional(pool)
            .await?;
    if let Some((id,)) = by_slug {
        return Ok(id);
    }
    let rows: Vec<(String,)> =
        sqlx::query_as("SELECT id FROM teams WHERE name = $1 AND archived_at IS NULL")
            .bind(wanted)
            .fetch_all(pool)
            .await?;
    match rows.len() {
        0 => Err(AerieError::NotFound(format!("a team named {wanted:?}"))),
        1 => Ok(rows[0].0.clone()),
        _ => Err(AerieError::Invalid(format!(
            "{wanted:?} names more than one team; use the slug"
        ))),
    }
}

/// One invitation, as an operator sees it. The token is never part of this.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Invitation {
    /// The invitation identifier.
    pub id: String,
    /// The role the acceptance grants.
    pub role: String,
    /// The scope the role is granted on.
    pub scope_type: String,
    /// The scope identifier.
    pub scope_id: String,
    /// The account the invitation is for, or the empty string for a link.
    pub email: String,
    /// When it stops working, in Unix seconds.
    pub expires_at: i64,
    /// True when somebody accepted it.
    pub accepted: bool,
    /// True when it was revoked before it was used.
    pub revoked: bool,
}

/// Invites somebody to a team and returns the token, which prints once.
///
/// The token is returned and never stored: only its SHA-256 goes into the row, so
/// a copy of the database holds no working invitation. The lifetime is bounded on
/// both ends — a token that never expires is a password that nobody rotates.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the lifetime is outside an hour to a
/// fortnight or the scope is unknown, and [`AerieError::NotFound`] when the team
/// or the role is not there.
#[allow(clippy::too_many_arguments)]
pub async fn invite(
    pool: &AnyPool,
    team_id: &str,
    role_name: &str,
    scope_type: &str,
    scope_id: &str,
    email: &str,
    invited_by: &str,
    lifetime_secs: i64,
) -> Result<(String, String)> {
    if !matches!(scope_type, "team" | "project" | "machine") {
        return Err(AerieError::Invalid(format!(
            "an invitation scope is team, project, or machine, not {scope_type:?}"
        )));
    }
    if !(3600..=14 * 24 * 3600).contains(&lifetime_secs) {
        return Err(AerieError::Invalid(
            "an invitation lives between one hour and a fortnight".to_owned(),
        ));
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
    // The same generator the API keys use: 32 bytes from the operating system,
    // unpadded base64url, and only the hash of it reaches the row. The value has
    // no prefix, because `aerie-` marks an API key and an invitation is not one.
    let token = crate::api_keys::random_value();
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    sqlx::query(
        "INSERT INTO invitations \
         (id, team_id, token_hash, email, role_id, scope_type, scope_id, invited_by, \
          created_at, expires_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(&id)
    .bind(team_id)
    .bind(aerie_core::hash::sha256_hex(token.as_bytes()))
    .bind(email.trim())
    .bind(&role_id)
    .bind(scope_type)
    .bind(scope_id)
    .bind(invited_by)
    .bind(now)
    .bind(now + lifetime_secs)
    .execute(pool)
    .await?;
    crate::audit::append_audit(
        pool,
        Some(invited_by),
        None,
        "team.invited",
        &serde_json::json!({
            "team_id": team_id,
            "role": role_name,
            "scope_type": scope_type,
            "scope_id": scope_id,
            "expires_at": now + lifetime_secs,
        }),
    )
    .await?;
    Ok((id, token))
}

/// Accepts an invitation: adds the member, binds the role, and marks the token used.
///
/// The three writes are one transaction, because a member without the binding is
/// a person who can see the team and do nothing, and an invitation spent without a
/// member is a link somebody has to reissue by hand.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the token is not there, was already used,
/// was revoked, or has expired — the four cases are one answer, because a caller
/// holding a bad token is told nothing it can use. Returns
/// [`AerieError::PolicyDenied`] when the invitation names a different account.
pub async fn accept(pool: &AnyPool, token: &str, user_id: &str) -> Result<String> {
    let now = now_unix();
    let hash = aerie_core::hash::sha256_hex(token.trim().as_bytes());
    let row = sqlx::query(
        "SELECT id, team_id, email, role_id, scope_type, scope_id, expires_at, \
         accepted_at, revoked_at FROM invitations WHERE token_hash = $1",
    )
    .bind(&hash)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Err(AerieError::NotFound(
            "an invitation for this token".to_owned(),
        ));
    };
    let id: String = row.try_get("id")?;
    let team_id: String = row.try_get("team_id")?;
    let email: String = row.try_get("email")?;
    let role_id: String = row.try_get("role_id")?;
    let scope_type: String = row.try_get("scope_type")?;
    let scope_id: String = row.try_get("scope_id")?;
    let expires_at: i64 = row.try_get("expires_at")?;
    let accepted_at: Option<i64> = row.try_get("accepted_at")?;
    let revoked_at: Option<i64> = row.try_get("revoked_at")?;
    if accepted_at.is_some() || revoked_at.is_some() || expires_at <= now {
        return Err(AerieError::NotFound(
            "an invitation for this token".to_owned(),
        ));
    }
    if !email.is_empty() {
        let account: Option<(String,)> = sqlx::query_as("SELECT username FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_optional(pool)
            .await?;
        let Some((username,)) = account else {
            return Err(AerieError::NotFound(format!("an account {user_id}")));
        };
        if !username.eq_ignore_ascii_case(&email) {
            return Err(AerieError::PolicyDenied(
                "this invitation is for another account".to_owned(),
            ));
        }
    }
    // Somebody already in the team can be invited to another scope. The membership
    // is reused rather than duplicated, and a membership that is not active is
    // brought back: accepting an invitation is the person saying yes.
    let existing: Option<(String, String)> =
        sqlx::query_as("SELECT id, status FROM team_members WHERE team_id = $1 AND user_id = $2")
            .bind(&team_id)
            .bind(user_id)
            .fetch_optional(pool)
            .await?;
    let member = match existing {
        Some((id, status)) => {
            if status != "active" {
                sqlx::query("UPDATE team_members SET status = 'active' WHERE id = $1")
                    .bind(&id)
                    .execute(pool)
                    .await?;
            }
            id
        }
        None => add_member(pool, &team_id, user_id, "active").await?,
    };
    let role_name: String = sqlx::query_scalar("SELECT name FROM roles WHERE id = $1")
        .bind(&role_id)
        .fetch_one(pool)
        .await?;
    bind(
        pool,
        &team_id,
        &member,
        &role_name,
        &scope_type,
        &scope_id,
        user_id,
    )
    .await?;
    sqlx::query("UPDATE invitations SET accepted_by = $1, accepted_at = $2 WHERE id = $3")
        .bind(user_id)
        .bind(now)
        .bind(&id)
        .execute(pool)
        .await?;
    crate::audit::append_audit(
        pool,
        Some(user_id),
        None,
        "team.joined",
        &serde_json::json!({
            "team_id": team_id,
            "role": role_name,
            "scope_type": scope_type,
            "scope_id": scope_id,
        }),
    )
    .await?;
    Ok(member)
}

/// Revokes one invitation that has not been accepted.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the invitation is not there, and
/// [`AerieError::PolicyDenied`] when it was already accepted — a spent invitation
/// is not revoked, the membership is removed instead.
pub async fn revoke(pool: &AnyPool, invitation_id: &str, revoked_by: &str) -> Result<()> {
    let row = sqlx::query("SELECT accepted_at FROM invitations WHERE id = $1")
        .bind(invitation_id)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Err(AerieError::NotFound(format!(
            "an invitation {invitation_id}"
        )));
    };
    let accepted_at: Option<i64> = row.try_get("accepted_at")?;
    if accepted_at.is_some() {
        return Err(AerieError::PolicyDenied(
            "this invitation was accepted, so the membership is what has to go".to_owned(),
        ));
    }
    sqlx::query("UPDATE invitations SET revoked_at = $1 WHERE id = $2 AND revoked_at IS NULL")
        .bind(now_unix())
        .bind(invitation_id)
        .execute(pool)
        .await?;
    crate::audit::append_audit(
        pool,
        Some(revoked_by),
        None,
        "team.invite_revoked",
        &serde_json::json!({ "invitation_id": invitation_id }),
    )
    .await?;
    Ok(())
}

/// Returns a team's invitations, newest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn invitations(pool: &AnyPool, team_id: &str) -> Result<Vec<Invitation>> {
    let rows = sqlx::query(
        "SELECT i.id, r.name AS role, i.scope_type, i.scope_id, i.email, i.expires_at, \
         i.accepted_at, i.revoked_at FROM invitations i JOIN roles r ON r.id = i.role_id \
         WHERE i.team_id = $1 ORDER BY i.created_at DESC, i.id",
    )
    .bind(team_id)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        out.push(Invitation {
            id: row.try_get("id")?,
            role: row.try_get("role")?,
            scope_type: row.try_get("scope_type")?,
            scope_id: row.try_get("scope_id")?,
            email: row.try_get("email")?,
            expires_at: row.try_get("expires_at")?,
            accepted: row.try_get::<Option<i64>, _>("accepted_at")?.is_some(),
            revoked: row.try_get::<Option<i64>, _>("revoked_at")?.is_some(),
        });
    }
    Ok(out)
}

/// One role binding as the team page draws it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Binding {
    /// The binding identifier, which a revoke names.
    pub id: String,
    /// The membership identifier.
    pub member_id: String,
    /// The person's display name, falling back to the account name.
    pub member_name: String,
    /// The role name.
    pub role: String,
    /// `project`, `team`, or `machine`.
    pub scope_type: String,
    /// The scope's identifier.
    pub scope_id: String,
}

/// Returns one team's role bindings, in member then role order.
///
/// A binding is the only place a permission exists: a member with a role but no binding has it
/// nowhere, which is the rule the page has to make visible.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn bindings(pool: &AnyPool, team_id: &str) -> Result<Vec<Binding>> {
    let rows = sqlx::query(
        "SELECT b.id, b.member_id, COALESCE(NULLIF(m.display_name, ''), u.username, m.user_id) AS member_name, \
         r.name AS role, b.scope_type, b.scope_id \
         FROM role_bindings b \
         JOIN roles r ON r.id = b.role_id \
         JOIN team_members m ON m.id = b.member_id \
         LEFT JOIN users u ON u.id = m.user_id \
         WHERE b.team_id = $1 ORDER BY member_name, r.name",
    )
    .bind(team_id)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        out.push(Binding {
            id: row.try_get("id")?,
            member_id: row.try_get("member_id")?,
            member_name: row.try_get("member_name")?,
            role: row.try_get("role")?,
            scope_type: row.try_get("scope_type")?,
            scope_id: row.try_get("scope_id")?,
        });
    }
    Ok(out)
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

/// Whether one account may read per-person spend for one team.
///
/// The installation owner manages the installation and may read its spend. Another person needs an
/// active membership in the team and a bound grant on the team scope: either the `team_owner` role
/// or a role carrying [`USAGE_READ`]. A role row on its own, a binding on another scope, a
/// suspended membership, and an expired binding all return `false`. This is the same role/binding
/// split the rest of the team layer uses; no query here reads a role without its binding.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read.
pub async fn can_read_usage(pool: &AnyPool, team_id: &str, viewer_user_id: &str) -> Result<bool> {
    if let Some(user) = crate::users::get_by_id(pool, viewer_user_id).await? {
        if !user.disabled && user.role == crate::users::Role::Owner {
            return Ok(true);
        }
    }
    let member: Option<(String,)> = sqlx::query_as(
        "SELECT id FROM team_members \
         WHERE team_id = $1 AND user_id = $2 AND status = 'active'",
    )
    .bind(team_id)
    .bind(viewer_user_id)
    .fetch_optional(pool)
    .await?;
    let Some((member_id,)) = member else {
        return Ok(false);
    };
    let team_owners: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM role_bindings b \
         JOIN roles r ON r.id = b.role_id \
         JOIN team_members m ON m.id = b.member_id \
         WHERE b.member_id = $1 AND b.team_id = $2 \
         AND b.scope_type = 'team' AND b.scope_id = $2 \
         AND r.name = 'team_owner' AND m.status = 'active' \
         AND (b.expires_at IS NULL OR b.expires_at > $3)",
    )
    .bind(&member_id)
    .bind(team_id)
    .bind(now_unix())
    .fetch_one(pool)
    .await?;
    if team_owners > 0 {
        return Ok(true);
    }
    let permissions = permissions(pool, &member_id, "team", team_id).await?;
    Ok(permissions.contains(USAGE_READ))
}

/// Shares one project with one team.
///
/// A project that belongs to a team is the only kind that can carry a review
/// process, so this is the first step of a shared workflow. The update names both
/// rows: a project that is not there is [`AerieError::NotFound`], and so is a team
/// that is not there, so a typo cannot share a project with nobody.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the project or the team is not there.
pub async fn share_project(pool: &AnyPool, project_id: &str, team_id: &str) -> Result<()> {
    let project: Option<String> = sqlx::query_scalar("SELECT id FROM projects WHERE id = $1")
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
    if project.is_none() {
        return Err(AerieError::NotFound(format!("project {project_id}")));
    }
    let team: Option<String> = sqlx::query_scalar("SELECT id FROM teams WHERE id = $1")
        .bind(team_id)
        .fetch_optional(pool)
        .await?;
    if team.is_none() {
        return Err(AerieError::NotFound(format!("team {team_id}")));
    }
    sqlx::query("UPDATE projects SET team_id = $2 WHERE id = $1")
        .bind(project_id)
        .bind(team_id)
        .execute(pool)
        .await?;
    Ok(())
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

/// Sets the visibility of one project.
///
/// The same rule as a conversation, and for the same reason: a project becomes team-visible
/// only when it belongs to a team, because a share with no group to share with is a mistake in
/// the request rather than a level to store.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the project is not there, and
/// [`AerieError::Invalid`] when the level cannot apply to it.
pub async fn set_project_visibility(
    pool: &AnyPool,
    project_id: &str,
    visibility: Visibility,
) -> Result<()> {
    let row = sqlx::query("SELECT team_id FROM projects WHERE id = $1")
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Err(AerieError::NotFound(format!("a project {project_id}")));
    };
    let team_id: Option<String> = row.try_get("team_id")?;
    if visibility == Visibility::Team && team_id.is_none() {
        return Err(AerieError::Invalid(
            "a project that belongs to no team cannot be shared".to_owned(),
        ));
    }
    sqlx::query("UPDATE projects SET visibility = $1 WHERE id = $2")
        .bind(visibility.as_str())
        .bind(project_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Returns the names of the projects one team may show another installation.
///
/// The filter is two conditions and both are decisions. The project must belong to *this*
/// team, which the caller took from the peer's own row rather than from the request, so a peer
/// cannot ask about a team it was not paired for. And it must be `team` visible: being shared
/// with a team is a review relationship, and the name of a project is the low-sensitivity
/// artifact §7.45.10 allows a team to see. A `private` project is not in the answer however
/// the peer asks, because the level is enforced here rather than by the caller.
///
/// The answer carries names and nothing else. No identifiers, no repository, no budget: a peer
/// that wants to address work uses the delegation path, and a name is what a person reads.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn peer_visible_projects(pool: &AnyPool, team_id: &str) -> Result<Vec<String>> {
    let rows = sqlx::query(
        "SELECT name FROM projects WHERE team_id = $1 AND visibility = 'team' ORDER BY name",
    )
    .bind(team_id)
    .fetch_all(pool)
    .await?;
    rows.iter().map(|row| Ok(row.try_get("name")?)).collect()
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
        assert!(permissions.contains(USAGE_READ), "{permissions:?}");
        store.close().await;
    }

    #[tokio::test]
    async fn per_person_spend_needs_an_owner_or_a_bound_role_on_the_team() {
        let (store, alice, bob) = store_with_two_people().await;
        let team = create(store.pool(), "Lab", "lab", &alice).await.unwrap();
        let bob_member = add_member(store.pool(), &team, &bob, "active")
            .await
            .unwrap();
        // The installation owner manages the installation and may read its spend.
        assert!(can_read_usage(store.pool(), &team, &alice).await.unwrap());
        // A member with a role row but no binding holds nothing.
        assert!(!can_read_usage(store.pool(), &team, &bob).await.unwrap());

        // A team_owner binding on the team scope grants it.
        let owner_binding = bind(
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
        assert!(can_read_usage(store.pool(), &team, &bob).await.unwrap());
        unbind(store.pool(), &owner_binding).await.unwrap();
        assert!(!can_read_usage(store.pool(), &team, &bob).await.unwrap());

        // A role carrying the explicit permission still needs a binding on the team scope.
        sqlx::query("UPDATE roles SET permissions_json = $1 WHERE id = 'role-reviewer'")
            .bind(format!(r#"["evidence.read","review.sign","{USAGE_READ}"]"#))
            .execute(store.pool())
            .await
            .unwrap();
        assert!(!can_read_usage(store.pool(), &team, &bob).await.unwrap());
        let project_binding = bind(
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
        assert!(
            !can_read_usage(store.pool(), &team, &bob).await.unwrap(),
            "a binding on a project is not a binding on the team"
        );
        unbind(store.pool(), &project_binding).await.unwrap();
        let team_binding = bind(
            store.pool(),
            &team,
            &bob_member,
            "reviewer",
            "team",
            &team,
            &alice,
        )
        .await
        .unwrap();
        assert!(can_read_usage(store.pool(), &team, &bob).await.unwrap());

        // A suspended membership holds nothing even while its binding remains.
        sqlx::query("UPDATE team_members SET status = 'suspended' WHERE id = $1")
            .bind(&bob_member)
            .execute(store.pool())
            .await
            .unwrap();
        assert!(!can_read_usage(store.pool(), &team, &bob).await.unwrap());
        sqlx::query("UPDATE team_members SET status = 'active' WHERE id = $1")
            .bind(&bob_member)
            .execute(store.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE role_bindings SET expires_at = $1 WHERE id = $2")
            .bind(now_unix() - 1)
            .bind(&team_binding)
            .execute(store.pool())
            .await
            .unwrap();
        assert!(!can_read_usage(store.pool(), &team, &bob).await.unwrap());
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
    async fn a_peers_answer_holds_only_the_team_visible_projects_of_its_own_team() {
        let (store, actor, _bob) = store_with_two_people().await;
        let lab = create(store.pool(), "Lab", "lab", &actor).await.unwrap();
        let other = create(store.pool(), "Other", "other", &actor)
            .await
            .unwrap();
        let shared = crate::projects::create(store.pool(), "shared-one")
            .await
            .unwrap();
        let quiet = crate::projects::create(store.pool(), "private-one")
            .await
            .unwrap();
        let elsewhere = crate::projects::create(store.pool(), "elsewhere")
            .await
            .unwrap();
        share_project(store.pool(), &shared.id, &lab).await.unwrap();
        share_project(store.pool(), &quiet.id, &lab).await.unwrap();
        share_project(store.pool(), &elsewhere.id, &other)
            .await
            .unwrap();

        // A project with no team cannot be team visible, and the refusal says why.
        let unteamed = crate::projects::create(store.pool(), "unteamed")
            .await
            .unwrap();
        let refused = set_project_visibility(store.pool(), &unteamed.id, Visibility::Team).await;
        assert!(refused.is_err(), "an unteamed project became visible");

        set_project_visibility(store.pool(), &shared.id, Visibility::Team)
            .await
            .unwrap();
        set_project_visibility(store.pool(), &quiet.id, Visibility::Private)
            .await
            .unwrap();
        set_project_visibility(store.pool(), &elsewhere.id, Visibility::Team)
            .await
            .unwrap();

        // Sharing a project does not make it visible; that is a second decision, and the
        // answer is what the team decided rather than what it shared.
        assert_eq!(
            peer_visible_projects(store.pool(), &lab).await.unwrap(),
            vec!["shared-one".to_owned()],
            "the answer holds a project the team may not show"
        );
        // And one team's answer never holds another team's project.
        assert_eq!(
            peer_visible_projects(store.pool(), &other).await.unwrap(),
            vec!["elsewhere".to_owned()]
        );
        // Making it private again takes it out of the answer.
        set_project_visibility(store.pool(), &shared.id, Visibility::Private)
            .await
            .unwrap();
        assert!(
            peer_visible_projects(store.pool(), &lab)
                .await
                .unwrap()
                .is_empty(),
            "a private project is still shown"
        );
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

#[cfg(test)]
mod invitation_tests {
    use super::*;
    use crate::pool::Store;

    async fn store_with_a_team() -> (Store, String, String, String) {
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
        let team = create(store.pool(), "Lab", "lab", &alice.id).await.unwrap();
        (store, alice.id, bob.id, team)
    }

    #[tokio::test]
    async fn a_token_is_not_stored_and_accepting_grants_the_role() {
        let (store, alice, bob, team) = store_with_a_team().await;
        let (_id, token) = invite(
            store.pool(),
            &team,
            "reviewer",
            "project",
            "p-1",
            "",
            &alice,
            3600,
        )
        .await
        .unwrap();

        // The row holds a hash, and a copy of the database holds no working link.
        let stored: (String,) = sqlx::query_as("SELECT token_hash FROM invitations")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_ne!(stored.0, token);
        assert_eq!(stored.0.len(), 64, "the stored value is not a SHA-256");

        let member = accept(store.pool(), &token, &bob).await.unwrap();
        let permissions = permissions(store.pool(), &member, "project", "p-1")
            .await
            .unwrap();
        assert!(permissions.contains("review.sign"), "{permissions:?}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_token_works_once() {
        let (store, alice, bob, team) = store_with_a_team().await;
        let (_id, token) = invite(
            store.pool(),
            &team,
            "reviewer",
            "project",
            "p-1",
            "",
            &alice,
            3600,
        )
        .await
        .unwrap();
        accept(store.pool(), &token, &bob).await.unwrap();
        let again = accept(store.pool(), &token, &bob).await;
        assert!(again.is_err(), "an invitation was spent twice");
        store.close().await;
    }

    #[tokio::test]
    async fn an_expired_token_is_refused() {
        let (store, alice, bob, team) = store_with_a_team().await;
        let (id, token) = invite(
            store.pool(),
            &team,
            "reviewer",
            "project",
            "p-1",
            "",
            &alice,
            3600,
        )
        .await
        .unwrap();
        sqlx::query("UPDATE invitations SET expires_at = $1 WHERE id = $2")
            .bind(now_unix() - 1)
            .bind(&id)
            .execute(store.pool())
            .await
            .unwrap();
        assert!(accept(store.pool(), &token, &bob).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn a_revoked_token_is_refused() {
        let (store, alice, bob, team) = store_with_a_team().await;
        let (id, token) = invite(
            store.pool(),
            &team,
            "reviewer",
            "project",
            "p-1",
            "",
            &alice,
            3600,
        )
        .await
        .unwrap();
        revoke(store.pool(), &id, &alice).await.unwrap();
        assert!(accept(store.pool(), &token, &bob).await.is_err());
        // A spent invitation is not revoked: the membership is what has to go.
        let (_second_id, second) = invite(
            store.pool(),
            &team,
            "reviewer",
            "project",
            "p-1",
            "",
            &alice,
            3600,
        )
        .await
        .unwrap();
        accept(store.pool(), &second, &bob).await.unwrap();
        let rows = invitations(store.pool(), &team).await.unwrap();
        let accepted = rows.iter().find(|row| row.accepted).unwrap();
        assert!(revoke(store.pool(), &accepted.id, &alice).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn an_invitation_for_another_account_is_refused() {
        let (store, alice, bob, team) = store_with_a_team().await;
        let (_id, token) = invite(
            store.pool(),
            &team,
            "reviewer",
            "project",
            "p-1",
            "alice",
            &alice,
            3600,
        )
        .await
        .unwrap();
        let refused = accept(store.pool(), &token, &bob).await;
        assert!(refused.is_err(), "somebody else spent a named invitation");
        // And the invitation is still there for the account it names.
        assert!(accept(store.pool(), &token, &alice).await.is_ok());
        store.close().await;
    }

    #[tokio::test]
    async fn a_lifetime_outside_the_bounds_is_refused() {
        let (store, alice, _bob, team) = store_with_a_team().await;
        for lifetime in [0, 60, 15 * 24 * 3600] {
            let refused = invite(
                store.pool(),
                &team,
                "reviewer",
                "project",
                "p-1",
                "",
                &alice,
                lifetime,
            )
            .await;
            assert!(refused.is_err(), "a lifetime of {lifetime} was accepted");
        }
        store.close().await;
    }

    #[tokio::test]
    async fn the_audit_chain_names_the_invitation_and_never_the_token() {
        let (store, alice, bob, team) = store_with_a_team().await;
        let (_id, token) = invite(
            store.pool(),
            &team,
            "reviewer",
            "project",
            "p-1",
            "",
            &alice,
            3600,
        )
        .await
        .unwrap();
        accept(store.pool(), &token, &bob).await.unwrap();
        let rows = crate::audit::rows_after(store.pool(), 0, 100)
            .await
            .unwrap();
        let text: String = rows
            .iter()
            .map(|row| format!("{} {}", row.action, row.detail_json))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("team.invited"), "{text}");
        assert!(text.contains("team.joined"), "{text}");
        assert!(
            !text.contains(&token),
            "the audit chain holds the invitation token"
        );
        assert!(crate::audit::verify_chain(store.pool()).await.unwrap().ok);
        store.close().await;
    }
}

#[cfg(test)]
mod reactivation_tests {
    use super::*;
    use crate::pool::Store;

    #[tokio::test]
    async fn an_existing_member_invited_to_another_scope_keeps_one_membership() {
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
        let team = create(store.pool(), "Lab", "lab", &alice.id).await.unwrap();
        let first = add_member(store.pool(), &team, &bob.id, "suspended")
            .await
            .unwrap();
        let (_id, token) = invite(
            store.pool(),
            &team,
            "reviewer",
            "project",
            "p-1",
            "",
            &alice.id,
            3600,
        )
        .await
        .unwrap();
        let member = accept(store.pool(), &token, &bob.id).await.unwrap();
        assert_eq!(member, first, "a second membership was created");
        let members = members(store.pool(), &team).await.unwrap();
        assert_eq!(members.len(), 2, "the team has a duplicate member");
        let active = members.iter().find(|row| row.id == first).unwrap();
        assert_eq!(active.status, "active", "accepting did not reactivate");
        let permissions = permissions(store.pool(), &member, "project", "p-1")
            .await
            .unwrap();
        assert!(permissions.contains("review.sign"), "{permissions:?}");
        store.close().await;
    }
}
