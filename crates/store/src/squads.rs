//! Squads: a named set of bots one person owns, and the cap on how many they may have.
//!
//! §7.15 makes squads optional and caps them **per user**, three by default, by an administrator's
//! setting. This module is the row and the cap. What a squad holds — its bots, its board, its
//! workspace — is the next slice; the cap is enforced here because a cap enforced anywhere else
//! would be a cap a second caller could skip.
//!
//! The refusal is a sentence, not a constraint: it names the cap, says how many the person already
//! has, and says where the cap is set. A person who reads "too many" and cannot see three, or
//! cannot find where three came from, has been told nothing.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row as _};

/// The cap a person gets when an administrator has not set one.
pub const DEFAULT_CAP: i64 = 3;

/// The `settings` key an administrator changes the cap under.
pub const CAP_KEY: &str = "squad_cap";

/// The longest name a squad may have, in characters. A name is a label on a row, not a paragraph.
pub const MAX_NAME: usize = 64;

/// One squad.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Squad {
    /// The identifier.
    pub id: String,
    /// The person who owns it.
    pub owner: String,
    /// The name they gave it, unique for them.
    pub name: String,
    /// When it was made, in Unix seconds.
    pub created_at: i64,
}

/// Checks a squad name. An empty name, one a person cannot type back, or one longer than
/// [`MAX_NAME`] is refused with a sentence saying which.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a name the store will not take.
pub fn validate(name: &str) -> Result<()> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AerieError::Invalid("a squad needs a name".to_owned()));
    }
    if name.chars().count() > MAX_NAME {
        return Err(AerieError::Invalid(format!(
            "a squad name is at most {MAX_NAME} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(AerieError::Invalid(
            "a squad name holds a control character".to_owned(),
        ));
    }
    Ok(())
}

/// Reads the cap, or [`DEFAULT_CAP`] when no administrator has set one.
///
/// A value that is not a positive number is the default rather than an error: a cap nobody can
/// parse must not become "no cap", and a person cannot act on a corrupt setting.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the setting cannot be read.
pub async fn cap(pool: &AnyPool) -> Result<i64> {
    Ok(crate::settings::value(pool, CAP_KEY)
        .await?
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|cap| *cap > 0)
        .unwrap_or(DEFAULT_CAP))
}

/// Sets the cap an administrator chose.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a cap below one — a cap of zero would be the lock §7.15
/// forbids, dressed as a setting — and [`AerieError::Storage`] when the write fails.
pub async fn set_cap(pool: &AnyPool, cap: i64) -> Result<()> {
    if cap < 1 {
        return Err(AerieError::Invalid(
            "the squad cap is at least one; a person cannot have squads and no squads".to_owned(),
        ));
    }
    crate::settings::set_value(pool, CAP_KEY, &cap.to_string()).await
}

/// Returns the squads one person owns, in creation order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool, owner: &str) -> Result<Vec<Squad>> {
    let rows = sqlx::query(
        "SELECT id, owner_user_id, name, created_at FROM squads \
         WHERE owner_user_id = $1 ORDER BY created_at, id",
    )
    .bind(owner)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| Squad {
            id: row.get::<String, _>("id"),
            owner: row.get::<String, _>("owner_user_id"),
            name: row.get::<String, _>("name"),
            created_at: row.get::<i64, _>("created_at"),
        })
        .collect())
}

/// Returns every squad, in creation order.
///
/// The installation's squads are per person, and the window shows the installation's own. A squad's
/// owner is kept because the cap is per person; it is not the filter here.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn every(pool: &AnyPool) -> Result<Vec<Squad>> {
    let rows = sqlx::query(
        "SELECT id, owner_user_id, name, created_at FROM squads ORDER BY created_at, id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| Squad {
            id: row.get::<String, _>("id"),
            owner: row.get::<String, _>("owner_user_id"),
            name: row.get::<String, _>("name"),
            created_at: row.get::<i64, _>("created_at"),
        })
        .collect())
}

/// Resolves one squad by identifier or name, or `None` when none matches.
///
/// Names are unique per owner, so a name used by more than one owner is refused as ambiguous rather
/// than picked arbitrarily.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a name matches more than one squad, and
/// [`AerieError::Storage`] when the rows cannot be read.
pub async fn find(pool: &AnyPool, key: &str) -> Result<Option<Squad>> {
    let key = key.trim();
    let rows = sqlx::query(
        "SELECT id, owner_user_id, name, created_at FROM squads \
         WHERE id = $1 OR name = $1 ORDER BY created_at, id LIMIT 2",
    )
    .bind(key)
    .fetch_all(pool)
    .await?;
    if rows.len() > 1 {
        return Err(AerieError::Invalid(format!(
            "more than one squad is named {key:?}; use its identifier"
        )));
    }
    Ok(rows.first().map(|row| Squad {
        id: row.get::<String, _>("id"),
        owner: row.get::<String, _>("owner_user_id"),
        name: row.get::<String, _>("name"),
        created_at: row.get::<i64, _>("created_at"),
    }))
}

/// Returns the installation's first squad, or `None` before a squad exists.
///
/// "First" is creation order, and it is the squad the board route and the window draw when no squad
/// is named. It is also the installation's default squad: the one migration `0120` made for bots
/// that existed before membership, and the one a profile's bots join.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn first(pool: &AnyPool) -> Result<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT id FROM squads ORDER BY created_at, id LIMIT 1")
            .fetch_optional(pool)
            .await?,
    )
}

/// Returns the installation's default squad, creating it when there is none.
///
/// The default squad is the first squad: the one the board route draws when no squad is named, the
/// one migration `0120` gives the bots an existing installation already had, and the one a profile
/// with squads on puts its bots in. It is **not** counted against a person's cap when it is made
/// here — it is the installation's first squad, and a cap of one still has room for one — and it is
/// made once: two callers racing produce one row, because the insert is a statement that writes
/// nothing when a squad already exists.
///
/// `owner` is the installation's owner when one exists. An empty owner is honest for a store opened
/// before the first run: nobody has claimed the squad yet, and the row does not pretend otherwise.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read or written.
pub async fn ensure_default(pool: &AnyPool, owner: &str) -> Result<String> {
    if let Some(squad) = first(pool).await? {
        return Ok(squad);
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO squads (id, owner_user_id, name, created_at) \
         SELECT $1, $2, 'Default', $3 \
         WHERE NOT EXISTS (SELECT 1 FROM squads)",
    )
    .bind(&id)
    .bind(owner.trim())
    .bind(now_unix())
    .execute(pool)
    .await?;
    first(pool)
        .await?
        .ok_or_else(|| AerieError::Storage("the default squad could not be read back".to_owned()))
}

/// Creates one squad for one person, if the cap allows it.
///
/// The count and the insert are one statement, so two writes racing each other cannot both see two
/// squads and both become the fourth.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the person is at the cap, with a sentence naming the
/// cap and where it is set; [`AerieError::Invalid`] for a name the store will not take, including
/// one this person already used; and [`AerieError::Storage`] when the row cannot be written.
pub async fn add(pool: &AnyPool, owner: &str, name: &str) -> Result<String> {
    validate(name)?;
    let name = name.trim();
    let owner = owner.trim();
    if owner.is_empty() {
        return Err(AerieError::Invalid(
            "a squad belongs to a person, and no person was named".to_owned(),
        ));
    }
    let cap = cap(pool).await?;
    // A name this person already used is refused by name and not by the unique index: a storage
    // error would say "UNIQUE constraint failed", which is not a sentence a person can act on.
    let taken: Option<String> =
        sqlx::query_scalar("SELECT id FROM squads WHERE owner_user_id = $1 AND name = $2")
            .bind(owner)
            .bind(name)
            .fetch_optional(pool)
            .await?;
    if taken.is_some() {
        return Err(AerieError::Invalid(format!(
            "you already have a squad called {name:?}"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let inserted: Option<String> = sqlx::query_scalar(
        // `created_at` is strictly greater than every squad already there, so "the first squad" is
        // creation order even when two are made in the same second: the id is a random identifier,
        // and ordering by it would make the installation's first squad a coin toss.
        "INSERT INTO squads (id, owner_user_id, name, created_at) \
         SELECT $1, $2, $3, \
                (SELECT CASE WHEN COALESCE(MAX(created_at), 0) >= $4 THEN MAX(created_at) + 1 \
                             ELSE $4 END FROM squads) \
         WHERE (SELECT COUNT(*) FROM squads WHERE owner_user_id = $2) < $5 \
         RETURNING id",
    )
    .bind(&id)
    .bind(owner)
    .bind(name)
    .bind(now_unix())
    .bind(cap)
    .fetch_optional(pool)
    .await?;
    if inserted.is_some() {
        return Ok(id);
    }
    // The insert wrote nothing: the cap is reached. The count says how many the person has, so the
    // sentence names the number they are over rather than a constraint with no words.
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM squads WHERE owner_user_id = $1")
        .bind(owner)
        .fetch_one(pool)
        .await?;
    Err(AerieError::PolicyDenied(format!(
        "you already have {count} squads, which is the cap; an administrator sets it in the \
         {CAP_KEY} setting in the hub's settings table"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_person_can_have_three_squads_and_the_fourth_is_refused() {
        let store = crate::Store::open_memory().await.unwrap();
        assert_eq!(cap(store.pool()).await.unwrap(), DEFAULT_CAP);
        for name in ["one", "two", "three"] {
            add(store.pool(), "owner", name).await.unwrap();
        }
        let refused = add(store.pool(), "owner", "four").await.unwrap_err();
        let said = refused.message();
        assert!(said.contains('3'), "the sentence names the cap: {said}");
        assert!(
            said.contains(CAP_KEY),
            "the sentence says where it is set: {said}"
        );
        assert_eq!(list(store.pool(), "owner").await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn the_cap_is_per_person() {
        let store = crate::Store::open_memory().await.unwrap();
        for name in ["one", "two", "three"] {
            add(store.pool(), "first", name).await.unwrap();
        }
        add(store.pool(), "second", "one")
            .await
            .expect("another person has their own three");
        assert_eq!(list(store.pool(), "second").await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn raising_the_cap_allows_the_fourth() {
        let store = crate::Store::open_memory().await.unwrap();
        for name in ["one", "two", "three"] {
            add(store.pool(), "owner", name).await.unwrap();
        }
        set_cap(store.pool(), 4).await.unwrap();
        add(store.pool(), "owner", "four")
            .await
            .expect("the fourth is inside the new cap");
        assert_eq!(cap(store.pool()).await.unwrap(), 4);
        assert!(set_cap(store.pool(), 0).await.is_err());
    }

    #[tokio::test]
    async fn the_first_squad_is_the_first_one_made_even_in_the_same_second() {
        let store = crate::Store::open_memory().await.unwrap();
        let one = add(store.pool(), "owner", "one").await.unwrap();
        let two = add(store.pool(), "owner", "two").await.unwrap();
        let three = add(store.pool(), "owner", "three").await.unwrap();
        assert_eq!(
            first(store.pool()).await.unwrap().as_deref(),
            Some(one.as_str())
        );
        assert_eq!(
            every(store.pool())
                .await
                .unwrap()
                .iter()
                .map(|squad| squad.id.clone())
                .collect::<Vec<_>>(),
            vec![one, two, three],
            "creation order is not a random identifier's order"
        );
    }

    #[tokio::test]
    async fn a_squad_with_a_name_this_person_used_is_refused_by_name() {
        let store = crate::Store::open_memory().await.unwrap();
        add(store.pool(), "owner", "alpha").await.unwrap();
        let refused = add(store.pool(), "owner", "alpha").await.unwrap_err();
        assert!(refused.message().contains("already have a squad"));
        assert!(add(store.pool(), "owner", "  ").await.is_err());
        assert!(add(store.pool(), "", "beta").await.is_err());
    }
}
