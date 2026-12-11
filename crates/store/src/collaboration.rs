//! Access requests and the decisions that answer them (§7.45.8).
//!
//! A member who lacks another person's provider, machine, project, or resource asks for it. The
//! request waits; nothing is spent while it waits. The target of a request answers it, and an
//! allowance is bounded by its scope, its caps, and its expiry.
//!
//! A provider allowance becomes a [`crate::grants`] row, because the router already asks that table
//! before every call. The request keeps the grant's identifier, so the decision and the permission
//! it created can be read together.
//!
//! A deny-always is remembered per requester, kind, and scope. A later request that matches it is
//! refused with a sentence instead of a row, which is how the requester's agent learns to stop
//! asking.

use aerie_core::{AerieError, Result, now_unix};
use sha2::{Digest, Sha256};
use sqlx::{AnyPool, Row};

use crate::grants::{Caps, Grantee, NewGrant, Purpose};

/// How long a request waits for an answer before it is expired.
pub const REQUEST_TTL_SECS: i64 = 24 * 60 * 60;

/// What is being asked for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// Another person's provider.
    Provider,
    /// Another person's machine.
    Machine,
    /// A project action.
    Project,
    /// A catalogued resource.
    Resource,
}

impl Kind {
    /// Every kind the schema accepts.
    pub const ALL: [Self; 4] = [Self::Provider, Self::Machine, Self::Project, Self::Resource];

    /// The kind as stored.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Machine => "machine",
            Self::Project => "project",
            Self::Resource => "resource",
        }
    }

    /// Reads a kind, or `None` when the text is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == text.trim())
    }
}

/// The answer a target gives.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    /// One call, and then the question is asked again.
    AllowOnce,
    /// Until the named task is finished.
    AllowTask,
    /// For the named project.
    AllowProject,
    /// Standing, with a cap and an expiry.
    AllowStanding,
    /// No.
    Deny,
    /// No, and do not ask this again.
    DenyAlways,
}

impl Decision {
    /// Every decision, in the order the card draws them.
    pub const ALL: [Self; 6] = [
        Self::AllowOnce,
        Self::AllowTask,
        Self::AllowProject,
        Self::AllowStanding,
        Self::Deny,
        Self::DenyAlways,
    ];

    /// The decision as stored.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AllowOnce => "allow-once",
            Self::AllowTask => "allow-task",
            Self::AllowProject => "allow-project",
            Self::AllowStanding => "allow-standing",
            Self::Deny => "deny",
            Self::DenyAlways => "deny-always",
        }
    }

    /// Reads a decision, or `None` when the text is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|decision| decision.as_str() == text.trim())
    }

    /// True when the decision allows the thing asked for.
    #[must_use]
    pub const fn allows(self) -> bool {
        matches!(
            self,
            Self::AllowOnce | Self::AllowTask | Self::AllowProject | Self::AllowStanding
        )
    }

    /// The scope an allowance carries, or empty for a refusal.
    #[must_use]
    pub const fn scope(self) -> &'static str {
        match self {
            Self::AllowOnce => "once",
            Self::AllowTask => "task",
            Self::AllowProject => "project",
            Self::AllowStanding => "standing",
            Self::Deny | Self::DenyAlways => "",
        }
    }

    /// How long an allowance of this scope lasts, in seconds, when the target did not name a
    /// lifetime. A denial has no lifetime.
    #[must_use]
    pub const fn default_lifetime(self) -> i64 {
        match self {
            Self::AllowOnce => 3_600,
            Self::AllowTask => 86_400,
            Self::AllowProject => 30 * 86_400,
            Self::AllowStanding | Self::Deny | Self::DenyAlways => 0,
        }
    }
}

/// One request to store.
#[derive(Clone, Copy, Debug)]
pub struct NewRequest<'a> {
    /// Who is asking.
    pub requester: &'a str,
    /// Who is asked.
    pub target: &'a str,
    /// What kind of thing is needed.
    pub kind: Kind,
    /// The scope's type, such as `team` or `project`.
    pub scope_type: &'a str,
    /// The scope's identifier.
    pub scope_id: &'a str,
    /// One line naming what is needed, with no secrets.
    pub summary: &'a str,
    /// Why it is needed.
    pub reason: &'a str,
    /// The task or conversation it belongs to, when there is one.
    pub task: &'a str,
    /// The provider's name, for a provider request.
    pub provider: Option<&'a str>,
    /// The models asked for, for a provider request.
    pub models: &'a [String],
    /// The purposes asked for, for a provider request.
    pub purposes: &'a [Purpose],
    /// When the question stops waiting; [`REQUEST_TTL_SECS`] from now when absent.
    pub expires_at: Option<i64>,
}

/// One stored request, as a card draws it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    /// The identifier an answer names.
    pub id: String,
    /// The account that asked.
    pub requester_user_id: String,
    /// Its username.
    pub requester: String,
    /// The account that was asked.
    pub target_user_id: String,
    /// Its username.
    pub target: String,
    /// What kind of thing is needed.
    pub kind: String,
    /// The scope's type and identifier.
    pub scope_type: String,
    /// The scope's identifier.
    pub scope_id: String,
    /// One line naming what is needed.
    pub summary: String,
    /// Why it is needed.
    pub reason: String,
    /// The task or conversation it belongs to.
    pub task: String,
    /// The provider's name, or empty.
    pub provider: String,
    /// The models asked for.
    pub models: Vec<String>,
    /// The purposes asked for.
    pub purposes: Vec<String>,
    /// `open`, `allowed`, `denied`, or `expired`.
    pub state: String,
    /// The decision, or empty while it is open.
    pub decision: String,
    /// `once`, `task`, `project`, `standing`, or empty.
    pub decision_scope: String,
    /// The caps an allowance carries.
    pub caps: Caps,
    /// When an allowance stops, or `None`.
    pub decision_expires_at: Option<i64>,
    /// The provider grant an allowance created, or empty.
    pub grant_id: String,
    /// When the question stops waiting.
    pub expires_at: i64,
    /// When it was asked.
    pub created_at: i64,
}

/// The target's answer.
#[derive(Clone, Copy, Debug)]
pub struct Answer {
    /// Which of the six answers.
    pub decision: Decision,
    /// The caps the allowance carries.
    pub caps: Caps,
    /// How many days an allowance lasts, for a standing answer. Other scopes
    /// have their own lifetime.
    pub days: Option<i64>,
}

/// Stores one request and returns its identifier.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty summary or reason, a requester
/// asking themselves, an account that is absent or disabled, a provider request
/// with no provider or no model, a model the provider does not serve, and a
/// request a deny-always already answers. Returns [`AerieError::Storage`] when a
/// row cannot be read or written.
pub async fn request(pool: &AnyPool, new: &NewRequest<'_>) -> Result<String> {
    let summary = new.summary.trim();
    let reason = new.reason.trim();
    if summary.is_empty() || reason.is_empty() {
        return Err(AerieError::Invalid(
            "a request says what is needed and why".to_owned(),
        ));
    }
    let requester = enabled_user(pool, new.requester).await?;
    let target = enabled_user(pool, new.target).await?;
    if requester.id == target.id {
        return Err(AerieError::Invalid(
            "a request is for another account, not yourself".to_owned(),
        ));
    }
    let scope_type = new.scope_type.trim();
    let scope_id = new.scope_id.trim();
    if denied_always(pool, &requester.id, new.kind, scope_type, scope_id).await? {
        return Err(AerieError::PolicyDenied(
            "this request was denied always; ask the person if that answer has changed".to_owned(),
        ));
    }
    let (provider_id, provider_name) = match new.kind {
        Kind::Provider => provider_for(pool, &target.id, new.provider, new.models).await?,
        Kind::Machine | Kind::Project | Kind::Resource => (None, String::new()),
    };
    let expires_at = new
        .expires_at
        .unwrap_or_else(|| now_unix() + REQUEST_TTL_SECS);
    if expires_at <= now_unix() {
        return Err(AerieError::Invalid(
            "a request waits for an answer; its expiry is in the future".to_owned(),
        ));
    }
    let purposes: Vec<&str> = new
        .purposes
        .iter()
        .map(|purpose| purpose.as_str())
        .collect();
    let hash = request_hash(
        &requester.id,
        &target.id,
        new.kind,
        scope_type,
        scope_id,
        &provider_name,
        new.models,
        &purposes,
        summary,
        new.task,
    );
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO access_requests \
         (id, requester_user_id, target_user_id, kind, scope_type, scope_id, summary, reason, task, \
          provider_id, models_json, purposes_json, state, request_hash, expires_at, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 'open', $13, $14, $15)",
    )
    .bind(&id)
    .bind(&requester.id)
    .bind(&target.id)
    .bind(new.kind.as_str())
    .bind(scope_type)
    .bind(scope_id)
    .bind(summary)
    .bind(reason)
    .bind(new.task.trim())
    .bind(provider_id)
    .bind(serde_json::to_string(new.models).unwrap_or_else(|_| "[]".to_owned()))
    .bind(serde_json::to_string(&purposes).unwrap_or_else(|_| "[]".to_owned()))
    .bind(&hash)
    .bind(expires_at)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(id)
}

/// Returns the requests an account asked for or was asked, newest first.
///
/// The read is per account and not global: a request names two people, and
/// nobody else may read it.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read.
pub async fn recent_for(pool: &AnyPool, user_id: &str, limit: i64) -> Result<Vec<Request>> {
    let limit = limit.clamp(1, 200);
    let rows = sqlx::query(
        "SELECT r.*, requester.username AS requester_name, target.username AS target_name, \
                provider.name AS provider_name \
         FROM access_requests r \
         JOIN users requester ON requester.id = r.requester_user_id \
         JOIN users target ON target.id = r.target_user_id \
         LEFT JOIN model_providers provider ON provider.id = r.provider_id \
         WHERE r.requester_user_id = $1 OR r.target_user_id = $1 \
         ORDER BY r.created_at DESC, r.id DESC LIMIT $2",
    )
    .bind(user_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_request).collect()
}

/// Answers one request.
///
/// A standing answer needs a cap and a lifetime; a provider allowance needs a
/// cap because it becomes a provider grant and an uncapped grant is refused by
/// [`crate::grants::grant`]. A provider allowance also needs the requester to be
/// an active member of a team, because a grant names a membership and not an
/// account.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the caller is not the target or a
/// deny-always is asked for without the scope it is remembered by,
/// [`AerieError::Invalid`] for an unknown decision, a spent request, a missing
/// cap or lifetime, and [`AerieError::NotFound`] for a request that is absent or
/// already answered. Returns [`AerieError::Storage`] when a write fails.
pub async fn answer(
    pool: &AnyPool,
    decided_by: &str,
    request_id: &str,
    answer: &Answer,
) -> Result<()> {
    let Some(row) = sqlx::query(
        "SELECT requester_user_id, target_user_id, kind, scope_type, scope_id, models_json, \
                purposes_json, state, expires_at, provider_id \
         FROM access_requests WHERE id = $1",
    )
    .bind(request_id)
    .fetch_optional(pool)
    .await?
    else {
        return Err(AerieError::NotFound(format!("access request {request_id}")));
    };
    if row.try_get::<String, _>("target_user_id")? != decided_by {
        return Err(AerieError::PolicyDenied(
            "a request is answered by the person it was made to".to_owned(),
        ));
    }
    let state: String = row.try_get("state")?;
    if state != "open" {
        return Err(AerieError::NotFound(format!(
            "an open access request {request_id}"
        )));
    }
    let expires_at: i64 = row.try_get("expires_at")?;
    let now = now_unix();
    if expires_at <= now {
        expire_one(pool, request_id).await?;
        return Err(AerieError::Invalid(
            "this request expired before it was answered".to_owned(),
        ));
    }
    let scope_type: String = row.try_get("scope_type")?;
    let scope_id: String = row.try_get("scope_id")?;
    validate_answer(answer, &scope_type, &scope_id)?;
    let decision_expires = decision_expiry(answer, now);
    let kind: String = row.try_get("kind")?;
    let grant_id = if kind == "provider" && answer.decision.allows() {
        Some(allow_provider(pool, decided_by, &row, answer, decision_expires, now).await?)
    } else {
        None
    };
    // The answer is written only after the permission it created exists. A crash
    // between the two leaves an open request and a grant nobody can tie to an
    // answer, which is visible; the other order leaves an allowance with no
    // permission, which is not.
    let changed = sqlx::query(
        "UPDATE access_requests SET state = $2, decision = $3, decision_scope = $4, \
         decision_cap_tokens = $5, decision_cap_micros = $6, decision_expires_at = $7, \
         grant_id = $8, decided_by_user_id = $9, decided_at = $10 \
         WHERE id = $1 AND state = 'open'",
    )
    .bind(request_id)
    .bind(if answer.decision.allows() {
        "allowed"
    } else {
        "denied"
    })
    .bind(answer.decision.as_str())
    .bind(answer.decision.scope())
    .bind(answer.caps.tokens_per_day.or(answer.caps.tokens_per_month))
    .bind(answer.caps.micros_per_month)
    .bind(decision_expires)
    .bind(&grant_id)
    .bind(decided_by)
    .bind(now)
    .execute(pool)
    .await?;
    if changed.rows_affected() != 1 {
        if let Some(grant) = grant_id {
            let _ = crate::grants::revoke(pool, decided_by, &grant).await;
        }
        return Err(AerieError::NotFound(format!(
            "an open access request {request_id}"
        )));
    }
    Ok(())
}

/// When an allowance stops, given the decision and the day it was answered.
pub(crate) fn decision_expiry(answer: &Answer, now: i64) -> Option<i64> {
    let lifetime = answer
        .days
        .filter(|days| *days > 0)
        .map_or_else(|| answer.decision.default_lifetime(), |days| days * 86_400);
    (answer.decision.allows() && lifetime > 0).then_some(now + lifetime)
}

/// Applies the two rules an answer has to satisfy before anything is written.
pub(crate) fn validate_answer(answer: &Answer, scope_type: &str, scope_id: &str) -> Result<()> {
    if answer.decision == Decision::DenyAlways && scope_type.is_empty() && scope_id.is_empty() {
        return Err(AerieError::PolicyDenied(
            "deny-always is remembered per requester, kind, and scope; this request names no scope"
                .to_owned(),
        ));
    }
    if answer.decision == Decision::AllowStanding && (!answer.caps.any() || answer.days.is_none()) {
        return Err(AerieError::Invalid(
            "a standing allowance carries a cap and an expiry".to_owned(),
        ));
    }
    Ok(())
}

/// Closes one request whose waiting period has passed.
pub(crate) async fn expire_one(pool: &AnyPool, request_id: &str) -> Result<()> {
    sqlx::query("UPDATE access_requests SET state = 'expired' WHERE id = $1 AND state = 'open'")
        .bind(request_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Creates the bounded grant a provider allowance needs, and returns its identifier.
///
/// The grant is the permission the router already checks, so an allowance with no cap would be an
/// unbounded permission and is refused here even though the request itself was well formed.
async fn allow_provider(
    pool: &AnyPool,
    decided_by: &str,
    row: &sqlx::any::AnyRow,
    answer: &Answer,
    decision_expires: Option<i64>,
    now: i64,
) -> Result<String> {
    if !answer.caps.any() {
        return Err(AerieError::Invalid(
            "a provider allowance carries a cap; the grant the router checks must be bounded"
                .to_owned(),
        ));
    }
    let requester: String = row.try_get("requester_user_id")?;
    let Some(member) = active_membership(pool, &requester).await? else {
        return Err(AerieError::Invalid(
            "the requester is not an active member of a team, so a provider grant has nobody to \
             name"
                .to_owned(),
        ));
    };
    let provider_id: Option<String> = row.try_get("provider_id")?;
    let Some(provider_id) = provider_id else {
        return Err(AerieError::Invalid(
            "the provider this request named no longer exists".to_owned(),
        ));
    };
    let provider_name: Option<String> =
        sqlx::query_scalar("SELECT name FROM model_providers WHERE id = $1")
            .bind(&provider_id)
            .fetch_optional(pool)
            .await?;
    let Some(provider_name) = provider_name else {
        return Err(AerieError::Invalid(
            "the provider this request named no longer exists".to_owned(),
        ));
    };
    let models: Vec<String> =
        serde_json::from_str(&row.try_get::<String, _>("models_json")?).unwrap_or_default();
    let purposes: Vec<Purpose> = purposes_in(&row.try_get::<String, _>("purposes_json")?);
    crate::grants::grant(
        pool,
        &NewGrant {
            grantor: decided_by,
            provider_name: &provider_name,
            grantee: Grantee::Member(&member),
            models: &models,
            purposes: &purposes,
            caps: answer.caps,
            expires_at: decision_expires.unwrap_or(now + 86_400),
        },
    )
    .await
}

/// Returns the identifier of an open request for the same thing, when one is waiting.
///
/// A router that refuses the same call twice must not ask the same person twice: the second
/// refusal joins the request already in their list.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn open_for(
    pool: &AnyPool,
    requester: &str,
    kind: Kind,
    scope_type: &str,
    scope_id: &str,
) -> Result<Option<String>> {
    sqlx::query_scalar(
        "SELECT id FROM access_requests          WHERE requester_user_id = $1 AND kind = $2 AND scope_type = $3 AND scope_id = $4          AND state = 'open' ORDER BY created_at LIMIT 1",
    )
    .bind(requester)
    .bind(kind.as_str())
    .bind(scope_type)
    .bind(scope_id)
    .fetch_optional(pool)
    .await
    .map_err(Into::into)
}

/// Marks expired requests as expired and returns how many moved.
///
/// The read calls this first, so a card never shows an expired request as
/// answerable. It is a write on the read path, so it runs in the route that
/// exists to show requests and nowhere else.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn expire(pool: &AnyPool, now: i64) -> Result<u64> {
    expire_table(pool, "access_requests", now).await
}

/// Marks expired rows of one request table and returns how many moved.
pub(crate) async fn expire_table(pool: &AnyPool, table: &str, now: i64) -> Result<u64> {
    let changed = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {table} SET state = 'expired' WHERE state = 'open' AND expires_at <= $1"
    )))
    .bind(now)
    .execute(pool)
    .await?;
    Ok(changed.rows_affected())
}

/// Whether a matching deny-always already answers this request.
async fn denied_always(
    pool: &AnyPool,
    requester: &str,
    kind: Kind,
    scope_type: &str,
    scope_id: &str,
) -> Result<bool> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM access_requests \
         WHERE requester_user_id = $1 AND kind = $2 AND scope_type = $3 AND scope_id = $4 \
         AND state = 'denied' AND decision = 'deny-always'",
    )
    .bind(requester)
    .bind(kind.as_str())
    .bind(scope_type)
    .bind(scope_id)
    .fetch_one(pool)
    .await?;
    Ok(count > 0)
}

/// One enabled account, by identifier or username.
async fn enabled_user(pool: &AnyPool, name_or_id: &str) -> Result<crate::users::User> {
    let user = match crate::users::get(pool, name_or_id).await? {
        Some(user) => Some(user),
        None => crate::users::get_by_id(pool, name_or_id).await?,
    };
    match user {
        Some(user) if !user.disabled => Ok(user),
        Some(_) => Err(AerieError::Invalid(format!(
            "{name_or_id:?} is disabled and cannot ask or answer"
        ))),
        None => Err(AerieError::NotFound(format!("account {name_or_id:?}"))),
    }
}

/// Resolves the provider a request names, checking that the target owns it and serves the models.
pub(crate) async fn provider_for(
    pool: &AnyPool,
    target: &str,
    provider: Option<&str>,
    models: &[String],
) -> Result<(Option<String>, String)> {
    let Some(name) = provider.filter(|name| !name.trim().is_empty()) else {
        return Err(AerieError::Invalid(
            "a provider request names the provider it needs".to_owned(),
        ));
    };
    if models.is_empty() {
        return Err(AerieError::Invalid(
            "a provider request names at least one model".to_owned(),
        ));
    }
    let provider = crate::providers::resolve(pool, Some(target), name).await?;
    if provider.owner_user_id.as_deref() != Some(target) {
        return Err(AerieError::Invalid(format!(
            "the provider {name:?} belongs to another account, or to the installation"
        )));
    }
    for model in models {
        if !provider.models.contains(model) {
            return Err(AerieError::Invalid(format!(
                "the provider {name:?} does not serve {model:?}"
            )));
        }
    }
    Ok((Some(provider.id), provider.name))
}

/// The requester's first active team membership, which is what a grant can name.
async fn active_membership(pool: &AnyPool, user_id: &str) -> Result<Option<String>> {
    sqlx::query_scalar(
        "SELECT id FROM team_members WHERE user_id = $1 AND status = 'active' \
         ORDER BY joined_at LIMIT 1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(Into::into)
}

/// The hash an approval is bound to.
#[allow(clippy::too_many_arguments)]
fn request_hash(
    requester: &str,
    target: &str,
    kind: Kind,
    scope_type: &str,
    scope_id: &str,
    provider: &str,
    models: &[String],
    purposes: &[&str],
    summary: &str,
    task: &str,
) -> String {
    let canonical = serde_json::json!({
        "requester": requester,
        "target": target,
        "kind": kind.as_str(),
        "scope_type": scope_type,
        "scope_id": scope_id,
        "provider": provider,
        "models": models,
        "purposes": purposes,
        "summary": summary.trim(),
        "task": task.trim(),
    });
    hex::encode(Sha256::digest(canonical.to_string().as_bytes()))
}

/// Reads one row into a request.
fn row_to_request(row: &sqlx::any::AnyRow) -> Result<Request> {
    let common = common_from_row(row, "grant_id")?;
    Ok(Request {
        id: common.id,
        requester_user_id: row.try_get("requester_user_id")?,
        requester: row.try_get("requester_name")?,
        target_user_id: row.try_get("target_user_id")?,
        target: row.try_get("target_name")?,
        kind: common.kind,
        scope_type: common.scope_type,
        scope_id: common.scope_id,
        summary: common.summary,
        reason: common.reason,
        task: common.task,
        provider: common.provider,
        models: common.models,
        purposes: common.purposes,
        state: common.state,
        decision: common.decision,
        decision_scope: common.decision_scope,
        caps: common.caps,
        decision_expires_at: common.decision_expires_at,
        grant_id: common.grant_id,
        expires_at: common.expires_at,
        created_at: common.created_at,
    })
}

/// The fields both request kinds hold, read from one row.
pub(crate) struct RequestCommon {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) scope_type: String,
    pub(crate) scope_id: String,
    pub(crate) summary: String,
    pub(crate) reason: String,
    pub(crate) task: String,
    pub(crate) provider: String,
    pub(crate) models: Vec<String>,
    pub(crate) purposes: Vec<String>,
    pub(crate) state: String,
    pub(crate) decision: String,
    pub(crate) decision_scope: String,
    pub(crate) caps: Caps,
    pub(crate) decision_expires_at: Option<i64>,
    pub(crate) grant_id: String,
    pub(crate) expires_at: i64,
    pub(crate) created_at: i64,
}

/// Reads the fields a local and a peer request share; `grant_column` names the grant column.
pub(crate) fn common_from_row(
    row: &sqlx::any::AnyRow,
    grant_column: &str,
) -> Result<RequestCommon> {
    Ok(RequestCommon {
        id: row.try_get("id")?,
        kind: row.try_get("kind")?,
        scope_type: row.try_get("scope_type")?,
        scope_id: row.try_get("scope_id")?,
        summary: row.try_get("summary")?,
        reason: row.try_get("reason")?,
        task: row.try_get("task")?,
        provider: row
            .try_get::<Option<String>, _>("provider_name")?
            .unwrap_or_default(),
        models: serde_json::from_str(&row.try_get::<String, _>("models_json")?).unwrap_or_default(),
        purposes: serde_json::from_str(&row.try_get::<String, _>("purposes_json")?)
            .unwrap_or_default(),
        state: row.try_get("state")?,
        decision: row.try_get("decision")?,
        decision_scope: row.try_get("decision_scope")?,
        caps: Caps {
            tokens_per_day: row.try_get("decision_cap_tokens")?,
            tokens_per_month: None,
            micros_per_month: row.try_get("decision_cap_micros")?,
        },
        decision_expires_at: row.try_get("decision_expires_at")?,
        grant_id: row
            .try_get::<Option<String>, _>(grant_column)?
            .unwrap_or_default(),
        expires_at: row.try_get("expires_at")?,
        created_at: row.try_get("created_at")?,
    })
}

/// The purposes a stored request asked for, ignoring names this build no longer knows.
pub(crate) fn purposes_in(json: &str) -> Vec<Purpose> {
    serde_json::from_str::<Vec<String>>(json)
        .unwrap_or_default()
        .iter()
        .filter_map(|purpose| Purpose::parse(purpose))
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::pool::Store;

    pub(crate) struct Fixture {
        pub(crate) store: Store,
        pub(crate) owner: crate::users::User,
        pub(crate) member: crate::users::User,
        pub(crate) team: String,
        pub(crate) models: Vec<String>,
        pub(crate) peer: String,
        pub(crate) fingerprint: String,
    }

    pub(crate) async fn fixture() -> Fixture {
        let store = Store::open_memory().await.unwrap();
        let bootstrap = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let owner = crate::users::get_by_id(store.pool(), &bootstrap.user_id.to_string())
            .await
            .unwrap()
            .unwrap();
        let member = crate::users::create(
            store.pool(),
            "ada",
            "another long password",
            crate::users::Role::Member,
        )
        .await
        .unwrap();
        let team = crate::teams::create(store.pool(), "Lab", "lab", &owner.id)
            .await
            .unwrap();
        crate::teams::add_member(store.pool(), &team, &member.id, "active")
            .await
            .unwrap();
        crate::providers::add(
            store.pool(),
            Some(&owner.id),
            "local",
            crate::providers::Kind::OpenAICompatible,
            crate::providers::ReasoningDialect::OpenAi,
            "http://127.0.0.1:11434",
            "",
            &["small".to_owned()],
        )
        .await
        .unwrap();
        let peer = crate::federation::pair(
            store.pool(),
            &team,
            "https://peer.example",
            &"22".repeat(32),
            &owner.id,
        )
        .await
        .unwrap();
        Fixture {
            store,
            owner,
            member,
            team,
            models: vec!["small".to_owned()],
            peer: peer.id,
            fingerprint: peer.fingerprint,
        }
    }

    fn provider_request<'a>(fixture: &'a Fixture) -> NewRequest<'a> {
        NewRequest {
            requester: &fixture.member.id,
            target: &fixture.owner.id,
            kind: Kind::Provider,
            scope_type: "team",
            scope_id: &fixture.team,
            summary: "qwen3-coder for verification",
            reason: "the review needs a second family",
            task: "task-1",
            provider: Some("local"),
            models: &fixture.models,
            purposes: &[Purpose::Verification],
            expires_at: None,
        }
    }

    #[tokio::test]
    async fn an_allowed_provider_request_becomes_a_bounded_grant() {
        let fixture = fixture().await;
        let id = request(fixture.store.pool(), &provider_request(&fixture))
            .await
            .unwrap();
        answer(
            fixture.store.pool(),
            &fixture.owner.id,
            &id,
            &Answer {
                decision: Decision::AllowOnce,
                caps: Caps {
                    tokens_per_day: Some(1_000),
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                days: None,
            },
        )
        .await
        .unwrap();

        let day = "2026-11-16";
        let permit = crate::grants::permits(
            fixture.store.pool(),
            &fixture.member.id,
            "local",
            "small",
            Purpose::Verification,
            day,
        )
        .await
        .unwrap();
        assert!(!permit.id.is_empty(), "the allowance is a stored grant");
        assert_eq!(permit.grantor_user_id, fixture.owner.id);
        assert_eq!(permit.caps.tokens_per_day, Some(1_000));

        let rows = recent_for(fixture.store.pool(), &fixture.member.id, 10)
            .await
            .unwrap();
        assert_eq!(rows[0].state, "allowed");
        assert_eq!(rows[0].decision, "allow-once");
        assert_eq!(rows[0].decision_scope, "once");
        assert!(!rows[0].grant_id.is_empty());

        // An answered request cannot be answered again.
        let again = answer(
            fixture.store.pool(),
            &fixture.owner.id,
            &id,
            &Answer {
                decision: Decision::Deny,
                caps: Caps {
                    tokens_per_day: None,
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                days: None,
            },
        )
        .await;
        assert!(again.is_err());
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_deny_always_is_remembered_for_the_same_scope() {
        let fixture = fixture().await;
        let id = request(fixture.store.pool(), &provider_request(&fixture))
            .await
            .unwrap();
        answer(
            fixture.store.pool(),
            &fixture.owner.id,
            &id,
            &Answer {
                decision: Decision::DenyAlways,
                caps: Caps {
                    tokens_per_day: None,
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                days: None,
            },
        )
        .await
        .unwrap();
        let error = request(fixture.store.pool(), &provider_request(&fixture))
            .await
            .unwrap_err();
        assert_eq!(error.code(), "policy_denied", "{error}");
        assert!(error.message().contains("denied always"), "{error}");

        // Another scope is a different question.
        let mut other = provider_request(&fixture);
        other.scope_id = "another-team";
        assert!(request(fixture.store.pool(), &other).await.is_ok());
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_standing_allowance_needs_a_cap_and_a_lifetime() {
        let fixture = fixture().await;
        let id = request(fixture.store.pool(), &provider_request(&fixture))
            .await
            .unwrap();
        let error = answer(
            fixture.store.pool(),
            &fixture.owner.id,
            &id,
            &Answer {
                decision: Decision::AllowStanding,
                caps: Caps {
                    tokens_per_day: None,
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                days: Some(30),
            },
        )
        .await
        .unwrap_err();
        assert!(error.message().contains("cap and an expiry"), "{error}");
        // A provider allowance with no cap is refused even for a short scope.
        let error = answer(
            fixture.store.pool(),
            &fixture.owner.id,
            &id,
            &Answer {
                decision: Decision::AllowOnce,
                caps: Caps {
                    tokens_per_day: None,
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                days: None,
            },
        )
        .await
        .unwrap_err();
        assert!(error.message().contains("carries a cap"), "{error}");
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn only_the_target_answers_and_an_expired_request_is_closed() {
        let fixture = fixture().await;
        let id = request(fixture.store.pool(), &provider_request(&fixture))
            .await
            .unwrap();
        let error = answer(
            fixture.store.pool(),
            &fixture.member.id,
            &id,
            &Answer {
                decision: Decision::Deny,
                caps: Caps {
                    tokens_per_day: None,
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                days: None,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "policy_denied", "{error}");

        let moved = expire(fixture.store.pool(), now_unix() + REQUEST_TTL_SECS + 1)
            .await
            .unwrap();
        assert_eq!(moved, 1);
        let rows = recent_for(fixture.store.pool(), &fixture.owner.id, 10)
            .await
            .unwrap();
        assert_eq!(rows[0].state, "expired");
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_request_names_a_provider_the_target_owns_and_serves() {
        let fixture = fixture().await;
        let mut wrong = provider_request(&fixture);
        wrong.provider = Some("neuralwatt");
        assert!(request(fixture.store.pool(), &wrong).await.is_err());

        let mut model = provider_request(&fixture);
        let models = vec!["large".to_owned()];
        model.models = &models;
        let error = request(fixture.store.pool(), &model).await.unwrap_err();
        assert!(error.message().contains("does not serve"), "{error}");

        // A request to yourself is not a request.
        let mut own = provider_request(&fixture);
        own.target = &fixture.member.id;
        assert!(request(fixture.store.pool(), &own).await.is_err());
        fixture.store.close().await;
    }
}
