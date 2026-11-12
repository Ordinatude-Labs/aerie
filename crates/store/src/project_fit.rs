//! Does this work belong in this project?
//!
//! The signal is local and explicit: a project declares the categories of work it accepts, and a
//! request names its category. That is not a classifier and does not pretend to be one — it is the
//! one signal a person wrote down, so a mismatch has a sentence a person can act on rather than a
//! score. A project that declares nothing accepts everything, because no claim is not a claim.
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

/// The verdict on one category in one project.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fit {
    /// True when the work fits, or a person said it does.
    pub clear: bool,
    /// Why, in one sentence.
    pub reason: String,
    /// Other projects that declare this category, for a switch a person may want.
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
}

fn row_to_decision(row: &sqlx::any::AnyRow) -> Decision {
    Decision {
        id: row.get("id"),
        project: row.get("project"),
        category: row.get("category"),
        verdict: row.get("verdict"),
        action: row.get("action"),
        reason: row.get("reason"),
        decided_by: row.get("decided_by"),
        decided_at: row.get("decided_at"),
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
            reason: format!("{} declares {category}", row.name),
            alternatives,
            preference: None,
        });
    }
    match preference {
        Some(Preference::Allow) => Ok(Fit {
            clear: true,
            reason: format!("a person allowed {category} in {}", row.name),
            alternatives,
            preference,
        }),
        Some(Preference::Deny) => Ok(Fit {
            clear: false,
            reason: format!("a person denied {category} in {}", row.name),
            alternatives,
            preference,
        }),
        None => Ok(Fit {
            clear: false,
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
}
