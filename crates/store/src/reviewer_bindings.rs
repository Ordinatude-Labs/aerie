//! The model a reviewer's credential spends.
//!
//! §7.49.134 requires that a reviewer be on a different model family from the worker when a process
//! asks for it, and the reviewer's model arrived as an argument: a caller that named the wrong
//! model passed the check by supplying the name it was compared against. A binding moves the name
//! from the request to the credential — the member and the API key they review with — so the
//! comparison is about what the reviewer will spend rather than about what the caller said.
//!
//! # Why the key and not just the member
//!
//! A person may hold several keys with different scopes, and the one a review is made with is the
//! one whose model matters. Binding the member alone would be a claim about a person; binding the
//! key is a claim about the credential that will actually make the call.
//!
//! # Fails closed
//!
//! A member with no binding is not "unknown, so allow". When a process requires family separation
//! and there is no binding, the assignment is refused, which is what the check did before this
//! existed: the difference is that the refusal now names the command that fixes it.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row as _};

/// One binding.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Binding {
    /// The member it belongs to.
    pub member_id: String,
    /// The key they review with.
    pub key_id: String,
    /// The model that key spends for a review.
    pub model: String,
    /// When it was made.
    pub bound_at: i64,
}

/// The command that makes a binding, for a refusal to name.
#[must_use]
pub fn bind_command() -> &'static str {
    "aerie-hub review reviewer --member <member> --key <key> --model <model>"
}

/// Binds a member's review credential to one model.
///
/// The key must belong to the member's own account and must not be revoked: a binding that named
/// somebody else's key would be a claim about a credential this reviewer cannot spend.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the member or the key is not there,
/// [`AerieError::Invalid`] when the key belongs to another account, was revoked, or the model is
/// empty, and [`AerieError::Storage`] when the row cannot be written.
pub async fn bind(
    pool: &AnyPool,
    member_id: &str,
    key_id: &str,
    model: &str,
    bound_by: Option<&str>,
) -> Result<Binding> {
    let model = model.trim();
    if model.is_empty() {
        return Err(AerieError::Invalid(
            "a reviewer binding names the model the key spends".to_owned(),
        ));
    }
    let member_user: String = sqlx::query_scalar("SELECT user_id FROM team_members WHERE id = $1")
        .bind(member_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("the team member {member_id}")))?;
    let key: Option<(String, Option<i64>)> =
        sqlx::query_as("SELECT user_id, revoked_at FROM api_keys WHERE id = $1")
            .bind(key_id)
            .fetch_optional(pool)
            .await?;
    let Some((key_user, revoked_at)) = key else {
        return Err(AerieError::NotFound(format!("the API key {key_id}")));
    };
    if key_user != member_user {
        return Err(AerieError::Invalid(
            "a reviewer binding names a key the reviewer owns".to_owned(),
        ));
    }
    if revoked_at.is_some() {
        return Err(AerieError::Invalid(
            "a reviewer binding names a revoked key".to_owned(),
        ));
    }
    let now = now_unix();
    sqlx::query(
        "INSERT INTO reviewer_bindings (id, member_id, key_id, model, bound_by, bound_at) \
         VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (member_id) DO UPDATE SET key_id = $3, model = $4, bound_by = $5, bound_at = $6",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(member_id)
    .bind(key_id)
    .bind(model)
    .bind(bound_by)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(Binding {
        member_id: member_id.to_owned(),
        key_id: key_id.to_owned(),
        model: model.to_owned(),
        bound_at: now,
    })
}

/// Returns one member's binding.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn for_member(pool: &AnyPool, member_id: &str) -> Result<Option<Binding>> {
    let row = sqlx::query(
        "SELECT member_id, key_id, model, bound_at FROM reviewer_bindings WHERE member_id = $1",
    )
    .bind(member_id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok(Binding {
            member_id: row.try_get("member_id")?,
            key_id: row.try_get("key_id")?,
            model: row.try_get("model")?,
            bound_at: row.try_get("bound_at")?,
        })
    })
    .transpose()
}

/// Removes one member's binding, and says whether there was one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the delete fails.
pub async fn unbind(pool: &AnyPool, member_id: &str) -> Result<bool> {
    let gone = sqlx::query("DELETE FROM reviewer_bindings WHERE member_id = $1")
        .bind(member_id)
        .execute(pool)
        .await?
        .rows_affected();
    Ok(gone == 1)
}

/// Resolves the model a review by this member will spend.
///
/// `named` is what the caller asked for, and it is a claim to be checked rather than a fact. A
/// binding is authoritative: a caller that names another model is refused, because the whole point
/// is that the name is not the caller's to choose.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when there is no binding, naming the command that makes
/// one, and [`AerieError::Invalid`] when the caller named a model the binding does not hold.
pub async fn resolve(pool: &AnyPool, member_id: &str, named: &str) -> Result<String> {
    let Some(binding) = for_member(pool, member_id).await? else {
        return Err(AerieError::PolicyDenied(format!(
            "the reviewer has no model binding, so the model their credential spends is unknown; \
             run `{}`",
            bind_command()
        )));
    };
    let named = named.trim();
    if !named.is_empty() && named != binding.model {
        return Err(AerieError::Invalid(format!(
            "the reviewer's binding names the model {:?} for this key, and the request named \
             {named:?}",
            binding.model
        )));
    }
    Ok(binding.model)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    /// A team with one other member, their key, and their member row.
    async fn fixture() -> (Store, String, String) {
        let store = Store::open_memory().await.unwrap();
        let owner = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let actor = owner.user_id.to_string();
        let team = crate::teams::create(store.pool(), "Lab", "lab", &actor)
            .await
            .unwrap();
        let member_user = crate::users::create(
            store.pool(),
            "member",
            "another long password",
            crate::users::Role::Member,
        )
        .await
        .unwrap();
        let member =
            crate::teams::add_member(store.pool(), &team, &member_user.id.to_string(), "active")
                .await
                .unwrap();
        let key = crate::api_keys::issue(store.pool(), &member_user.id.to_string(), "review")
            .await
            .unwrap();
        (store, member, key.id)
    }

    #[tokio::test]
    async fn a_binding_is_read_back_and_a_caller_cannot_name_another_model() {
        let (store, member, key) = fixture().await;
        assert!(
            resolve(store.pool(), &member, "").await.is_err(),
            "no binding allowed a review"
        );
        let binding = bind(store.pool(), &member, &key, "a-reviewer-model", None)
            .await
            .unwrap();
        assert_eq!(binding.model, "a-reviewer-model");
        assert_eq!(
            for_member(store.pool(), &member)
                .await
                .unwrap()
                .unwrap()
                .model,
            "a-reviewer-model"
        );
        assert_eq!(
            resolve(store.pool(), &member, "").await.unwrap(),
            "a-reviewer-model"
        );
        // The binding is what the review spends, so the same name is fine and another is not.
        assert_eq!(
            resolve(store.pool(), &member, "a-reviewer-model")
                .await
                .unwrap(),
            "a-reviewer-model"
        );
        let refused = resolve(store.pool(), &member, "the-workers-model")
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("binding names the model"),
            "{refused}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_binding_is_replaced_rather_than_duplicated_and_can_be_removed() {
        let (store, member, key) = fixture().await;
        bind(store.pool(), &member, &key, "one-model", None)
            .await
            .unwrap();
        bind(store.pool(), &member, &key, "two-model", None)
            .await
            .unwrap();
        assert_eq!(
            for_member(store.pool(), &member)
                .await
                .unwrap()
                .unwrap()
                .model,
            "two-model"
        );
        assert!(unbind(store.pool(), &member).await.unwrap());
        assert!(for_member(store.pool(), &member).await.unwrap().is_none());
        assert!(!unbind(store.pool(), &member).await.unwrap());
        store.close().await;
    }

    #[tokio::test]
    async fn a_key_belonging_to_somebody_else_and_a_revoked_key_are_both_refused() {
        let (store, member, _key) = fixture().await;
        let owner = crate::current_owner(store.pool()).await.unwrap();
        let owners_key = crate::api_keys::issue(store.pool(), &owner.user_id.to_string(), "admin")
            .await
            .unwrap();
        let refused = bind(store.pool(), &member, &owners_key.id, "a-model", None)
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("a key the reviewer owns"),
            "{refused}"
        );

        let (revoked_store, member, revoked) = fixture().await;
        crate::api_keys::revoke(revoked_store.pool(), &revoked)
            .await
            .unwrap();
        let refused = bind(revoked_store.pool(), &member, &revoked, "a-model", None)
            .await
            .unwrap_err();
        assert!(refused.message().contains("revoked"), "{refused}");
        revoked_store.close().await;
        store.close().await;
    }
}
