//! Provider grants: sharing a provider is granting use, never copying a secret.
//!
//! ADR 0019 and §7.45.7. A grant names one provider, the models and purposes it may
//! be used for, hard caps, and an expiry. [`permits`] is the one function the router
//! calls before a model request, and it answers with a refusal that names the
//! grantor, because the person who hit a cap needs to know who to ask.
//!
//! # Why the answer is computed and not stored
//!
//! Whether a grant permits a call depends on the model, the purpose, the state, the
//! expiry, and the usage so far. Storing a yes would mean invalidating it when a cap
//! is reached or a grant is revoked, and a cache that is wrong in the permissive
//! direction is the direction that matters. So the question is asked and answered
//! each time, from rows that cannot disagree with each other.
//!
//! # Caps are hard
//!
//! [`charge`] is the write half. It adds the tokens and the cost of one call to the
//! grant's usage row for the UTC day, and it refuses when the addition would pass a
//! cap. The check and the write are one transaction, so two calls cannot both read
//! the old total and both proceed.
//!
//! Money is an integer of millionths of a dollar. A float cap compared with `>=`
//! against a rounded sum can be passed by a fraction, and the rounding is invisible
//! in the column type.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// What a grant may be used for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Purpose {
    /// Reviewing somebody else's work.
    Verification,
    /// A small task a worker delegates to a cheaper model.
    CheapSubtask,
    /// Summarising.
    Summarization,
    /// The ordinary worker path.
    General,
}

impl Purpose {
    /// Every purpose the schema accepts.
    pub const ALL: [Self; 4] = [
        Self::Verification,
        Self::CheapSubtask,
        Self::Summarization,
        Self::General,
    ];

    /// The purpose as stored.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verification => "verification",
            Self::CheapSubtask => "cheap-subtask",
            Self::Summarization => "summarization",
            Self::General => "general",
        }
    }

    /// Reads a purpose, or `None` when the text is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "verification" => Some(Self::Verification),
            "cheap-subtask" => Some(Self::CheapSubtask),
            "summarization" => Some(Self::Summarization),
            "general" => Some(Self::General),
            _ => None,
        }
    }
}

/// Who a grant is for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Grantee<'a> {
    /// A whole team, which includes every active member.
    Team(&'a str),
    /// One member.
    Member(&'a str),
}

/// The caps a grant carries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Caps {
    /// Tokens per UTC day.
    pub tokens_per_day: Option<i64>,
    /// Tokens per calendar month of 31 days from the grant's creation.
    pub tokens_per_month: Option<i64>,
    /// Micro-dollars per calendar month.
    pub micros_per_month: Option<i64>,
}

impl Caps {
    /// True when at least one cap is set.
    #[must_use]
    pub fn any(self) -> bool {
        self.tokens_per_day.is_some()
            || self.tokens_per_month.is_some()
            || self.micros_per_month.is_some()
    }
}

/// One provider grant.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Grant {
    /// The grant identifier.
    pub id: String,
    /// Who is paying: the provider's owner.
    pub grantor_user_id: String,
    /// The team, when the grant is for a team.
    pub grantee_team_id: Option<String>,
    /// The member, when the grant is for one person.
    pub grantee_member_id: Option<String>,
    /// The provider it opens.
    pub provider_id: String,
    /// The models it allows.
    pub models: Vec<String>,
    /// The purposes it allows. Empty means every purpose.
    pub purposes: Vec<String>,
    /// The caps.
    pub caps: Caps,
    /// When it stops being usable.
    pub expires_at: i64,
    /// True once it is revoked.
    pub revoked: bool,
}

/// The arguments of [`grant`].
///
/// A struct rather than seven parameters, because two of them are lists and a
/// call site with seven positional arguments is a call site where the caps and the
/// expiry get swapped.
#[derive(Clone, Copy, Debug)]
pub struct NewGrant<'a> {
    /// Who is paying: the provider's owner.
    pub grantor: &'a str,
    /// The provider, by name.
    pub provider_name: &'a str,
    /// Who may use it.
    pub grantee: Grantee<'a>,
    /// The models it allows.
    pub models: &'a [String],
    /// The purposes it allows. Empty allows every purpose.
    pub purposes: &'a [Purpose],
    /// The caps. At least one is required.
    pub caps: Caps,
    /// When it stops being usable.
    pub expires_at: i64,
}

/// Adds one grant and returns its identifier.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when no cap is set, when the expiry is not in the
/// future, when the grantor does not own the provider, when the grantee is missing,
/// when no model is named, or when a named purpose or model is not one the provider
/// serves, and [`AerieError::NotFound`] for an unknown provider.
pub async fn grant(pool: &AnyPool, new: &NewGrant<'_>) -> Result<String> {
    let NewGrant {
        grantor,
        provider_name,
        grantee,
        models,
        purposes,
        caps,
        expires_at,
    } = *new;
    if !caps.any() {
        return Err(AerieError::Invalid(
            "a grant needs at least one cap; an uncapped grant is a decision nobody revisits"
                .to_owned(),
        ));
    }
    if expires_at <= now_unix() {
        return Err(AerieError::Invalid(
            "a grant needs an expiry in the future".to_owned(),
        ));
    }
    if models.is_empty() {
        return Err(AerieError::Invalid(
            "a grant names at least one model".to_owned(),
        ));
    }
    let provider = crate::providers::resolve(pool, Some(grantor), provider_name).await?;
    if provider.owner_user_id.as_deref() != Some(grantor) {
        return Err(AerieError::Invalid(format!(
            "the provider {provider_name:?} belongs to another account, or to the installation"
        )));
    }
    if !provider.enabled {
        return Err(AerieError::Invalid(format!(
            "the provider {provider_name:?} is disabled"
        )));
    }
    for model in models {
        if !provider.models.contains(model) {
            return Err(AerieError::Invalid(format!(
                "the provider {provider_name:?} does not serve {model:?}"
            )));
        }
    }
    let (team, member) = match grantee {
        Grantee::Team(team) => (Some(team), None),
        Grantee::Member(member) => (None, Some(member)),
    };
    let id = uuid::Uuid::new_v4().to_string();
    let models_json = serde_json::to_string(models)
        .map_err(|e| AerieError::Invalid(format!("the models are not a list: {e}")))?;
    let purposes: Vec<&str> = purposes.iter().map(|purpose| purpose.as_str()).collect();
    let purposes_json = serde_json::to_string(&purposes)
        .map_err(|e| AerieError::Invalid(format!("the purposes are not a list: {e}")))?;
    sqlx::query(
        "INSERT INTO provider_grants \
         (id, grantor_user_id, grantee_team_id, grantee_member_id, provider_id, \
          allowed_models_json, allowed_purposes_json, token_cap_day, token_cap_month, \
          cost_cap_month_micros, expires_at, state, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'active', $12)",
    )
    .bind(&id)
    .bind(grantor)
    .bind(team)
    .bind(member)
    .bind(&provider.id)
    .bind(&models_json)
    .bind(&purposes_json)
    .bind(caps.tokens_per_day)
    .bind(caps.tokens_per_month)
    .bind(caps.micros_per_month)
    .bind(expires_at)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(id)
}

/// Returns the grants a grantor made, newest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read.
pub async fn granted(pool: &AnyPool, grantor: &str) -> Result<Vec<Grant>> {
    let rows = sqlx::query(
        "SELECT id, grantor_user_id, grantee_team_id, grantee_member_id, provider_id, \
         allowed_models_json, allowed_purposes_json, token_cap_day, token_cap_month, \
         cost_cap_month_micros, expires_at, state FROM provider_grants \
         WHERE grantor_user_id = $1 ORDER BY created_at DESC, id",
    )
    .bind(grantor)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_grant).collect()
}

/// Revokes one grant.
///
/// A revocation stops new calls and leaves the row, because the call log points at
/// it and an operator asks why a call stopped.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the grantor has no such grant.
pub async fn revoke(pool: &AnyPool, grantor: &str, grant_id: &str) -> Result<()> {
    let changed = sqlx::query(
        "UPDATE provider_grants SET state = 'revoked', revoked_at = $3 \
         WHERE id = $1 AND grantor_user_id = $2 AND state = 'active'",
    )
    .bind(grant_id)
    .bind(grantor)
    .bind(now_unix())
    .execute(pool)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!(
            "an active grant {grant_id} of this account"
        )));
    }
    Ok(())
}

/// Returns the grant that permits this call, or a refusal that names why.
///
/// The answer is the first grant, in creation order, that is active, unexpired,
/// granted by the provider's owner, given to this user as a member or through a
/// team they are an active member of, and that names the model and the purpose.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] with the reason, and [`AerieError::Storage`] when
/// a row cannot be read. A refusal is not an error about the installation: it is an
/// answer, and it says who to ask.
pub async fn permits(
    pool: &AnyPool,
    user_id: &str,
    provider_name: &str,
    model: &str,
    purpose: Purpose,
    day: &str,
) -> Result<Grant> {
    if let Some(grant) = own_provider_grant(pool, user_id, provider_name).await? {
        return Ok(grant);
    }
    let rows = candidate_grants(pool, provider_name, user_id).await?;
    let search = search_grants(pool, &rows, model, purpose, day).await?;
    search.into_answer(provider_name, model, purpose)
}

/// Returns the grant the provider's owner holds, when the caller owns the provider.
///
/// The owner of a provider does not need a grant to use it, and a provider the
/// caller does not own is reachable only through a grant. That is why the lookup
/// is by name and not by the caller's own rows: the grant is the permission, so a
/// provider the caller cannot see anywhere else is still usable here.
///
/// A provider with no owner is the *installation's*, which every enabled account can see
/// (`providers::list` says so) and which ADR 0013 makes the hub's own key. Requiring a grant for
/// it refused every call to the provider the desktop's first run writes, because that row has no
/// owner to grant from.
async fn own_provider_grant(
    pool: &AnyPool,
    user_id: &str,
    provider_name: &str,
) -> Result<Option<Grant>> {
    let own = sqlx::query_scalar::<_, String>(
        "SELECT id FROM model_providers WHERE name = $1 AND (owner_user_id = $2 OR owner_user_id IS NULL) \
         AND enabled = 1 ORDER BY owner_user_id IS NULL, id LIMIT 1",
    )
    .bind(provider_name)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    if let Some(id) = own {
        let provider = crate::providers::resolve(pool, Some(user_id), provider_name).await?;
        if provider.id == id {
            return Ok(Some(own_grant(&provider)));
        }
    }
    Ok(None)
}

/// Reads every active, unexpired grant of the provider that names this account.
async fn candidate_grants(
    pool: &AnyPool,
    provider_name: &str,
    user_id: &str,
) -> Result<Vec<sqlx::any::AnyRow>> {
    let rows = sqlx::query(
        "SELECT g.id, g.grantor_user_id, g.grantee_team_id, g.grantee_member_id, \
         g.provider_id, g.allowed_models_json, g.allowed_purposes_json, g.token_cap_day, \
         g.token_cap_month, g.cost_cap_month_micros, g.expires_at, g.state \
         FROM provider_grants g JOIN model_providers p ON p.id = g.provider_id \
         WHERE p.name = $1 AND p.enabled = 1 AND g.state = 'active' AND g.expires_at > $2 \
         AND ( \
           (g.grantee_member_id IS NOT NULL AND g.grantee_member_id IN ( \
              SELECT m.id FROM team_members m \
              WHERE m.user_id = $3 AND m.status = 'active')) \
           OR (g.grantee_team_id IS NOT NULL AND g.grantee_team_id IN ( \
              SELECT m.team_id FROM team_members m \
              WHERE m.user_id = $3 AND m.status = 'active')) \
         ) ORDER BY g.created_at, g.id",
    )
    .bind(provider_name)
    .bind(now_unix())
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// What the search over the candidate grants found.
struct GrantSearch {
    /// The first grant that allows the call.
    found: Option<Grant>,
    /// True when some grant names the model, whatever the purpose.
    model_named: bool,
    /// True when some grant names the model and the purpose.
    purpose_named: bool,
    /// The purposes the grants allow instead.
    other_purposes: Vec<String>,
    /// The first cap that is spent, with its sentence.
    exhausted: Option<String>,
}

impl GrantSearch {
    /// Returns the grant or the refusal that the search found.
    fn into_answer(self, provider_name: &str, model: &str, purpose: Purpose) -> Result<Grant> {
        if let Some(grant) = self.found {
            return Ok(grant);
        }
        // Every grant that named this model and purpose is exhausted, so the answer is
        // the cap rather than "no grant": the caller has a grant and has used it up.
        if let Some(reason) = self.exhausted {
            return Err(AerieError::PolicyDenied(reason));
        }
        if !self.model_named {
            return Err(AerieError::PolicyDenied(format!(
                "no grant of {provider_name:?} names the model {model:?}"
            )));
        }
        if !self.purpose_named {
            let mut other_purposes = self.other_purposes;
            other_purposes.sort();
            other_purposes.dedup();
            return Err(AerieError::PolicyDenied(format!(
                "no grant of {provider_name:?} allows {model:?} for {}; the grants allow {}",
                purpose.as_str(),
                if other_purposes.is_empty() {
                    "that purpose only".to_owned()
                } else {
                    other_purposes.join(", ")
                }
            )));
        }
        Err(AerieError::PolicyDenied(format!(
            "no grant of {provider_name:?} is available to this account"
        )))
    }
}

/// Searches the candidate grants, in creation order, for one that allows the call.
async fn search_grants(
    pool: &AnyPool,
    rows: &[sqlx::any::AnyRow],
    model: &str,
    purpose: Purpose,
    day: &str,
) -> Result<GrantSearch> {
    let mut search = GrantSearch {
        found: None,
        model_named: false,
        purpose_named: false,
        other_purposes: Vec::new(),
        exhausted: None,
    };
    for row in rows {
        let grant = row_to_grant(row)?;
        if let Some(found) = visit_grant(pool, grant, model, purpose, day, &mut search).await? {
            search.found = Some(found);
            return Ok(search);
        }
    }
    Ok(search)
}

/// Applies one grant to the search, returning it when it allows the call.
async fn visit_grant(
    pool: &AnyPool,
    grant: Grant,
    model: &str,
    purpose: Purpose,
    day: &str,
    search: &mut GrantSearch,
) -> Result<Option<Grant>> {
    if !grant.models.iter().any(|allowed| allowed == model) {
        return Ok(None);
    }
    search.model_named = true;
    if !grant.purposes.is_empty()
        && !grant
            .purposes
            .iter()
            .any(|allowed| allowed == purpose.as_str())
    {
        search.other_purposes.extend(grant.purposes.iter().cloned());
        return Ok(None);
    }
    search.purpose_named = true;
    // A grant can be exhausted. That is a refusal with a different sentence,
    // because the caller can act on it — but it is not the end of the search: a
    // second grant of the same model may still have room, and stopping at the
    // first exhausted one would refuse a call the installation allowed.
    let usage = usage_of(pool, &grant.id, day).await?;
    match spent_reason(&grant, usage) {
        Some(reason) => {
            if search.exhausted.is_none() {
                search.exhausted = Some(reason);
            }
            Ok(None)
        }
        None => Ok(Some(grant)),
    }
}

/// Returns the sentence for the first cap the grant has spent, if any.
fn spent_reason(grant: &Grant, usage: Usage) -> Option<String> {
    if let Some(cap) = grant.caps.tokens_per_day
        && usage.tokens_today >= cap
    {
        return Some(format!(
            "the daily cap of {cap} tokens on {}'s grant is spent; ask them for more",
            grant.grantor_user_id
        ));
    }
    if let Some(cap) = grant.caps.tokens_per_month
        && usage.tokens_this_month >= cap
    {
        return Some(format!(
            "the monthly cap of {cap} tokens on {}'s grant is spent; ask them for more",
            grant.grantor_user_id
        ));
    }
    if let Some(cap) = grant.caps.micros_per_month
        && usage.micros_this_month >= cap
    {
        return Some(format!(
            "the monthly cost cap on {}'s grant is spent; ask them for more",
            grant.grantor_user_id
        ));
    }
    None
}

/// What a grant has left of its monthly cost cap, in millionths of a dollar.
///
/// `None` means no cost cap, which is not the same as nothing left: a caller that reads the absence
/// as zero would refuse a call the grant allows. The answer comes from the same rows [`permits`]
/// reads, so a route that fits the remaining budget cannot then be refused at the charge.
///
/// # Errors
///
/// Returns whatever [`permits`] returns, because a grant that does not permit the call has no
/// remaining budget to report.
pub async fn remaining_micros(
    pool: &AnyPool,
    user_id: &str,
    provider_name: &str,
    model: &str,
    purpose: Purpose,
    day: &str,
) -> Result<Option<i64>> {
    let grant = permits(pool, user_id, provider_name, model, purpose, day).await?;
    let Some(cap) = grant.caps.micros_per_month else {
        return Ok(None);
    };
    let usage = usage_of(pool, &grant.id, day).await?;
    Ok(Some((cap - usage.micros_this_month).max(0)))
}

/// One call that a grant paid for, as the ledger keeps it.
///
/// The caller is the account the grant admits; the provider and the model are what the call spent;
/// the day and the second are when. `grant_usage` keeps the running total, and this keeps the call.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Call {
    /// The account whose request this was.
    pub caller: String,
    /// The provider's identifier, which is what the price table names.
    pub provider_id: String,
    /// The provider's name, so a person reading the ledger does not have to join.
    pub provider: String,
    /// The model the call asked for.
    pub model: String,
    /// The day, as `YYYY-MM-DD`, which is the key `grant_usage` aggregates on.
    pub day: String,
    /// When the call happened, in Unix seconds.
    pub called_at: i64,
    /// The tokens the call used: input plus output, as the provider reported them.
    pub tokens: i64,
    /// What it cost, in micro-units of the price table's currency.
    pub cost_micros: i64,
}

/// Records the tokens and the cost of one call against a grant.
///
/// The check and the write are one transaction, so two calls cannot both read the
/// old total and both pass a cap. This is the write half of [`permits`]; the router
/// calls it after the provider answers and before the reply is returned.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the addition would pass a cap, leaving the
/// usage unchanged, and [`AerieError::NotFound`] when the grant is not there.
pub async fn charge(pool: &AnyPool, grant_id: &str, call: &Call) -> Result<()> {
    let day = call.day.as_str();
    let mut tx = pool.begin().await?;
    charge_usage(
        &mut tx,
        "provider_grants",
        "grant_usage",
        grant_id,
        day,
        call.tokens,
        call.cost_micros,
    )
    .await?;
    // The ledger row is written in the same transaction as the total it belongs to, so a call
    // that was refused for passing a cap leaves neither behind, and a call that was charged always
    // has a row naming who spent what.
    sqlx::query(
        "INSERT INTO cross_user_calls \
         (id, grant_id, caller, provider_id, provider, model, day, called_at, tokens, cost_micros) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(grant_id)
    .bind(&call.caller)
    .bind(&call.provider_id)
    .bind(&call.provider)
    .bind(&call.model)
    .bind(day)
    .bind(call.called_at)
    .bind(call.tokens)
    .bind(call.cost_micros)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Checks a grant's hard caps and adds one call to its usage, inside the caller's transaction.
///
/// The two grant kinds have the same rules and different tables. The names are constants at both
/// call sites and never come from a request, so the identifiers are safe to interpolate.
pub(crate) async fn charge_usage(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    grants: &str,
    usage: &str,
    grant_id: &str,
    day: &str,
    tokens: i64,
    micros: i64,
) -> Result<()> {
    let month = month_start(day);
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT token_cap_day, token_cap_month, cost_cap_month_micros FROM {grants} WHERE id = $1"
    )))
    .bind(grant_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| AerieError::NotFound(format!("grant {grant_id}")))?;
    let cap_day: Option<i64> = row.try_get("token_cap_day")?;
    let cap_month: Option<i64> = row.try_get("token_cap_month")?;
    let cap_micros: Option<i64> = row.try_get("cost_cap_month_micros")?;
    let today: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COALESCE(SUM(tokens), 0) FROM {usage} WHERE grant_id = $1 AND day = $2"
    )))
    .bind(grant_id)
    .bind(day)
    .fetch_one(&mut **tx)
    .await?;
    let spent_tokens: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COALESCE(SUM(tokens), 0) FROM {usage} WHERE grant_id = $1 AND day >= $2"
    )))
    .bind(grant_id)
    .bind(&month)
    .fetch_one(&mut **tx)
    .await?;
    let spent_micros: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COALESCE(SUM(cost_micros), 0) FROM {usage} WHERE grant_id = $1 AND day >= $2"
    )))
    .bind(grant_id)
    .bind(&month)
    .fetch_one(&mut **tx)
    .await?;
    if let Some(cap) = cap_day
        && today.saturating_add(tokens) > cap
    {
        return Err(AerieError::PolicyDenied(format!(
            "this call would pass the daily cap of {cap} tokens"
        )));
    }
    if let Some(cap) = cap_month
        && spent_tokens.saturating_add(tokens) > cap
    {
        return Err(AerieError::PolicyDenied(format!(
            "this call would pass the monthly cap of {cap} tokens"
        )));
    }
    if let Some(cap) = cap_micros
        && spent_micros.saturating_add(micros) > cap
    {
        return Err(AerieError::PolicyDenied(
            "this call would pass the monthly cost cap".to_owned(),
        ));
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {usage} (grant_id, day, tokens, cost_micros) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (grant_id, day) DO UPDATE SET tokens = {usage}.tokens + $3, \
         cost_micros = {usage}.cost_micros + $4"
    )))
    .bind(grant_id)
    .bind(day)
    .bind(tokens)
    .bind(micros)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// One line of a reconciliation: what one caller spent on one provider and model in a month.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reconciled {
    /// The account that spent it.
    pub caller: String,
    /// The provider's name.
    pub provider: String,
    /// The model.
    pub model: String,
    /// How many calls.
    pub calls: i64,
    /// The tokens across those calls.
    pub tokens: i64,
    /// The cost across those calls, in micro-units.
    pub cost_micros: i64,
}

/// Returns one line per caller, provider, and model for the month that `day` falls in.
///
/// This is the question `grant_usage` cannot answer: who spent another person's tokens, on what,
/// and how much. It is computed from the ledger and never from the totals, so the two can be
/// compared — a difference is a defect rather than a rounding.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn reconcile(pool: &AnyPool, day: &str) -> Result<Vec<Reconciled>> {
    let month = month_start(day);
    let rows = sqlx::query(
        "SELECT caller, provider, model, COUNT(*) AS calls, \
                COALESCE(SUM(tokens), 0) AS tokens, COALESCE(SUM(cost_micros), 0) AS cost_micros \
         FROM cross_user_calls WHERE day >= $1 AND day < $2 \
         GROUP BY caller, provider, model ORDER BY caller, provider, model",
    )
    .bind(&month)
    .bind(next_month(&month))
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(Reconciled {
                caller: row.try_get("caller")?,
                provider: row.try_get("provider")?,
                model: row.try_get("model")?,
                calls: row.try_get("calls")?,
                tokens: row.try_get("tokens")?,
                cost_micros: row.try_get("cost_micros")?,
            })
        })
        .collect()
}

/// Returns the first day of the month after `month`, which is `YYYY-MM-01`.
fn next_month(month: &str) -> String {
    // The input is `YYYY-MM-01`, so the month is the *second* part and not the rest of the string:
    // `split_once` on the whole thing gives `11-01` for November, which does not parse as a month
    // and silently became January.
    let parts: Vec<&str> = month.split('-').collect();
    let (Some(year), Some(month_part)) = (parts.first(), parts.get(1)) else {
        return month.to_owned();
    };
    let month_number: u32 = month_part.parse().unwrap_or(1);
    let (year, month_number) = if month_number >= 12 {
        (year.parse::<i32>().unwrap_or(0) + 1, 1)
    } else {
        (year.parse().unwrap_or(0), month_number + 1)
    };
    format!("{year:04}-{month_number:02}-01")
}

/// The usage a cap check reads.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Usage {
    /// Tokens spent today.
    pub tokens_today: i64,
    /// Tokens spent in the month so far.
    pub tokens_this_month: i64,
    /// Micro-dollars spent in the month so far.
    pub micros_this_month: i64,
}

/// The usage a grant has recorded for one day and its month.
///
/// The window shows it beside a grant so a person can see how close a cap is before a call is
/// refused. It is the same row [`permits`] and [`charge`] read, so the number a person sees is the
/// number the next call is checked against.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read.
pub async fn usage(pool: &AnyPool, grant_id: &str, day: &str) -> Result<Usage> {
    usage_of(pool, grant_id, day).await
}

async fn usage_of(pool: &AnyPool, grant_id: &str, day: &str) -> Result<Usage> {
    usage_of_table(pool, "grant_usage", grant_id, day).await
}

/// Reads the usage a cap check reads from one usage table.
pub(crate) async fn usage_of_table(
    pool: &AnyPool,
    table: &str,
    grant_id: &str,
    day: &str,
) -> Result<Usage> {
    let month = month_start(day);
    let tokens_today: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COALESCE(SUM(tokens), 0) FROM {table} WHERE grant_id = $1 AND day = $2"
    )))
    .bind(grant_id)
    .bind(day)
    .fetch_one(pool)
    .await?;
    let tokens_this_month: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COALESCE(SUM(tokens), 0) FROM {table} WHERE grant_id = $1 AND day >= $2"
    )))
    .bind(grant_id)
    .bind(&month)
    .fetch_one(pool)
    .await?;
    let micros_this_month: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COALESCE(SUM(cost_micros), 0) FROM {table} WHERE grant_id = $1 AND day >= $2"
    )))
    .bind(grant_id)
    .bind(&month)
    .fetch_one(pool)
    .await?;
    Ok(Usage {
        tokens_today,
        tokens_this_month,
        micros_this_month,
    })
}

/// The first UTC day of the month a day falls in.
///
/// The caller supplies the day, because the store does no calendar arithmetic
/// anywhere else and a second copy of the civil-from-days conversion is a second
/// place for it to be wrong.
pub(crate) fn month_start(day: &str) -> String {
    match day.split_once('-') {
        Some((year, rest)) => match rest.split_once('-') {
            Some((month, _)) => format!("{year}-{month}-01"),
            None => day.to_owned(),
        },
        None => day.to_owned(),
    }
}

/// The grant-shaped answer for an owner using their own provider.
fn own_grant(provider: &crate::providers::Provider) -> Grant {
    Grant {
        id: String::new(),
        grantor_user_id: provider.owner_user_id.clone().unwrap_or_default(),
        grantee_team_id: None,
        grantee_member_id: None,
        provider_id: provider.id.clone(),
        models: provider.models.clone(),
        purposes: Vec::new(),
        caps: Caps {
            tokens_per_day: None,
            tokens_per_month: None,
            micros_per_month: None,
        },
        expires_at: i64::MAX,
        revoked: false,
    }
}

fn row_to_grant(row: &sqlx::any::AnyRow) -> Result<Grant> {
    let models: String = row.try_get("allowed_models_json")?;
    let purposes: String = row.try_get("allowed_purposes_json")?;
    let state: String = row.try_get("state")?;
    Ok(Grant {
        id: row.try_get("id")?,
        grantor_user_id: row.try_get("grantor_user_id")?,
        grantee_team_id: row.try_get("grantee_team_id")?,
        grantee_member_id: row.try_get("grantee_member_id")?,
        provider_id: row.try_get("provider_id")?,
        models: serde_json::from_str(&models)
            .map_err(|e| AerieError::Storage(format!("the models are not a list: {e}")))?,
        purposes: serde_json::from_str(&purposes)
            .map_err(|e| AerieError::Storage(format!("the purposes are not a list: {e}")))?,
        caps: Caps {
            tokens_per_day: row.try_get("token_cap_day")?,
            tokens_per_month: row.try_get("token_cap_month")?,
            micros_per_month: row.try_get("cost_cap_month_micros")?,
        },
        expires_at: row.try_get("expires_at")?,
        revoked: state == "revoked",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One call to charge, with the facts the ledger needs and a fixed second.
    fn call(tokens: i64, cost_micros: i64) -> Call {
        Call {
            caller: "member".to_owned(),
            provider_id: "p-1".to_owned(),
            provider: "acme".to_owned(),
            model: "a-model".to_owned(),
            day: DAY.to_owned(),
            called_at: 1_760_000_000,
            tokens,
            cost_micros,
        }
    }
    use crate::Store;

    /// The UTC day every test charges against.
    const DAY: &str = "2026-11-03";

    struct Fixture {
        store: Store,
        grantor: String,
        grantee: String,
        team: String,
        provider: String,
    }

    /// A grantor with a provider, a team, and one other member of that team.
    async fn fixture() -> Fixture {
        let store = Store::open_memory().await.unwrap();
        let owner = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let grantor = owner.user_id.to_string();
        let team = crate::teams::create(store.pool(), "Lab", "lab", &grantor)
            .await
            .unwrap();
        let grantee_user = crate::users::create(
            store.pool(),
            "rev",
            "a long password 2",
            crate::users::Role::Member,
        )
        .await
        .unwrap();
        let grantee = grantee_user.id.to_string();
        crate::teams::add_member(store.pool(), &team, &grantee, "active")
            .await
            .unwrap();
        let provider = crate::providers::add(
            store.pool(),
            Some(&grantor),
            "mine",
            crate::providers::Kind::OpenAICompatible,
            crate::providers::ReasoningDialect::OpenAi,
            "https://api.example/v1",
            "sealed",
            &["qwen3-coder".to_owned(), "qwen3-max".to_owned()],
        )
        .await
        .unwrap();
        Fixture {
            store,
            grantor,
            grantee,
            team,
            provider,
        }
    }

    async fn grant_to_team(f: &Fixture, caps: Caps) -> String {
        grant(
            f.store.pool(),
            &NewGrant {
                grantor: &f.grantor,
                provider_name: "mine",
                grantee: Grantee::Team(&f.team),
                models: &["qwen3-coder".to_owned()],
                purposes: &[Purpose::Verification],
                caps,
                expires_at: now_unix() + 3600,
            },
        )
        .await
        .unwrap()
    }

    fn caps(tokens: i64) -> Caps {
        Caps {
            tokens_per_day: Some(tokens),
            tokens_per_month: None,
            micros_per_month: None,
        }
    }

    #[tokio::test]
    async fn the_installation_provider_needs_no_grant_and_another_accounts_does() {
        let f = fixture().await;
        // The row a first run writes has no owner: it is the installation's provider, which every
        // enabled account can see and which ADR 0013 makes the hub's own key. It was refused, which
        // made the desktop's own chat fail with "no grant names the model".
        let installation = crate::providers::add(
            f.store.pool(),
            None,
            "everyone",
            crate::providers::Kind::OpenAICompatible,
            crate::providers::ReasoningDialect::OpenAi,
            "http://127.0.0.1:11434",
            "",
            &["llama".to_owned()],
        )
        .await
        .unwrap();
        let permitted = permits(
            f.store.pool(),
            &f.grantee,
            "everyone",
            "llama",
            Purpose::General,
            DAY,
        )
        .await
        .expect("the installation provider is not refused");
        assert_eq!(permitted.provider_id, installation);
        // It has no grant, so there is nothing to charge: an empty identifier is what the call path
        // reads to decide the call is the hub's own.
        assert!(
            permitted.id.is_empty(),
            "the installation provider has no grant"
        );

        // Another account's provider is still reachable only through a grant, which is the rule the
        // installation case must not weaken.
        let refused = permits(
            f.store.pool(),
            &f.grantee,
            "mine",
            "qwen3-max",
            Purpose::General,
            DAY,
        )
        .await
        .expect_err("an ungranted model of another owner was permitted");
        assert!(
            refused.message().contains("qwen3-max"),
            "{}",
            refused.message()
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_team_grant_lets_a_member_use_one_model_for_one_purpose() {
        let f = fixture().await;
        grant_to_team(&f, caps(1000)).await;
        let allowed = permits(
            f.store.pool(),
            &f.grantee,
            "mine",
            "qwen3-coder",
            Purpose::Verification,
            DAY,
        )
        .await
        .unwrap();
        assert_eq!(allowed.grantor_user_id, f.grantor);
        assert_eq!(allowed.provider_id, f.provider);
        // The model the grant does not name is refused, and the reason says so.
        let other = permits(
            f.store.pool(),
            &f.grantee,
            "mine",
            "qwen3-max",
            Purpose::Verification,
            DAY,
        )
        .await
        .expect_err("an ungranted model was permitted");
        assert!(
            other.message().contains("qwen3-max"),
            "the refusal does not name the model: {}",
            other.message()
        );
        // And the purpose it does not name is refused with its own sentence.
        let purpose = permits(
            f.store.pool(),
            &f.grantee,
            "mine",
            "qwen3-coder",
            Purpose::General,
            DAY,
        )
        .await
        .expect_err("an ungranted purpose was permitted");
        assert!(
            purpose.message().contains("verification"),
            "the refusal does not name the purpose: {}",
            purpose.message()
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn the_owner_needs_no_grant_for_their_own_provider() {
        let f = fixture().await;
        let own = permits(
            f.store.pool(),
            &f.grantor,
            "mine",
            "qwen3-max",
            Purpose::General,
            DAY,
        )
        .await
        .unwrap();
        assert!(own.id.is_empty(), "an owner got a grant row");
        assert!(own.caps.tokens_per_day.is_none());
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_denied_day_ends_at_the_cap_and_the_refusal_names_the_grantor() {
        let f = fixture().await;
        let grant_id = grant_to_team(&f, caps(100)).await;
        charge(f.store.pool(), &grant_id, &call(100, 0))
            .await
            .unwrap();
        let refused = permits(
            f.store.pool(),
            &f.grantee,
            "mine",
            "qwen3-coder",
            Purpose::Verification,
            DAY,
        )
        .await
        .expect_err("a spent cap still permitted a call");
        assert!(
            refused.message().contains(&f.grantor),
            "the refusal does not say who to ask: {}",
            refused.message()
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_charge_that_would_pass_a_cap_is_refused_and_changes_nothing() {
        let f = fixture().await;
        let grant_id = grant_to_team(&f, caps(100)).await;
        charge(f.store.pool(), &grant_id, &call(60, 0))
            .await
            .unwrap();
        let refused = charge(f.store.pool(), &grant_id, &call(60, 0)).await;
        assert!(refused.is_err(), "a call passed the daily cap");
        // The refusal left the total where it was, so the next legal call works.
        charge(f.store.pool(), &grant_id, &call(40, 0))
            .await
            .unwrap();
        let spent = charge(f.store.pool(), &grant_id, &call(1, 0)).await;
        assert!(spent.is_err(), "the cap was exceeded after a refusal");
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_grant_with_no_cap_and_a_grant_with_no_expiry_are_both_refused() {
        let f = fixture().await;
        let uncapped = grant(
            f.store.pool(),
            &NewGrant {
                grantor: &f.grantor,
                provider_name: "mine",
                grantee: Grantee::Team(&f.team),
                models: &["qwen3-coder".to_owned()],
                purposes: &[],
                caps: Caps {
                    tokens_per_day: None,
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                expires_at: now_unix() + 3600,
            },
        )
        .await;
        assert!(uncapped.is_err(), "an uncapped grant was accepted");
        let expired = grant(
            f.store.pool(),
            &NewGrant {
                grantor: &f.grantor,
                provider_name: "mine",
                grantee: Grantee::Team(&f.team),
                models: &["qwen3-coder".to_owned()],
                purposes: &[],
                caps: caps(10),
                expires_at: now_unix() - 1,
            },
        )
        .await;
        assert!(expired.is_err(), "an already-expired grant was accepted");
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_grant_of_a_model_the_provider_does_not_serve_is_refused() {
        let f = fixture().await;
        let refused = grant(
            f.store.pool(),
            &NewGrant {
                grantor: &f.grantor,
                provider_name: "mine",
                grantee: Grantee::Team(&f.team),
                models: &["gpt-4o".to_owned()],
                purposes: &[],
                caps: caps(10),
                expires_at: now_unix() + 3600,
            },
        )
        .await;
        let error = refused.expect_err("a grant named a model the provider does not serve");
        assert!(
            error.message().contains("does not serve"),
            "the refusal says something else: {}",
            error.message()
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn revoking_a_grant_stops_the_next_call_and_keeps_the_row() {
        let f = fixture().await;
        let grant_id = grant_to_team(&f, caps(1000)).await;
        permits(
            f.store.pool(),
            &f.grantee,
            "mine",
            "qwen3-coder",
            Purpose::Verification,
            DAY,
        )
        .await
        .unwrap();
        revoke(f.store.pool(), &f.grantor, &grant_id).await.unwrap();
        let refused = permits(
            f.store.pool(),
            &f.grantee,
            "mine",
            "qwen3-coder",
            Purpose::Verification,
            DAY,
        )
        .await;
        assert!(refused.is_err(), "a revoked grant still permitted a call");
        let kept = granted(f.store.pool(), &f.grantor).await.unwrap();
        assert_eq!(kept.len(), 1, "the revoked grant was deleted");
        assert!(kept[0].revoked);
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_member_of_no_team_sees_no_team_grant() {
        let f = fixture().await;
        grant_to_team(&f, caps(1000)).await;
        let outsider = crate::users::create(
            f.store.pool(),
            "out",
            "a long password 3",
            crate::users::Role::Member,
        )
        .await
        .unwrap();
        let refused = permits(
            f.store.pool(),
            &outsider.id.to_string(),
            "mine",
            "qwen3-coder",
            Purpose::Verification,
            DAY,
        )
        .await;
        assert!(refused.is_err(), "a stranger used a team grant");
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_suspended_member_loses_the_team_grant() {
        let f = fixture().await;
        grant_to_team(&f, caps(1000)).await;
        let member: String =
            sqlx::query_scalar("SELECT id FROM team_members WHERE team_id = $1 AND user_id = $2")
                .bind(&f.team)
                .bind(&f.grantee)
                .fetch_one(f.store.pool())
                .await
                .unwrap();
        sqlx::query("UPDATE team_members SET status = 'suspended' WHERE id = $1")
            .bind(&member)
            .execute(f.store.pool())
            .await
            .unwrap();
        let refused = permits(
            f.store.pool(),
            &f.grantee,
            "mine",
            "qwen3-coder",
            Purpose::Verification,
            DAY,
        )
        .await;
        assert!(refused.is_err(), "a suspended member kept the grant");
        f.store.close().await;
    }

    #[tokio::test]
    async fn an_exhausted_grant_does_not_hide_a_second_grant_with_room() {
        let f = fixture().await;
        // The first grant is for ten tokens and is spent. The second has room, and
        // the call must use it rather than refuse on the first.
        let first = grant(
            f.store.pool(),
            &NewGrant {
                grantor: &f.grantor,
                provider_name: "mine",
                grantee: Grantee::Team(&f.team),
                models: &["qwen3-coder".to_owned()],
                purposes: &[Purpose::Verification],
                caps: caps(10),
                expires_at: now_unix() + 3600,
            },
        )
        .await
        .unwrap();
        charge(f.store.pool(), &first, &call(10, 0)).await.unwrap();
        grant_to_team(&f, caps(1000)).await;
        let allowed = permits(
            f.store.pool(),
            &f.grantee,
            "mine",
            "qwen3-coder",
            Purpose::Verification,
            DAY,
        )
        .await
        .expect("the second grant had room and was not used");
        assert_ne!(allowed.id, first, "the spent grant was chosen again");
        f.store.close().await;
    }

    #[tokio::test]
    async fn every_charged_call_writes_one_ledger_row_and_a_refused_one_writes_none() {
        // The ledger answers "who spent another person's tokens this month, and on what", which
        // the running total cannot: the row names the caller, the provider, the model, and the
        // second. A refused charge must leave neither the total nor a row.
        let f = fixture().await;
        let grant_id = grant_to_team(&f, caps(100)).await;
        charge(f.store.pool(), &grant_id, &call(40, 7))
            .await
            .unwrap();
        charge(f.store.pool(), &grant_id, &call(50, 3))
            .await
            .unwrap();
        let refused = charge(f.store.pool(), &grant_id, &call(20, 0)).await;
        assert!(refused.is_err(), "a charge over the cap was accepted");

        let rows = reconcile(f.store.pool(), DAY).await.unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].caller, "member");
        assert_eq!(rows[0].provider, "acme");
        assert_eq!(rows[0].model, "a-model");
        assert_eq!(rows[0].calls, 2, "the refused charge was written");
        assert_eq!(rows[0].tokens, 90);
        assert_eq!(rows[0].cost_micros, 10);
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_reconciliation_names_the_month_it_is_for() {
        let f = fixture().await;
        let grant_id = grant_to_team(&f, caps(1_000)).await;
        let mut january = call(10, 1);
        january.day = "2026-01-31".to_owned();
        charge(f.store.pool(), &grant_id, &january).await.unwrap();
        let mut february = call(20, 2);
        february.day = "2026-02-01".to_owned();
        charge(f.store.pool(), &grant_id, &february).await.unwrap();

        let january_rows = reconcile(f.store.pool(), "2026-01-15").await.unwrap();
        assert_eq!(january_rows.len(), 1, "{january_rows:?}");
        assert_eq!(january_rows[0].tokens, 10, "January holds the January call");
        let february_rows = reconcile(f.store.pool(), "2026-02-15").await.unwrap();
        assert_eq!(february_rows.len(), 1, "{february_rows:?}");
        assert_eq!(february_rows[0].tokens, 20);
        // December rolls into the next year, which is the arithmetic a month boundary gets wrong.
        assert!(
            reconcile(f.store.pool(), "2026-12-31")
                .await
                .unwrap()
                .is_empty()
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn two_calls_racing_a_cap_cannot_both_pass_it() {
        let f = fixture().await;
        let grant_id = grant_to_team(&f, caps(100)).await;
        let first_call = call(100, 0);
        let second_call = call(100, 0);
        let one = charge(f.store.pool(), &grant_id, &first_call);
        let two = charge(f.store.pool(), &grant_id, &second_call);
        let (first, second) = tokio::join!(one, two);
        let passed = usize::from(first.is_ok()) + usize::from(second.is_ok());
        assert_eq!(passed, 1, "both charges passed a cap of 100 tokens");
        f.store.close().await;
    }
}
