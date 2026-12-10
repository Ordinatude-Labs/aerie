//! The mail and calendar accounts a project may use.
//!
//! An account is a named mail or calendar account with a kind and a label. An operator maps it to a
//! project, and the mapping is data: it does not bind an API key, widen a scope, or move a request.
//! The project-fit check reads it, so a request that names an account the active project does not
//! map asks a person before it runs.
//!
//! A row holds no secret. `secret_ref` is a reference to a secret another table holds, and this
//! build writes it empty because no caller needs one yet.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// The kind of account: a mail account or a calendar account.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// A mail account.
    Mail,
    /// A calendar account.
    Calendar,
}

impl Kind {
    /// The kind as stored.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mail => "mail",
            Self::Calendar => "calendar",
        }
    }

    /// Parses a stored kind. The set is closed: an unknown word is not an account kind.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "mail" => Some(Self::Mail),
            "calendar" => Some(Self::Calendar),
            _ => None,
        }
    }
}

/// One account a project maps.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Account {
    /// The identifier.
    pub id: String,
    /// The project that maps it.
    pub project: String,
    /// Mail or calendar.
    pub kind: Kind,
    /// The account's name, such as a mail address.
    pub account: String,
    /// A label, so a person can tell two accounts apart.
    pub label: String,
    /// A reference to a secret another table holds, or empty.
    pub secret_ref: String,
    /// When the mapping was written.
    pub created_at: i64,
}

/// Turns one row into an account.
fn account_of_row(row: &sqlx::any::AnyRow) -> Result<Account> {
    let kind: String = row.try_get("kind")?;
    Ok(Account {
        id: row.try_get("id")?,
        project: row.try_get("project")?,
        kind: Kind::parse(&kind)
            .ok_or_else(|| AerieError::Storage(format!("stored account kind {kind:?}")))?,
        account: row.try_get("account")?,
        label: row.try_get("label")?,
        secret_ref: row.try_get("secret_ref")?,
        created_at: row.try_get("created_at")?,
    })
}

/// Checks the account name a mapping carries.
fn clean_name(account: &str) -> Result<String> {
    let account = account.trim();
    if account.is_empty() {
        return Err(AerieError::Invalid(
            "an account needs a name, such as a mail address".to_owned(),
        ));
    }
    if account.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(AerieError::Invalid(format!(
            "the account name {account:?} holds whitespace or a control character; a header \
             carries it, so use one word"
        )));
    }
    Ok(account.to_owned())
}

/// Maps one account to a project.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an unknown kind, a blank or unusable account name, or a
/// mapping the project already holds, and [`AerieError::NotFound`] when the project is not there.
pub async fn add(
    pool: &AnyPool,
    project: &str,
    kind: Kind,
    account: &str,
    label: &str,
    secret_ref: &str,
    by: Option<&str>,
) -> Result<Account> {
    let project = crate::projects::get(pool, project).await?.name;
    let account = clean_name(account)?;
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO project_accounts (id, project, kind, account, label, secret_ref, created_by, \
         created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(&id)
    .bind(&project)
    .bind(kind.as_str())
    .bind(&account)
    .bind(label.trim())
    .bind(secret_ref.trim())
    .bind(by)
    .bind(now_unix())
    .execute(pool)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(ref db) if db.is_unique_violation() => AerieError::Invalid(format!(
            "{project} already maps the {} account {account}",
            kind.as_str()
        )),
        other => AerieError::Storage(format!("project account: {other}")),
    })?;
    get(pool, &project, kind, &account)
        .await?
        .ok_or_else(|| AerieError::Storage("the project account was not written".to_owned()))
}

/// Returns one mapping, or `None`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn get(
    pool: &AnyPool,
    project: &str,
    kind: Kind,
    account: &str,
) -> Result<Option<Account>> {
    let row = sqlx::query(
        "SELECT id, project, kind, account, label, secret_ref, created_at FROM project_accounts \
         WHERE project = $1 AND kind = $2 AND account = $3",
    )
    .bind(project)
    .bind(kind.as_str())
    .bind(account.trim())
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(account_of_row).transpose()
}

/// Returns the mappings, by project, kind, and name, optionally for one project.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool, project: Option<&str>) -> Result<Vec<Account>> {
    let rows = match project {
        Some(project) => {
            sqlx::query(
                "SELECT id, project, kind, account, label, secret_ref, created_at \
                 FROM project_accounts WHERE project = $1 ORDER BY kind, account",
            )
            .bind(project)
            .fetch_all(pool)
            .await?
        }
        None => {
            sqlx::query(
                "SELECT id, project, kind, account, label, secret_ref, created_at \
                 FROM project_accounts ORDER BY project, kind, account",
            )
            .fetch_all(pool)
            .await?
        }
    };
    rows.iter().map(account_of_row).collect()
}

/// Returns the projects that map one account, in name order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn projects_mapping(pool: &AnyPool, kind: Kind, account: &str) -> Result<Vec<String>> {
    let rows = sqlx::query(
        "SELECT project FROM project_accounts WHERE kind = $1 AND account = $2 \
         ORDER BY project",
    )
    .bind(kind.as_str())
    .bind(account.trim())
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(|row| row.get("project")).collect())
}

/// Removes one mapping. Returns whether a row went.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the project is not there, and [`AerieError::Storage`] when
/// the row cannot be deleted.
pub async fn remove(pool: &AnyPool, project: &str, kind: Kind, account: &str) -> Result<bool> {
    let project = crate::projects::get(pool, project).await?.name;
    let result = sqlx::query(
        "DELETE FROM project_accounts WHERE project = $1 AND kind = $2 AND account = $3",
    )
    .bind(&project)
    .bind(kind.as_str())
    .bind(account.trim())
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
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
        store
    }

    #[tokio::test]
    async fn a_mapping_is_stored_listed_and_removed() {
        let store = store_with_projects().await;
        let account = add(
            store.pool(),
            "Work",
            Kind::Mail,
            "work@example.test",
            "Work mail",
            "",
            Some("owner"),
        )
        .await
        .unwrap();
        assert_eq!(account.project, "Work");
        assert_eq!(account.kind, Kind::Mail);
        assert_eq!(account.label, "Work mail");
        assert!(account.secret_ref.is_empty(), "no secret is stored");
        assert_eq!(
            projects_mapping(store.pool(), Kind::Mail, "work@example.test")
                .await
                .unwrap(),
            vec!["Work".to_owned()]
        );
        assert_eq!(list(store.pool(), Some("Work")).await.unwrap().len(), 1);
        assert!(
            list(store.pool(), Some("Personal"))
                .await
                .unwrap()
                .is_empty()
        );

        // The same name in another kind is another account, and the same kind and name in a
        // project that already maps it is refused.
        add(
            store.pool(),
            "Work",
            Kind::Calendar,
            "work@example.test",
            "",
            "",
            None,
        )
        .await
        .unwrap();
        assert!(
            add(
                store.pool(),
                "Work",
                Kind::Mail,
                "work@example.test",
                "",
                "",
                None
            )
            .await
            .is_err()
        );
        assert!(
            add(store.pool(), "Work", Kind::Mail, "two words", "", "", None)
                .await
                .is_err()
        );

        assert!(
            remove(store.pool(), "Work", Kind::Mail, "work@example.test")
                .await
                .unwrap()
        );
        assert!(
            !remove(store.pool(), "Work", Kind::Mail, "work@example.test")
                .await
                .unwrap()
        );
        assert_eq!(list(store.pool(), None).await.unwrap().len(), 1);
        store.close().await;
    }

    #[tokio::test]
    async fn an_unknown_kind_is_not_an_account() {
        assert_eq!(Kind::parse("mail"), Some(Kind::Mail));
        assert_eq!(Kind::parse(" Calendar "), Some(Kind::Calendar));
        assert_eq!(Kind::parse("chat"), None);
        assert_eq!(Kind::parse(""), None);
    }
}
