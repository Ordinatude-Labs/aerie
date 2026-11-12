//! Projects: the identifier work is attributed to.
//!
//! A project is a name, a repository, and a budget. An API key can be bound to one and
//! a request can name one, so an audit row says which client's work an action was. The
//! budget is counted per UTC day and refuses a call that would go over it; the criteria
//! that a project is held to live in [`crate::criteria`], keyed by the same name.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// One project.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Project {
    /// The identifier.
    pub id: String,
    /// The unique name.
    pub name: String,
    /// Where the work lives, when the project names a repository.
    pub repository: Option<String>,
    /// The calls the project may make in one UTC day, when it has a cap.
    pub daily_call_budget: Option<i64>,
    /// The tokens the project may spend in one UTC day, when it has a cap.
    pub daily_token_budget: Option<i64>,
    /// The task categories the project declares. Empty means it declares nothing, which accepts
    /// any category rather than claiming one.
    pub categories: Vec<String>,
}

/// What one project has spent today.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Spend {
    /// The calls made.
    pub calls: i64,
    /// The tokens spent.
    pub tokens: i64,
}

/// Adds one project.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty or already used name.
pub async fn create(pool: &AnyPool, name: &str) -> Result<Project> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AerieError::Invalid("a project needs a name".to_owned()));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(AerieError::Invalid(format!(
            "the project name {name} holds a character that a header cannot carry; use \
             letters, digits, - and _"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO projects (id, name, created_at) VALUES ($1, $2, $3)")
        .bind(&id)
        .bind(name)
        .bind(now_unix())
        .execute(pool)
        .await
        .map_err(|e| match e {
            sqlx::Error::Database(ref db) if db.is_unique_violation() => {
                AerieError::Invalid(format!("a project named {name} already exists"))
            }
            other => AerieError::Storage(format!("project: {other}")),
        })?;
    Ok(Project {
        id,
        name: name.to_owned(),
        repository: None,
        daily_call_budget: None,
        daily_token_budget: None,
        categories: Vec::new(),
    })
}

/// Returns one project by name.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no project has that name.
pub async fn get(pool: &AnyPool, name: &str) -> Result<Project> {
    let row = sqlx::query(SELECT)
        .bind(name)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("project {name}")))?;
    project_of_row(&row)
}

/// The columns every read of a project shares.
const SELECT: &str = "SELECT id, name, repository, daily_call_budget, daily_token_budget, \
                      categories_json FROM projects WHERE name =$1";

/// Turns one row into a project.
fn project_of_row(row: &sqlx::any::AnyRow) -> Result<Project> {
    let categories: String = row.try_get("categories_json")?;
    Ok(Project {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        repository: row.try_get("repository")?,
        daily_call_budget: row.try_get("daily_call_budget")?,
        daily_token_budget: row.try_get("daily_token_budget")?,
        categories: serde_json::from_str(&categories).unwrap_or_default(),
    })
}

/// Returns every project, in name order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &AnyPool) -> Result<Vec<Project>> {
    let rows = sqlx::query(
        "SELECT id, name, repository, daily_call_budget, daily_token_budget, categories_json \
         FROM projects ORDER BY name",
    )
    .fetch_all(pool)
    .await?;
    rows.iter().map(project_of_row).collect()
}

/// Sets what a project names and what it may spend in a day.
///
/// A `None` clears the field, so this is the one call that both sets and clears. A
/// budget of zero is refused: a project that may make no call cannot be told apart
/// from one that is switched off, and the owner who wants that removes the project.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a repository that is not an `http(s)` URL or a
/// budget that is not positive, and [`AerieError::NotFound`] for an unknown project.
pub async fn set_scope(
    pool: &AnyPool,
    name: &str,
    repository: Option<&str>,
    daily_call_budget: Option<i64>,
    daily_token_budget: Option<i64>,
) -> Result<Project> {
    let repository = match repository {
        Some(url) => {
            let url = url.trim();
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                return Err(AerieError::Invalid(format!(
                    "the repository {url} is not an http or https URL"
                )));
            }
            if url.contains(['\n', '\r', ' ']) {
                return Err(AerieError::Invalid(
                    "a repository URL holds no space or newline".to_owned(),
                ));
            }
            Some(url.to_owned())
        }
        None => None,
    };
    for (label, value) in [("calls", daily_call_budget), ("tokens", daily_token_budget)] {
        if let Some(value) = value
            && value <= 0
        {
            return Err(AerieError::Invalid(format!(
                "a daily {label} budget of {value} allows nothing; leave it out instead"
            )));
        }
    }
    let project = get(pool, name).await?;
    sqlx::query(
        "UPDATE projects SET repository = $1, daily_call_budget = $2, daily_token_budget = $3 \
         WHERE id = $4",
    )
    .bind(&repository)
    .bind(daily_call_budget)
    .bind(daily_token_budget)
    .bind(&project.id)
    .execute(pool)
    .await?;
    get(pool, name).await
}

/// Sets the categories a project declares.
///
/// An empty list clears the claim, which makes the project accept any category. A category is a
/// lowercase word made of letters, digits, `-` and `_`, so it can be a header value and a key in a
/// JSON document without a second spelling.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty word, a word with a character outside the grammar,
/// or more than twenty categories, and [`AerieError::NotFound`] when the project is not there.
pub async fn set_categories(pool: &AnyPool, name: &str, categories: &[String]) -> Result<Project> {
    if categories.len() > 20 {
        return Err(AerieError::Invalid(
            "a project declares at most twenty categories".to_owned(),
        ));
    }
    let mut cleaned = Vec::with_capacity(categories.len());
    for category in categories {
        let category = category.trim().to_ascii_lowercase();
        if category.is_empty()
            || !category
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(AerieError::Invalid(format!(
                "the category {category:?} is not one; use letters, digits, - and _"
            )));
        }
        if !cleaned.contains(&category) {
            cleaned.push(category);
        }
    }
    let project = get(pool, name).await?;
    let json = serde_json::to_string(&cleaned)
        .map_err(|e| AerieError::Storage(format!("the categories: {e}")))?;
    sqlx::query("UPDATE projects SET categories_json = $1 WHERE id = $2")
        .bind(json)
        .bind(&project.id)
        .execute(pool)
        .await?;
    get(pool, name).await
}

/// Returns what a project has spent in one UTC day, given as `YYYY-MM-DD`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn spend_on(pool: &AnyPool, project_id: &str, day: &str) -> Result<Spend> {
    let row: Option<(i64, i64)> = sqlx::query_as(
        "SELECT calls, tokens FROM project_usage WHERE project_id = $1 AND day = $2",
    )
    .bind(project_id)
    .bind(day)
    .fetch_optional(pool)
    .await?;
    Ok(match row {
        Some((calls, tokens)) => Spend { calls, tokens },
        None => Spend::default(),
    })
}

/// Adds one request to a project's spend for a day.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn record_spend(
    pool: &AnyPool,
    project_id: &str,
    day: &str,
    calls: i64,
    tokens: i64,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO project_usage (project_id, day, calls, tokens) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (project_id, day) DO UPDATE SET \
         calls = project_usage.calls + excluded.calls, \
         tokens = project_usage.tokens + excluded.tokens",
    )
    .bind(project_id)
    .bind(day)
    .bind(calls)
    .bind(tokens)
    .execute(pool)
    .await?;
    Ok(())
}

/// Refuses a call that would go over a project's day.
///
/// The check is on the spend so far, so the call that crosses the line is allowed and
/// the next one is not. A caller that has already spent its budget is told the numbers,
/// because the answer to "who do I ask" is the owner and not a retry.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when a cap is reached, and
/// [`AerieError::Storage`] when the spend cannot be read.
pub async fn check_budget(pool: &AnyPool, project: &Project, day: &str) -> Result<()> {
    if project.daily_call_budget.is_none() && project.daily_token_budget.is_none() {
        return Ok(());
    }
    let spend = spend_on(pool, &project.id, day).await?;
    if let Some(budget) = project.daily_call_budget
        && spend.calls >= budget
    {
        return Err(AerieError::PolicyDenied(format!(
            "the project {} has made its {} calls for {day}",
            project.name, budget
        )));
    }
    if let Some(budget) = project.daily_token_budget
        && spend.tokens >= budget
    {
        return Err(AerieError::PolicyDenied(format!(
            "the project {} has spent its {} tokens for {day}",
            project.name, budget
        )));
    }
    Ok(())
}

/// Binds a key to a project, or clears the binding.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] for an unknown key or project.
pub async fn bind_key(pool: &AnyPool, key_id: &str, project: Option<&str>) -> Result<()> {
    let project_id = match project {
        Some(name) => Some(get(pool, name).await?.id),
        None => None,
    };
    let result = sqlx::query("UPDATE api_keys SET project_id = $1 WHERE id = $2")
        .bind(project_id)
        .bind(key_id)
        .execute(pool)
        .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("api key {key_id}")));
    }
    Ok(())
}

/// Returns the project name a key is bound to, when one is.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn project_of_key(pool: &AnyPool, key_id: &str) -> Result<Option<String>> {
    let name: Option<Option<String>> = sqlx::query_scalar(
        "SELECT projects.name FROM api_keys LEFT JOIN projects ON projects.id = api_keys.project_id \
         WHERE api_keys.id = $1",
    )
    .bind(key_id)
    .fetch_optional(pool)
    .await?;
    Ok(name.flatten())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn store() -> Store {
        let store = Store::open_memory().await.unwrap();
        crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        store
    }

    #[tokio::test]
    async fn a_project_is_created_once_and_read_back() {
        let store = store().await;
        let created = create(store.pool(), "acme").await.unwrap();
        assert_eq!(get(store.pool(), "acme").await.unwrap(), created);
        assert_eq!(list(store.pool()).await.unwrap(), vec![created]);
        let error = create(store.pool(), "acme").await.unwrap_err();
        assert!(error.to_string().contains("already exists"), "{error}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_name_a_header_cannot_carry_is_refused() {
        let store = store().await;
        let error = create(store.pool(), "acme corp").await.unwrap_err();
        assert!(error.to_string().contains("header"), "{error}");
        assert!(create(store.pool(), "  ").await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn a_project_names_a_repository_and_a_budget() {
        let store = store().await;
        let project = create(store.pool(), "acme").await.unwrap();
        assert_eq!(project.repository, None);
        let scoped = set_scope(
            store.pool(),
            "acme",
            Some("https://example.test/acme/repo"),
            Some(40),
            Some(200_000),
        )
        .await
        .unwrap();
        assert_eq!(
            scoped.repository.as_deref(),
            Some("https://example.test/acme/repo")
        );
        assert_eq!(scoped.daily_call_budget, Some(40));
        assert_eq!(scoped.daily_token_budget, Some(200_000));
        assert_eq!(get(store.pool(), "acme").await.unwrap(), scoped);
        // A field left out is cleared, which is how a cap is removed.
        let cleared = set_scope(store.pool(), "acme", None, None, None)
            .await
            .unwrap();
        assert_eq!(cleared.repository, None);
        assert_eq!(cleared.daily_call_budget, None);
        store.close().await;
    }

    #[tokio::test]
    async fn a_repository_that_is_not_a_url_and_a_budget_of_nothing_are_refused() {
        let store = store().await;
        create(store.pool(), "acme").await.unwrap();
        let error = set_scope(store.pool(), "acme", Some("file:///etc/passwd"), None, None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("http"), "{error}");
        let error = set_scope(store.pool(), "acme", Some("https://a.test/b c"), None, None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("space"), "{error}");
        let error = set_scope(store.pool(), "acme", None, Some(0), None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("allows nothing"), "{error}");
        assert!(
            set_scope(store.pool(), "nope", None, Some(1), None)
                .await
                .is_err()
        );
        store.close().await;
    }

    /// The same accumulation on a real server.
    ///
    /// It is one test rather than a suite-wide switch because the tests share one
    /// database here: `scripts/postgres-check.sh` creates it, runs this, and drops
    /// it. `ON CONFLICT … DO UPDATE SET calls = calls + excluded.calls` is
    /// ambiguous on PostgreSQL, which is how the defect that this covers was
    /// found.
    #[tokio::test]
    async fn a_project_spend_accumulates_on_postgres() {
        let Ok(url) = std::env::var("AERIE_PG_TEST") else {
            return;
        };
        let store = Store::open_url(&url, 5).await.unwrap();
        let owner = format!("owner-{}", uuid::Uuid::new_v4());
        // The server is shared with the other `_on_postgres` tests, and bootstrap creates the one
        // default workspace, so a second call cannot succeed — the other test may have won the
        // race. A project needs no actor, so a refusal here changes nothing this test asserts.
        if let Err(error) =
            crate::bootstrap_owner(store.pool(), &owner, "a long password 1", "Home").await
        {
            assert!(
                error.to_string().contains("workspace") || error.to_string().contains("owner"),
                "bootstrap failed for a reason that is not the shared database: {error}"
            );
        }
        let name = format!("acme-{}", &uuid::Uuid::new_v4().to_string()[..8]);
        let project = create(store.pool(), &name).await.unwrap();
        let day = "2026-10-30";
        record_spend(store.pool(), &project.id, day, 1, 60)
            .await
            .unwrap();
        record_spend(store.pool(), &project.id, day, 1, 40)
            .await
            .unwrap();
        assert_eq!(
            spend_on(store.pool(), &project.id, day).await.unwrap(),
            Spend {
                calls: 2,
                tokens: 100
            },
            "the second call adds to the first on either server"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_cap_refuses_the_call_after_the_one_that_crossed_it() {
        let store = store().await;
        let project = set_scope(
            store.pool(),
            &create(store.pool(), "acme").await.unwrap().name,
            None,
            Some(2),
            Some(100),
        )
        .await
        .unwrap();
        let day = "2026-10-29";
        check_budget(store.pool(), &project, day).await.unwrap();
        record_spend(store.pool(), &project.id, day, 1, 60)
            .await
            .unwrap();
        assert_eq!(
            spend_on(store.pool(), &project.id, day).await.unwrap(),
            Spend {
                calls: 1,
                tokens: 60
            }
        );
        check_budget(store.pool(), &project, day).await.unwrap();
        // The call that crosses the line is allowed; the next one is not.
        record_spend(store.pool(), &project.id, day, 1, 60)
            .await
            .unwrap();
        let error = check_budget(store.pool(), &project, day).await.unwrap_err();
        assert!(error.to_string().contains("2 calls"), "{error}");
        // A new day starts at nothing.
        check_budget(store.pool(), &project, "2026-10-30")
            .await
            .unwrap();
        // The token cap applies on its own.
        let tokens_only = set_scope(store.pool(), "acme", None, None, Some(100))
            .await
            .unwrap();
        let error = check_budget(store.pool(), &tokens_only, day)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("tokens"), "{error}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_key_is_bound_to_one_project_and_can_be_unbound() {
        let store = store().await;
        let owner = crate::current_owner(store.pool()).await.unwrap();
        let key = crate::api_keys::issue(store.pool(), &owner.user_id.to_string(), "label")
            .await
            .unwrap();
        create(store.pool(), "acme").await.unwrap();

        assert_eq!(project_of_key(store.pool(), &key.id).await.unwrap(), None);
        bind_key(store.pool(), &key.id, Some("acme")).await.unwrap();
        assert_eq!(
            project_of_key(store.pool(), &key.id).await.unwrap(),
            Some("acme".to_owned())
        );
        bind_key(store.pool(), &key.id, None).await.unwrap();
        assert_eq!(project_of_key(store.pool(), &key.id).await.unwrap(), None);
        // An unknown project is refused and leaves the binding alone.
        bind_key(store.pool(), &key.id, Some("acme")).await.unwrap();
        assert!(bind_key(store.pool(), &key.id, Some("nope")).await.is_err());
        assert_eq!(
            project_of_key(store.pool(), &key.id).await.unwrap(),
            Some("acme".to_owned())
        );
        store.close().await;
    }
}
