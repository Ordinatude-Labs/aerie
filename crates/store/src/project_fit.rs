//! Does this work belong in this project?
//!
//! The signal is local and explicit: a project declares the categories of work it accepts, and a
//! request names its category. That is not a classifier and does not pretend to be one — it is the
//! one signal a person wrote down, so a mismatch has a sentence a person can act on rather than a
//! score. A project that declares nothing accepts everything, because no claim is not a claim.
//!
//! A second signal is the project's own budget. A project that has spent its day cannot fit the next
//! call, and the question a person answers is the same card a category misfit raises, marked with
//! the [`Signal::Budget`] reason and naming the projects that still have room.
//!
//! # What a mismatch is not
//!
//! It is not a permission. The grant gate, the budget, and the risk class still decide whether the
//! work may run; this module only says that the project it would run in is not the project the work
//! looks like. A person can allow a category for a project, and that answer is remembered here.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// What a person answered about one category in one project.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Preference {
    /// The category belongs in this project.
    Allow,
    /// It does not, and asking again is not useful.
    Deny,
}

impl Preference {
    /// The answer as stored.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
        }
    }

    /// Parses a stored answer.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "allow" => Some(Self::Allow),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }
}

/// What raised a fit question.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Signal {
    /// The project does not declare the category the work names.
    Category,
    /// The project has spent its daily budget and cannot fit the next call.
    Budget,
    /// The request names a mail or calendar account the project does not map.
    Account,
}

impl Signal {
    /// The signal as stored in a decision's `signals_json`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Category => "category",
            Self::Budget => "budget",
            Self::Account => "account",
        }
    }

    /// Parses a stored signal, with a category as the answer for a row written before the field.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        match text.trim() {
            "budget" => Self::Budget,
            "account" => Self::Account,
            _ => Self::Category,
        }
    }
}

/// The verdict on one signal in one project.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fit {
    /// True when the work fits, or a person said it does.
    pub clear: bool,
    /// Which signal raised the question.
    pub signal: Signal,
    /// Why, in one sentence.
    pub reason: String,
    /// Other projects that could take the work: those that declare the category, or those that
    /// still have budget room for a budget question.
    pub alternatives: Vec<String>,
    /// The stored answer that decided it, when one did.
    pub preference: Option<Preference>,
}

/// One recorded decision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Decision {
    /// The identifier.
    pub id: String,
    /// The project.
    pub project: String,
    /// The category the request named.
    pub category: String,
    /// Which signal raised the question: `category` or `budget`.
    pub signal: Signal,
    /// `clear` or `mismatch`.
    pub verdict: String,
    /// `continued`, `allowed`, `denied`, or `refused`.
    pub action: String,
    /// Why.
    pub reason: String,
    /// Who decided, when a person did.
    pub decided_by: Option<String>,
    /// When.
    pub decided_at: i64,
    /// `pending` while a person is being asked, `decided` once answered or expired.
    pub state: String,
    /// When the question stops waiting.
    pub expires_at: Option<i64>,
    /// The project a switch chose, when the answer was `switch`.
    pub switched_to: Option<String>,
    /// The other projects that declare the category, as the question recorded them.
    pub alternatives: Vec<String>,
    /// The kind of the account a question names, when the signal is [`Signal::Account`].
    pub account_kind: Option<String>,
    /// The account a question names, when the signal is [`Signal::Account`].
    pub account: Option<String>,
    /// The bot scope the question was raised under, when one narrowed it.
    pub bot: Option<String>,
    /// The task scope the question was raised under, when one narrowed it.
    pub task: Option<String>,
}

fn row_to_decision(row: &sqlx::any::AnyRow) -> Decision {
    let signals: serde_json::Value =
        serde_json::from_str(&row.get::<String, _>("signals_json")).unwrap_or_default();
    let alternatives = signals["alternatives"]
        .as_array()
        .map(|values| {
            values
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    Decision {
        id: row.get("id"),
        project: row.get("project"),
        category: row.get("category"),
        signal: Signal::parse(signals["signal"].as_str().unwrap_or("category")),
        verdict: row.get("verdict"),
        action: row.get("action"),
        reason: row.get("reason"),
        decided_by: row.get("decided_by"),
        decided_at: row.get("decided_at"),
        state: row.get("state"),
        expires_at: row.get("expires_at"),
        switched_to: row.get("switched_to"),
        alternatives,
        account_kind: signals["account_kind"].as_str().map(str::to_owned),
        account: signals["account"].as_str().map(str::to_owned),
        bot: signals["bot"].as_str().map(str::to_owned),
        task: signals["task"].as_str().map(str::to_owned),
    }
}

/// Decides whether one category fits one project, using the project's declaration and a remembered
/// answer.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a blank category, [`AerieError::NotFound`] when the project is
/// not there, and [`AerieError::Storage`] when a row cannot be read.
pub async fn evaluate(pool: &AnyPool, project: &str, category: &str) -> Result<Fit> {
    let category = category.trim().to_ascii_lowercase();
    if category.is_empty() {
        return Err(AerieError::Invalid(
            "a fit check names the category the work is".to_owned(),
        ));
    }
    let row = crate::projects::get(pool, project).await?;
    if row.categories.is_empty() {
        return Ok(Fit {
            clear: true,
            signal: Signal::Category,
            reason: format!("{} declares no category, so it accepts any work", row.name),
            alternatives: Vec::new(),
            preference: None,
        });
    }
    let preference = preference_of(pool, &row.name, &category).await?;
    let alternatives = alternatives_for(pool, &row.name, &category).await?;
    if row.categories.iter().any(|declared| declared == &category) {
        return Ok(Fit {
            clear: true,
            signal: Signal::Category,
            reason: format!("{} declares {category}", row.name),
            alternatives,
            preference: None,
        });
    }
    match preference {
        Some(Preference::Allow) => Ok(Fit {
            clear: true,
            signal: Signal::Category,
            reason: format!("a person allowed {category} in {}", row.name),
            alternatives,
            preference,
        }),
        Some(Preference::Deny) => Ok(Fit {
            clear: false,
            signal: Signal::Category,
            reason: format!("a person denied {category} in {}", row.name),
            alternatives,
            preference,
        }),
        None => Ok(Fit {
            clear: false,
            signal: Signal::Category,
            reason: format!(
                "{} declares {}, not {category}",
                row.name,
                row.categories.join(", ")
            ),
            alternatives,
            preference: None,
        }),
    }
}

/// Decides whether a project has room in its daily budget for the next call.
///
/// A project with no cap has room. A project that has reached a cap is a mismatch with
/// [`Signal::Budget`], and its alternatives are the other projects that still have room for `day`.
/// The rule is the same one [`crate::projects::check_budget`] applies: the call that crosses a cap
/// is allowed, and the next one is not.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the project is not there, and [`AerieError::Storage`] when
/// the spend or the other projects cannot be read.
pub async fn evaluate_budget(pool: &AnyPool, project: &str, day: &str) -> Result<Fit> {
    let row = crate::projects::get(pool, project).await?;
    match crate::projects::check_budget(pool, &row, day).await {
        Ok(()) => Ok(Fit {
            clear: true,
            signal: Signal::Budget,
            reason: format!("{} has room in its budget for {day}", row.name),
            alternatives: Vec::new(),
            preference: None,
        }),
        Err(AerieError::PolicyDenied(reason)) => {
            let alternatives = budget_alternatives(pool, &row.name, day).await?;
            let room = if alternatives.is_empty() {
                "no other project has room in its budget".to_owned()
            } else {
                format!("projects with room: {}", alternatives.join(", "))
            };
            Ok(Fit {
                clear: false,
                signal: Signal::Budget,
                reason: format!("{reason}; {room}"),
                alternatives,
                preference: None,
            })
        }
        Err(error) => Err(error),
    }
}

/// Decides whether the account a request would use is mapped to the project it names.
///
/// A mapping is operator data, not authority: a project that maps the account fits, and a project
/// that does not asks a person. The alternatives are the other projects that map the same account,
/// so a person can move the work where that account belongs.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a blank account name, [`AerieError::NotFound`] when the
/// project is not there, and [`AerieError::Storage`] when the mapping cannot be read.
pub async fn evaluate_account(
    pool: &AnyPool,
    project: &str,
    kind: crate::accounts::Kind,
    account: &str,
    scope: crate::accounts::Scope<'_>,
) -> Result<Fit> {
    let account = account.trim();
    if account.is_empty() {
        return Err(AerieError::Invalid(
            "an account fit check names the account the work would use".to_owned(),
        ));
    }
    let row = crate::projects::get(pool, project).await?;
    let permit = crate::accounts::permits(pool, &row.name, kind, account, scope).await?;
    if permit == crate::accounts::Permit::Allowed {
        return Ok(Fit {
            clear: true,
            signal: Signal::Account,
            reason: format!("{} maps the {} account {account}", row.name, kind.as_str()),
            alternatives: Vec::new(),
            preference: None,
        });
    }
    let mut alternatives = Vec::new();
    for mapped in crate::accounts::projects_mapping(pool, kind, account).await? {
        if mapped != row.name
            && crate::accounts::permits(pool, &mapped, kind, account, scope).await?
                == crate::accounts::Permit::Allowed
        {
            alternatives.push(mapped);
        }
    }
    let reason = match permit {
        crate::accounts::Permit::OutsideBot => format!(
            "{} maps the {} account {account}, but bot {} is not scoped to use it",
            row.name,
            kind.as_str(),
            scope.bot.unwrap_or_default()
        ),
        crate::accounts::Permit::OutsideTask => format!(
            "{} maps the {} account {account}, but task {} is not scoped to use it",
            row.name,
            kind.as_str(),
            scope.task.unwrap_or_default()
        ),
        _ => {
            let where_it_belongs = if alternatives.is_empty() {
                format!("no project maps the {} account {account}", kind.as_str())
            } else {
                format!("projects that map it: {}", alternatives.join(", "))
            };
            format!(
                "{} does not map the {} account {account}; {where_it_belongs}",
                row.name,
                kind.as_str()
            )
        }
    };
    Ok(Fit {
        clear: false,
        signal: Signal::Account,
        reason,
        alternatives,
        preference: None,
    })
}

/// The other projects that still have room in their budget for one day.
async fn budget_alternatives(pool: &AnyPool, project: &str, day: &str) -> Result<Vec<String>> {
    let mut alternatives = Vec::new();
    for row in crate::projects::list(pool).await? {
        if row.name == project {
            continue;
        }
        if crate::projects::check_budget(pool, &row, day).await.is_ok() {
            alternatives.push(row.name);
        }
    }
    Ok(alternatives)
}

/// Returns the stored answer for one project and category, or `None`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn preference_of(
    pool: &AnyPool,
    project: &str,
    category: &str,
) -> Result<Option<Preference>> {
    let row: Option<String> = sqlx::query_scalar(
        "SELECT decision FROM project_fit_preferences WHERE project = $1 AND category = $2",
    )
    .bind(project)
    .bind(category)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_deref().and_then(Preference::parse))
}

/// Remembers a person's answer for one project and category.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the project is not there, and [`AerieError::Storage`] when
/// the row cannot be written.
pub async fn remember(
    pool: &AnyPool,
    project: &str,
    category: &str,
    preference: Preference,
    reason: &str,
    by: Option<&str>,
) -> Result<()> {
    let project = crate::projects::get(pool, project).await?.name;
    let category = category.trim().to_ascii_lowercase();
    if category.is_empty() {
        return Err(AerieError::Invalid(
            "a preference names a category".to_owned(),
        ));
    }
    sqlx::query(
        "INSERT INTO project_fit_preferences (id, project, category, decision, reason, created_by, \
         created_at) VALUES ($1, $2, $3, $4, $5, $6, $7) \
         ON CONFLICT (project, category) DO UPDATE SET decision = $4, reason = $5, created_by = $6, \
         created_at = $7",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(&project)
    .bind(&category)
    .bind(preference.as_str())
    .bind(reason.trim())
    .bind(by)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Forgets a person's answer. Returns whether a row went.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be deleted.
pub async fn forget(pool: &AnyPool, project: &str, category: &str) -> Result<bool> {
    let result =
        sqlx::query("DELETE FROM project_fit_preferences WHERE project = $1 AND category = $2")
            .bind(project)
            .bind(category.trim().to_ascii_lowercase())
            .execute(pool)
            .await?;
    Ok(result.rows_affected() > 0)
}

/// Returns every remembered answer, by project and category.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn preferences(pool: &AnyPool) -> Result<Vec<(String, String, Preference)>> {
    let rows = sqlx::query(
        "SELECT project, category, decision FROM project_fit_preferences \
         ORDER BY project, category",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let decision: String = row.get("decision");
            Preference::parse(&decision).map(|preference| {
                (
                    row.get::<String, _>("project"),
                    row.get::<String, _>("category"),
                    preference,
                )
            })
        })
        .collect())
}

/// Records one decision, for the record and for a window to draw.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn record(
    pool: &AnyPool,
    project: &str,
    category: &str,
    fit: &Fit,
    action: &str,
    by: Option<&str>,
) -> Result<Decision> {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO project_fit_decisions (id, project, category, verdict, signals_json, action, \
         reason, decided_by, decided_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(&id)
    .bind(project)
    .bind(category.trim().to_ascii_lowercase())
    .bind(if fit.clear { "clear" } else { "mismatch" })
    .bind(
        serde_json::to_string(&serde_json::json!({
            "signal": fit.signal.as_str(),
            "alternatives": fit.alternatives,
            "preference": fit.preference.map(Preference::as_str),
        }))
        .unwrap_or_else(|_| "{}".to_owned()),
    )
    .bind(action)
    .bind(&fit.reason)
    .bind(by)
    .bind(now_unix())
    .execute(pool)
    .await?;
    let row = sqlx::query("SELECT * FROM project_fit_decisions WHERE id = $1")
        .bind(&id)
        .fetch_one(pool)
        .await?;
    Ok(row_to_decision(&row))
}

/// Returns the decisions, newest first, optionally for one project.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn decisions(pool: &AnyPool, project: Option<&str>) -> Result<Vec<Decision>> {
    let rows = match project {
        Some(project) => {
            sqlx::query(
                "SELECT * FROM project_fit_decisions WHERE project = $1 \
                 ORDER BY decided_at DESC, id DESC",
            )
            .bind(project)
            .fetch_all(pool)
            .await?
        }
        None => {
            sqlx::query("SELECT * FROM project_fit_decisions ORDER BY decided_at DESC, id DESC")
                .fetch_all(pool)
                .await?
        }
    };
    Ok(rows.iter().map(row_to_decision).collect())
}

/// Opens a question that waits for a person, and returns the row its identifier names.
///
/// The request that found the misfit polls this row; a window reads [`pending`] and answers with
/// [`answer`]. A question that nobody answers is closed by [`expire`] with the action `expired`, so a
/// parked request has a deadline rather than a wait that never ends.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn open_pending(
    pool: &AnyPool,
    project: &str,
    category: &str,
    fit: &Fit,
    seconds: i64,
) -> Result<Decision> {
    open_pending_for(
        pool,
        project,
        category,
        fit,
        None,
        crate::accounts::Scope::default(),
        seconds,
    )
    .await
}

/// Opens the question a request that names an account raises, and returns the row its identifier
/// names.
///
/// The account is recorded with the signal, so the answer can check that a switch names a project
/// that maps it rather than a project the person happened to type.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn open_pending_account(
    pool: &AnyPool,
    project: &str,
    category: &str,
    fit: &Fit,
    pending: PendingAccount<'_>,
    seconds: i64,
) -> Result<Decision> {
    open_pending_for(
        pool,
        project,
        category,
        fit,
        Some((pending.kind, pending.account.trim())),
        pending.scope,
        seconds,
    )
    .await
}

/// The account and narrowing scope one pending account question names.
#[derive(Clone, Copy, Debug)]
pub struct PendingAccount<'a> {
    /// Mail or calendar.
    pub kind: crate::accounts::Kind,
    /// The account name.
    pub account: &'a str,
    /// The bot and task scopes that narrowed the project mapping.
    pub scope: crate::accounts::Scope<'a>,
}

/// Opens one waiting question, with an account when the signal is [`Signal::Account`].
async fn open_pending_for(
    pool: &AnyPool,
    project: &str,
    category: &str,
    fit: &Fit,
    account: Option<(crate::accounts::Kind, &str)>,
    scope: crate::accounts::Scope<'_>,
    seconds: i64,
) -> Result<Decision> {
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    let mut signals = serde_json::json!({
        "signal": fit.signal.as_str(),
        "alternatives": fit.alternatives,
    });
    if let Some((kind, account)) = account {
        signals["account_kind"] = serde_json::Value::String(kind.as_str().to_owned());
        signals["account"] = serde_json::Value::String(account.to_owned());
        if let Some(bot) = scope.bot {
            signals["bot"] = serde_json::Value::String(bot.to_owned());
        }
        if let Some(task) = scope.task {
            signals["task"] = serde_json::Value::String(task.to_owned());
        }
    }
    sqlx::query(
        "INSERT INTO project_fit_decisions (id, project, category, verdict, signals_json, action, \
         reason, decided_at, state, expires_at) VALUES ($1, $2, $3, 'mismatch', $4, 'pending', $5, \
         $6, 'pending', $7)",
    )
    .bind(&id)
    .bind(project)
    .bind(category.trim().to_ascii_lowercase())
    .bind(serde_json::to_string(&signals).unwrap_or_else(|_| "{}".to_owned()))
    .bind(&fit.reason)
    .bind(now)
    .bind(now.saturating_add(seconds))
    .execute(pool)
    .await?;
    decision(pool, &id).await
}

/// Returns the questions that are still waiting at `now`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn pending(pool: &AnyPool, now: i64) -> Result<Vec<Decision>> {
    let rows = sqlx::query(
        "SELECT * FROM project_fit_decisions WHERE state = 'pending' AND expires_at > $1 \
         ORDER BY decided_at ASC",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(row_to_decision).collect())
}

/// Returns one decision.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when it is not there.
pub async fn decision(pool: &AnyPool, id: &str) -> Result<Decision> {
    let row = sqlx::query("SELECT * FROM project_fit_decisions WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("the project-fit decision {id}")))?;
    Ok(row_to_decision(&row))
}

/// Answers a waiting question.
///
/// `action` is `continue` (this request once), `allow` (and remember it for the project), `switch`
/// (with `switched_to`), `deny`, or `cancel`. Only a pending row can be answered, so two answers
/// cannot both win.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an action that is not one of the five or a switch with no
/// project, and [`AerieError::NotFound`] when the row is missing or already decided.
pub async fn answer(
    pool: &AnyPool,
    id: &str,
    action: &str,
    by: Option<&str>,
    switched_to: Option<&str>,
) -> Result<Decision> {
    let action = action.trim().to_ascii_lowercase();
    if !["continue", "allow", "switch", "deny", "cancel"].contains(&action.as_str()) {
        return Err(AerieError::Invalid(format!(
            "{action:?} is not an answer; use continue, allow, switch, deny, or cancel"
        )));
    }
    if action == "switch" && switched_to.is_none() {
        return Err(AerieError::Invalid(
            "a switch names the project to switch to".to_owned(),
        ));
    }
    let current = decision(pool, id).await?;
    if current.state != "pending" {
        return Err(AerieError::NotFound(format!(
            "the project-fit decision {id} is already {}",
            current.state
        )));
    }
    if action == "allow" && current.signal == Signal::Account {
        return Err(AerieError::Invalid(
            "an account signal is not remembered as a category; map the account to the project \
             with `aerie-hub project account add`"
                .to_owned(),
        ));
    }
    if action == "allow" {
        remember(
            pool,
            &current.project,
            &current.category,
            Preference::Allow,
            "allowed from the project-fit card",
            by,
        )
        .await?;
    }
    let switched_to = if action == "switch" {
        let target = switched_to.unwrap_or_default().trim();
        // A switch has to name a project that exists; an answer that points nowhere would run the
        // request in the project the person just rejected.
        let target = crate::projects::get(pool, target).await?.name;
        // A switch raised by an account has a narrower rule: the target must map that account, or
        // the same question would ask again the moment the request moved.
        if current.signal == Signal::Account {
            let kind = current
                .account_kind
                .as_deref()
                .and_then(crate::accounts::Kind::parse)
                .ok_or_else(|| {
                    AerieError::Storage(format!(
                        "the project-fit decision {id} names an account without a kind"
                    ))
                })?;
            let account = current.account.as_deref().unwrap_or_default();
            let permit = crate::accounts::permits(
                pool,
                &target,
                kind,
                account,
                crate::accounts::Scope {
                    bot: current.bot.as_deref(),
                    task: current.task.as_deref(),
                },
            )
            .await?;
            match permit {
                crate::accounts::Permit::Allowed => {}
                crate::accounts::Permit::NotMapped => {
                    return Err(AerieError::Invalid(format!(
                        "{target} does not map the {} account {account}",
                        kind.as_str()
                    )));
                }
                crate::accounts::Permit::OutsideBot => {
                    return Err(AerieError::Invalid(format!(
                        "{target} maps the {} account {account}, but bot {} is not scoped to use it",
                        kind.as_str(),
                        current.bot.as_deref().unwrap_or_default()
                    )));
                }
                crate::accounts::Permit::OutsideTask => {
                    return Err(AerieError::Invalid(format!(
                        "{target} maps the {} account {account}, but task {} is not scoped to use it",
                        kind.as_str(),
                        current.task.as_deref().unwrap_or_default()
                    )));
                }
            }
        }
        Some(target)
    } else {
        None
    };
    sqlx::query(
        "UPDATE project_fit_decisions SET state = 'decided', action = $2, decided_by = $3, \
         decided_at = $4, switched_to = $5 WHERE id = $1 AND state = 'pending'",
    )
    .bind(id)
    .bind(&action)
    .bind(by)
    .bind(now_unix())
    .bind(&switched_to)
    .execute(pool)
    .await?;
    decision(pool, id).await
}

/// Closes questions whose deadline passed. Returns how many.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be written.
pub async fn expire(pool: &AnyPool, now: i64) -> Result<u64> {
    let result = sqlx::query(
        "UPDATE project_fit_decisions SET state = 'decided', action = 'expired', \
         decided_at = $1 WHERE state = 'pending' AND expires_at <= $1",
    )
    .bind(now)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

/// The other projects that declare one category, for a switch a person may want.
async fn alternatives_for(pool: &AnyPool, project: &str, category: &str) -> Result<Vec<String>> {
    Ok(crate::projects::list(pool)
        .await?
        .into_iter()
        .filter(|row| {
            row.name != project && row.categories.iter().any(|declared| declared == category)
        })
        .map(|row| row.name)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store_with_projects() -> crate::Store {
        let store = crate::Store::open_memory().await.unwrap();
        crate::projects::create(store.pool(), "Work").await.unwrap();
        crate::projects::create(store.pool(), "Personal")
            .await
            .unwrap();
        crate::projects::set_categories(
            store.pool(),
            "Work",
            &["change".to_owned(), "review".to_owned()],
        )
        .await
        .unwrap();
        crate::projects::set_categories(store.pool(), "Personal", &["support".to_owned()])
            .await
            .unwrap();
        store
    }

    #[tokio::test]
    async fn a_declared_category_fits_and_an_undeclared_one_names_the_alternative() {
        let store = store_with_projects().await;
        let fit = evaluate(store.pool(), "Work", "change").await.unwrap();
        assert!(fit.clear, "{}", fit.reason);
        let fit = evaluate(store.pool(), "Work", "support").await.unwrap();
        assert!(!fit.clear);
        assert!(
            fit.reason.contains("declares change, review"),
            "{}",
            fit.reason
        );
        assert_eq!(fit.alternatives, vec!["Personal"]);
        // A project that declares nothing accepts any category.
        crate::projects::create(store.pool(), "Loose")
            .await
            .unwrap();
        let fit = evaluate(store.pool(), "Loose", "anything").await.unwrap();
        assert!(fit.clear);
        store.close().await;
    }

    #[tokio::test]
    async fn a_project_without_room_is_a_budget_mismatch_and_names_the_ones_with_room() {
        let store = crate::Store::open_memory().await.unwrap();
        for name in ["Work", "Personal", "Full", "Spare"] {
            crate::projects::create(store.pool(), name).await.unwrap();
        }
        // Work, Personal, and Full have a cap and have spent it; Spare declares no cap.
        for name in ["Work", "Personal", "Full"] {
            crate::projects::set_scope(store.pool(), name, None, Some(1), None)
                .await
                .unwrap();
        }
        let day = "2026-10-31";
        for name in ["Work", "Personal", "Full"] {
            let project = crate::projects::get(store.pool(), name).await.unwrap();
            crate::projects::record_spend(store.pool(), &project.id, day, 1, 0)
                .await
                .unwrap();
        }

        let fit = evaluate_budget(store.pool(), "Work", day).await.unwrap();
        assert!(!fit.clear, "{}", fit.reason);
        assert_eq!(fit.signal, Signal::Budget);
        assert_eq!(fit.alternatives, vec!["Spare".to_owned()]);
        assert!(fit.reason.contains("made its 1 calls"), "{}", fit.reason);
        assert!(
            fit.reason.contains("projects with room: Spare"),
            "{}",
            fit.reason
        );

        // A project with no cap has room, and a budget check on it is clear.
        let fit = evaluate_budget(store.pool(), "Spare", day).await.unwrap();
        assert!(fit.clear, "{}", fit.reason);
        assert_eq!(fit.signal, Signal::Budget);

        // The pending question keeps the signal and the alternatives for the card.
        let fit = evaluate_budget(store.pool(), "Work", day).await.unwrap();
        let question = open_pending(store.pool(), "Work", "change", &fit, 300)
            .await
            .unwrap();
        assert_eq!(question.signal, Signal::Budget);
        assert_eq!(question.alternatives, vec!["Spare".to_owned()]);
        store.close().await;
    }

    #[tokio::test]
    async fn a_remembered_answer_decides_and_a_decision_is_recorded() {
        let store = store_with_projects().await;
        remember(
            store.pool(),
            "Work",
            "support",
            Preference::Allow,
            "a one-off request",
            Some("owner"),
        )
        .await
        .unwrap();
        let fit = evaluate(store.pool(), "Work", "support").await.unwrap();
        assert!(fit.clear);
        assert_eq!(fit.preference, Some(Preference::Allow));
        record(
            store.pool(),
            "Work",
            "support",
            &fit,
            "allowed",
            Some("owner"),
        )
        .await
        .unwrap();
        let decisions = decisions(store.pool(), Some("Work")).await.unwrap();
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0].action, "allowed");
        assert!(forget(store.pool(), "Work", "support").await.unwrap());
        assert!(!forget(store.pool(), "Work", "support").await.unwrap());
        let fit = evaluate(store.pool(), "Work", "support").await.unwrap();
        assert!(!fit.clear, "forgetting the answer asks again");
        store.close().await;
    }

    #[tokio::test]
    async fn a_pending_question_waits_for_one_answer_and_then_expires() {
        let store = store_with_projects().await;
        let fit = evaluate(store.pool(), "Work", "support").await.unwrap();
        let question = open_pending(store.pool(), "Work", "support", &fit, 300)
            .await
            .unwrap();
        assert_eq!(question.state, "pending");
        assert_eq!(question.action, "pending");
        assert_eq!(question.expires_at, Some(question.decided_at + 300));
        assert_eq!(pending(store.pool(), now_unix()).await.unwrap().len(), 1);

        let answered = answer(store.pool(), &question.id, "allow", Some("owner"), None)
            .await
            .unwrap();
        assert_eq!(answered.state, "decided");
        assert_eq!(answered.action, "allow");
        assert_eq!(
            preference_of(store.pool(), "Work", "support")
                .await
                .unwrap(),
            Some(Preference::Allow)
        );
        // A second answer is refused, and the first stands.
        assert!(
            answer(store.pool(), &question.id, "deny", None, None)
                .await
                .is_err()
        );
        assert!(pending(store.pool(), now_unix()).await.unwrap().is_empty());

        // An unanswered question past its deadline is closed as `expired`.
        let fit = evaluate(store.pool(), "Work", "review").await.unwrap();
        let waiting = open_pending(store.pool(), "Work", "review", &fit, 1)
            .await
            .unwrap();
        assert_eq!(expire(store.pool(), now_unix() + 2).await.unwrap(), 1);
        let closed = decision(store.pool(), &waiting.id).await.unwrap();
        assert_eq!(closed.action, "expired");
        store.close().await;
    }

    #[tokio::test]
    async fn a_mapped_account_fits_and_an_unmapped_one_names_where_it_belongs() {
        let store = store_with_projects().await;
        crate::accounts::add(
            store.pool(),
            "Personal",
            crate::accounts::Kind::Mail,
            "me@example.test",
            "Personal mail",
            "",
            Some("owner"),
        )
        .await
        .unwrap();

        let fit = evaluate_account(
            store.pool(),
            "Work",
            crate::accounts::Kind::Mail,
            "me@example.test",
            crate::accounts::Scope::default(),
        )
        .await
        .unwrap();
        assert!(!fit.clear, "{}", fit.reason);
        assert_eq!(fit.signal, Signal::Account);
        assert!(
            fit.reason.contains("me@example.test"),
            "the question names the account: {}",
            fit.reason
        );
        assert_eq!(fit.alternatives, vec!["Personal".to_owned()]);

        let fit = evaluate_account(
            store.pool(),
            "Personal",
            crate::accounts::Kind::Mail,
            "me@example.test",
            crate::accounts::Scope::default(),
        )
        .await
        .unwrap();
        assert!(fit.clear, "{}", fit.reason);

        // The question records the account and its kind, and a switch must name a project that
        // maps it; a project that does not map it is refused rather than moved to.
        let fit = evaluate_account(
            store.pool(),
            "Work",
            crate::accounts::Kind::Mail,
            "me@example.test",
            crate::accounts::Scope::default(),
        )
        .await
        .unwrap();
        let question = open_pending_account(
            store.pool(),
            "Work",
            "change",
            &fit,
            PendingAccount {
                kind: crate::accounts::Kind::Mail,
                account: "me@example.test",
                scope: crate::accounts::Scope::default(),
            },
            300,
        )
        .await
        .unwrap();
        assert_eq!(question.signal, Signal::Account);
        assert_eq!(question.account.as_deref(), Some("me@example.test"));
        assert_eq!(question.account_kind.as_deref(), Some("mail"));
        assert!(
            answer(store.pool(), &question.id, "allow", None, None)
                .await
                .is_err(),
            "an account is mapped by an operator, not remembered as a category"
        );
        assert!(
            answer(store.pool(), &question.id, "switch", None, Some("Work"))
                .await
                .is_err(),
            "a switch must name a project that maps the account"
        );
        let switched = answer(store.pool(), &question.id, "switch", None, Some("Personal"))
            .await
            .unwrap();
        assert_eq!(switched.action, "switch");
        assert_eq!(switched.switched_to.as_deref(), Some("Personal"));
        store.close().await;
    }

    #[tokio::test]
    async fn a_bot_or_task_account_scope_narrows_the_project_mapping() {
        let store = store_with_projects().await;
        for (project, account, label) in [
            ("Work", "work@example.test", "Work mail"),
            ("Personal", "me@example.test", "Personal mail"),
        ] {
            crate::accounts::add(
                store.pool(),
                project,
                crate::accounts::Kind::Mail,
                account,
                label,
                "",
                Some("owner"),
            )
            .await
            .unwrap();
        }
        // No scope rows: the project mapping alone decides, with no bot involved.
        crate::bots::add(store.pool(), "Builder", "", "builder instructions")
            .await
            .unwrap();
        crate::bot_limits::set_projects(store.pool(), "Builder", &["Work"])
            .await
            .unwrap();
        crate::accounts::set_bot_accounts(
            store.pool(),
            "Builder",
            &[(crate::accounts::Kind::Mail, "work@example.test")],
        )
        .await
        .unwrap();
        let scope = crate::accounts::Scope {
            bot: Some("Builder"),
            task: None,
        };
        let clear = evaluate_account(
            store.pool(),
            "Work",
            crate::accounts::Kind::Mail,
            "work@example.test",
            scope,
        )
        .await
        .unwrap();
        assert!(clear.clear, "{}", clear.reason);
        // A mapped account outside the bot's scope parks the same account question.
        crate::accounts::add(
            store.pool(),
            "Work",
            crate::accounts::Kind::Mail,
            "other@example.test",
            "Other work mail",
            "",
            Some("owner"),
        )
        .await
        .unwrap();
        let blocked = evaluate_account(
            store.pool(),
            "Work",
            crate::accounts::Kind::Mail,
            "other@example.test",
            scope,
        )
        .await
        .unwrap();
        assert!(!blocked.clear);
        assert_eq!(blocked.signal, Signal::Account);
        assert!(blocked.reason.contains("Builder"), "{}", blocked.reason);
        assert!(
            crate::accounts::permits(
                store.pool(),
                "Work",
                crate::accounts::Kind::Mail,
                "other@example.test",
                crate::accounts::Scope::default()
            )
            .await
            .unwrap()
                == crate::accounts::Permit::Allowed
        );
        // A task scope narrows the same way and intersects with the bot scope.
        crate::accounts::set_task_accounts(
            store.pool(),
            "task-1",
            &[(crate::accounts::Kind::Mail, "work@example.test")],
        )
        .await
        .unwrap();
        let task_scope = crate::accounts::Scope {
            bot: Some("Builder"),
            task: Some("task-1"),
        };
        let permitted = evaluate_account(
            store.pool(),
            "Work",
            crate::accounts::Kind::Mail,
            "work@example.test",
            task_scope,
        )
        .await
        .unwrap();
        assert!(permitted.clear, "{}", permitted.reason);
        let task_blocks = crate::accounts::permits(
            store.pool(),
            "Work",
            crate::accounts::Kind::Mail,
            "other@example.test",
            crate::accounts::Scope {
                bot: None,
                task: Some("task-2"),
            },
        )
        .await
        .unwrap();
        assert_eq!(task_blocks, crate::accounts::Permit::Allowed);
        crate::accounts::set_task_accounts(
            store.pool(),
            "task-2",
            &[(crate::accounts::Kind::Mail, "work@example.test")],
        )
        .await
        .unwrap();
        assert_eq!(
            crate::accounts::permits(
                store.pool(),
                "Work",
                crate::accounts::Kind::Mail,
                "other@example.test",
                crate::accounts::Scope {
                    bot: None,
                    task: Some("task-2"),
                }
            )
            .await
            .unwrap(),
            crate::accounts::Permit::OutsideTask
        );
        // Clearing restores the project-wide mapping.
        crate::accounts::set_bot_accounts(store.pool(), "Builder", &[])
            .await
            .unwrap();
        assert!(
            crate::accounts::bot_accounts(store.pool(), "Builder")
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            crate::accounts::permits(
                store.pool(),
                "Work",
                crate::accounts::Kind::Mail,
                "other@example.test",
                crate::accounts::Scope {
                    bot: Some("Builder"),
                    task: None,
                }
            )
            .await
            .unwrap(),
            crate::accounts::Permit::Allowed
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_switch_names_an_existing_project_and_records_it() {
        let store = store_with_projects().await;
        let fit = evaluate(store.pool(), "Work", "support").await.unwrap();
        let question = open_pending(store.pool(), "Work", "support", &fit, 300)
            .await
            .unwrap();
        assert!(
            answer(store.pool(), &question.id, "switch", None, Some("Nowhere"))
                .await
                .is_err(),
            "a switch to a project that does not exist is refused"
        );
        let switched = answer(store.pool(), &question.id, "switch", None, Some("Personal"))
            .await
            .unwrap();
        assert_eq!(switched.action, "switch");
        assert_eq!(switched.switched_to.as_deref(), Some("Personal"));
        store.close().await;
    }
}
