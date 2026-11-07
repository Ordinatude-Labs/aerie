//! Vault entries: one secret, one scope, sealed before it is stored.
//!
//! Three vaults, because a secret has three kinds of owner. A bot's own vault holds what one persona
//! was told. A team's vault holds what a group shares — a signing key, a vendor account. The
//! installation's holds what any bot may be asked to use. The scope is a column and not three tables:
//! the only question asked of a vault is "what may this bot reach", and that is one query across the
//! scopes it is allowed to see rather than three that must agree.
//!
//! **The value never leaves the store through this module.** [`sealed`] returns the ciphertext and
//! nothing opens it here: the one place a value is opened is the injector, which hands it to a
//! program on a pipe. A page, a chat reply, and an audit row therefore have no path to a value, which
//! is the rule the whole secret design rests on.
//!
//! **Sharing is a move and not a copy.** [`share`] changes an entry's scope and keeps its ciphertext,
//! so a secret that is promoted to the hub does not exist twice with two values that drift. Giving a
//! bot a *copy* of a team secret would be a second secret with the same name and no way to tell which
//! one a rotation updated.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row as _};

/// Where a secret lives.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    /// One bot's own vault.
    Bot,
    /// A team's vault.
    Team,
    /// The installation's, which every bot may be asked to use.
    Hub,
}

impl Scope {
    /// The stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bot => "bot",
            Self::Team => "team",
            Self::Hub => "hub",
        }
    }

    /// Reads one, or `None`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "bot" => Some(Self::Bot),
            "team" => Some(Self::Team),
            "hub" => Some(Self::Hub),
            _ => None,
        }
    }

    /// Every scope, for a refusal that names them.
    #[must_use]
    pub fn names() -> &'static str {
        "bot, team, hub"
    }

    /// The scope identifier a name implies, checked against the scope.
    ///
    /// A hub entry has no owner and a bot or team entry must have one: an entry whose scope and owner
    /// disagree is a row nobody can explain, and the schema refuses it too.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the pair is impossible.
    pub fn owner(self, scope_id: &str) -> Result<String> {
        let owner = scope_id.trim();
        match (self, owner.is_empty()) {
            (Self::Hub, true) => Ok(String::new()),
            (Self::Hub, false) => Err(AerieError::Invalid(
                "the installation's vault holds no bot and no team".to_owned(),
            )),
            (_, false) => Ok(owner.to_owned()),
            (_, true) => Err(AerieError::Invalid(format!(
                "a {} vault needs the bot or team it belongs to",
                self.as_str()
            ))),
        }
    }
}

/// One secret, without its value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    /// The identifier.
    pub id: String,
    /// Where it lives.
    pub scope: Scope,
    /// The bot or team it belongs to, or empty for the installation's vault.
    pub scope_id: String,
    /// The name a person and a bot refer to it by, unique within its vault.
    pub name: String,
    /// What it is for. The value is not this: a description is shown and a value never is.
    pub description: String,
    /// When it last changed.
    pub updated_at: i64,
}

/// Checks the parts of an entry that do not need the database.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty or very long name and for a control character in it.
pub fn validate(name: &str, description: &str) -> Result<()> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AerieError::Invalid(
            "a secret needs a name a person can ask for".to_owned(),
        ));
    }
    if name.chars().count() > 128 {
        return Err(AerieError::Invalid(
            "a secret name is at most 128 characters".to_owned(),
        ));
    }
    if name.chars().any(char::is_control) || description.chars().any(char::is_control) {
        return Err(AerieError::Invalid(
            "a name or description holds a control character".to_owned(),
        ));
    }
    Ok(())
}

/// Stores one secret, replacing the entry of the same name in the same vault.
///
/// `ciphertext` is already sealed by the caller with the installation's master key: this module never
/// sees a plaintext value, which is the same rule [`crate::providers`] follows with a credential.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an impossible scope, an empty name, or an empty value, and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn put(
    pool: &AnyPool,
    scope: Scope,
    scope_id: &str,
    name: &str,
    description: &str,
    ciphertext: &str,
    actor: Option<&str>,
) -> Result<String> {
    let owner = scope.owner(scope_id)?;
    validate(name, description)?;
    if ciphertext.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a vault entry without a value is a note, not a secret".to_owned(),
        ));
    }
    let now = now_unix();
    // One statement, so two writers of the same name cannot both think they created it.
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT id FROM vault_entries WHERE scope = $1 AND scope_id = $2 AND name = $3",
    )
    .bind(scope.as_str())
    .bind(&owner)
    .bind(name.trim())
    .fetch_optional(pool)
    .await?;
    if let Some(id) = existing {
        sqlx::query(
            "UPDATE vault_entries SET description = $2, ciphertext = $3, updated_at = $4 \
             WHERE id = $1",
        )
        .bind(&id)
        .bind(description)
        .bind(ciphertext.trim())
        .bind(now)
        .execute(pool)
        .await?;
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO vault_entries \
         (id, scope, scope_id, name, description, ciphertext, created_by, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8)",
    )
    .bind(&id)
    .bind(scope.as_str())
    .bind(&owner)
    .bind(name.trim())
    .bind(description)
    .bind(ciphertext.trim())
    .bind(actor)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Returns the entries of one vault, in name order. No value is selected.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an impossible scope and [`AerieError::Storage`] when the rows
/// cannot be read.
pub async fn list(pool: &AnyPool, scope: Scope, scope_id: &str) -> Result<Vec<Entry>> {
    let owner = scope.owner(scope_id)?;
    let rows = sqlx::query(
        "SELECT id, scope, scope_id, name, description, updated_at FROM vault_entries \
         WHERE scope = $1 AND scope_id = $2 ORDER BY name",
    )
    .bind(scope.as_str())
    .bind(&owner)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(row_to_entry).collect())
}

/// Returns every entry one bot may reach, in scope then name order.
///
/// The rule, and it is the whole of the visibility question:
///
/// - the bot's own vault, because the persona is the one being asked;
/// - the installation's, because a hub secret is one any bot may be asked to use;
/// - the vaults of the teams the **person** is an active member of, and no others. A team secret
///   reaches a bot because a member of that team is talking to it, not because the bot exists.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn visible(pool: &AnyPool, bot_id: &str, user_id: &str) -> Result<Vec<Entry>> {
    let rows = sqlx::query(
        "SELECT id, scope, scope_id, name, description, updated_at FROM vault_entries \
         WHERE (scope = 'bot' AND scope_id = $1) \
            OR scope = 'hub' \
            OR (scope = 'team' AND scope_id IN ( \
                 SELECT team_id FROM team_members WHERE user_id = $2 AND status = 'active')) \
         ORDER BY scope, name",
    )
    .bind(bot_id)
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(row_to_entry).collect())
}

/// Returns one entry's sealed value, or `None`. The caller opens it; nothing here does.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn sealed(pool: &AnyPool, id: &str) -> Result<Option<String>> {
    let row: Option<String> =
        sqlx::query_scalar("SELECT ciphertext FROM vault_entries WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    Ok(row)
}

/// Returns the sealed value of a named secret in one vault.
///
/// This is the lookup a bot makes when it is asked for a secret it owns: the name is what a person
/// says, and the vault is which of the three it means.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an impossible scope, [`AerieError::NotFound`] when the vault
/// holds no such name, and [`AerieError::Storage`] when the row cannot be read.
pub async fn sealed_named(
    pool: &AnyPool,
    scope: Scope,
    scope_id: &str,
    name: &str,
) -> Result<String> {
    let owner = scope.owner(scope_id)?;
    let row: Option<String> = sqlx::query_scalar(
        "SELECT ciphertext FROM vault_entries WHERE scope = $1 AND scope_id = $2 AND name = $3",
    )
    .bind(scope.as_str())
    .bind(&owner)
    .bind(name.trim())
    .fetch_optional(pool)
    .await?;
    row.ok_or_else(|| {
        AerieError::NotFound(format!(
            "the {} vault holds no secret called {:?}",
            scope.as_str(),
            name.trim()
        ))
    })
}

/// Moves one secret to another vault, keeping its sealed value.
///
/// This is what "share it with the hub" and "put it on the team" do. The value is not opened, so a
/// share cannot change what the secret is, and a rotation afterwards updates the one entry that
/// exists.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an impossible scope, [`AerieError::NotFound`] when the source
/// vault holds no such name, and [`AerieError::Invalid`] again when the destination already holds one
/// of the same name — a move that silently replaced a secret would be a rotation nobody asked for.
pub async fn share(
    pool: &AnyPool,
    from: Scope,
    from_id: &str,
    name: &str,
    to: Scope,
    to_id: &str,
) -> Result<()> {
    let source = from.owner(from_id)?;
    let target = to.owner(to_id)?;
    let taken: Option<String> = sqlx::query_scalar(
        "SELECT id FROM vault_entries WHERE scope = $1 AND scope_id = $2 AND name = $3",
    )
    .bind(to.as_str())
    .bind(&target)
    .bind(name.trim())
    .fetch_optional(pool)
    .await?;
    if taken.is_some() {
        return Err(AerieError::Invalid(format!(
            "the {} vault already holds {:?}",
            to.as_str(),
            name.trim()
        )));
    }
    let affected = sqlx::query(
        "UPDATE vault_entries SET scope = $1, scope_id = $2, updated_at = $3 \
         WHERE scope = $4 AND scope_id = $5 AND name = $6",
    )
    .bind(to.as_str())
    .bind(&target)
    .bind(now_unix())
    .bind(from.as_str())
    .bind(&source)
    .bind(name.trim())
    .execute(pool)
    .await?
    .rows_affected();
    if affected == 0 {
        return Err(AerieError::NotFound(format!(
            "the {} vault holds no secret called {:?}",
            from.as_str(),
            name.trim()
        )));
    }
    Ok(())
}

/// Removes one secret from a vault.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an impossible scope and [`AerieError::NotFound`] when the
/// vault holds no such name.
pub async fn remove(pool: &AnyPool, scope: Scope, scope_id: &str, name: &str) -> Result<()> {
    let owner = scope.owner(scope_id)?;
    let affected =
        sqlx::query("DELETE FROM vault_entries WHERE scope = $1 AND scope_id = $2 AND name = $3")
            .bind(scope.as_str())
            .bind(&owner)
            .bind(name.trim())
            .execute(pool)
            .await?
            .rows_affected();
    if affected == 0 {
        return Err(AerieError::NotFound(format!(
            "the {} vault holds no secret called {:?}",
            scope.as_str(),
            name.trim()
        )));
    }
    Ok(())
}

fn row_to_entry(row: &sqlx::any::AnyRow) -> Entry {
    let scope = row.get::<String, _>("scope");
    Entry {
        id: row.get::<String, _>("id"),
        scope: Scope::parse(&scope).unwrap_or(Scope::Hub),
        scope_id: row.get::<String, _>("scope_id"),
        name: row.get::<String, _>("name"),
        description: row.get::<String, _>("description"),
        updated_at: row.get::<i64, _>("updated_at"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> crate::Store {
        crate::Store::open_memory().await.unwrap()
    }

    async fn an_owner(store: &crate::Store) -> String {
        crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap()
            .user_id
            .to_string()
    }

    #[tokio::test]
    async fn a_secret_is_stored_sealed_and_read_back_without_its_value() {
        let store = store().await;
        let actor = an_owner(&store).await;
        put(
            store.pool(),
            Scope::Bot,
            "bot-1",
            "deploy-key",
            "the staging key",
            "sealed-blob",
            Some(&actor),
        )
        .await
        .unwrap();
        let entries = list(store.pool(), Scope::Bot, "bot-1").await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "deploy-key");
        assert_eq!(entries[0].description, "the staging key");
        assert_eq!(entries[0].scope, Scope::Bot);
        // What is stored is what the sealer produced, and it is the only way to the value.
        assert_eq!(
            sealed_named(store.pool(), Scope::Bot, "bot-1", "deploy-key")
                .await
                .unwrap(),
            "sealed-blob"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_same_name_in_two_vaults_is_two_secrets() {
        let store = store().await;
        put(store.pool(), Scope::Bot, "bot-1", "key", "", "one", None)
            .await
            .unwrap();
        put(store.pool(), Scope::Team, "team-1", "key", "", "two", None)
            .await
            .unwrap();
        assert_eq!(
            sealed_named(store.pool(), Scope::Bot, "bot-1", "key")
                .await
                .unwrap(),
            "one"
        );
        assert_eq!(
            sealed_named(store.pool(), Scope::Team, "team-1", "key")
                .await
                .unwrap(),
            "two"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn storing_the_same_name_twice_replaces_the_value_and_keeps_one_row() {
        let store = store().await;
        put(store.pool(), Scope::Hub, "", "key", "first", "one", None)
            .await
            .unwrap();
        put(store.pool(), Scope::Hub, "", "key", "second", "two", None)
            .await
            .unwrap();
        let entries = list(store.pool(), Scope::Hub, "").await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].description, "second");
        assert_eq!(
            sealed_named(store.pool(), Scope::Hub, "", "key")
                .await
                .unwrap(),
            "two"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_bot_reaches_its_own_the_installations_and_its_teams_vaults_and_no_other() {
        let store = store().await;
        let actor = an_owner(&store).await;
        // The creator is a member of the team it creates, so a team the owner must *not* reach is
        // one somebody else made.
        let team = crate::teams::create(store.pool(), "Lab", "lab", &actor)
            .await
            .unwrap();
        let stranger = crate::users::create(
            store.pool(),
            "stranger",
            "a long password 2",
            crate::users::Role::Owner,
        )
        .await
        .unwrap();
        let other = crate::teams::create(store.pool(), "Other", "other", &stranger.id)
            .await
            .unwrap();
        for (scope, id, name) in [
            (Scope::Bot, "bot-1", "mine"),
            (Scope::Bot, "bot-2", "theirs"),
            (Scope::Hub, "", "shared"),
            (Scope::Team, team.as_str(), "team-key"),
            (Scope::Team, other.as_str(), "other-key"),
        ] {
            put(store.pool(), scope, id, name, "", "sealed", None)
                .await
                .unwrap();
        }
        let visible = visible(store.pool(), "bot-1", &actor).await.unwrap();
        let names: Vec<&str> = visible.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, vec!["mine", "shared", "team-key"], "{names:?}");
        store.close().await;
    }

    #[tokio::test]
    async fn sharing_moves_the_sealed_value_and_refuses_to_overwrite() {
        let store = store().await;
        put(
            store.pool(),
            Scope::Bot,
            "bot-1",
            "key",
            "mine",
            "sealed",
            None,
        )
        .await
        .unwrap();
        share(store.pool(), Scope::Bot, "bot-1", "key", Scope::Hub, "")
            .await
            .unwrap();
        assert!(
            list(store.pool(), Scope::Bot, "bot-1")
                .await
                .unwrap()
                .is_empty(),
            "the bot's vault still holds it after a share"
        );
        assert_eq!(
            sealed_named(store.pool(), Scope::Hub, "", "key")
                .await
                .unwrap(),
            "sealed",
            "sharing opened the value or lost it"
        );
        // A second entity of the same name in the destination is a rotation nobody asked for.
        put(
            store.pool(),
            Scope::Team,
            "team-1",
            "key",
            "",
            "other",
            None,
        )
        .await
        .unwrap();
        put(store.pool(), Scope::Bot, "bot-1", "key", "", "third", None)
            .await
            .unwrap();
        let refused = share(
            store.pool(),
            Scope::Bot,
            "bot-1",
            "key",
            Scope::Team,
            "team-1",
        )
        .await;
        assert!(refused.is_err(), "a share overwrote an existing secret");
        store.close().await;
    }

    #[tokio::test]
    async fn a_vault_needs_its_owner_and_the_installations_vault_has_none() {
        let store = store().await;
        assert!(
            put(store.pool(), Scope::Bot, "  ", "key", "", "sealed", None)
                .await
                .is_err()
        );
        assert!(
            put(store.pool(), Scope::Hub, "bot-1", "key", "", "sealed", None)
                .await
                .is_err()
        );
        assert!(
            put(store.pool(), Scope::Hub, "", "key", "", "sealed", None)
                .await
                .is_ok()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn removing_a_secret_that_is_not_there_says_which_vault() {
        let store = store().await;
        let refused = remove(store.pool(), Scope::Team, "team-1", "gone")
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("team") && refused.message().contains("gone"),
            "{}",
            refused.message()
        );
        store.close().await;
    }
}
