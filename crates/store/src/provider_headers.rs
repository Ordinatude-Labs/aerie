//! The extra headers a provider needs, with their values sealed before they reach the row.
//!
//! A header is often a second credential: Azure OpenAI uses `api-key`, and several gateways use a
//! routing token beside the bearer. So the store keeps a **name** and a value that is already sealed
//! with the installation's master key, and every read that a surface can see names the header and
//! never returns the value. Opening one is the hub's job, where the key is.
//!
//! Names are validated here as HTTP field names (RFC 9110's `token`). The client refuses a name it
//! writes itself (`Host`, `Authorization`, `Content-Length`, and the like) before a request is sent;
//! this module refuses the shapes that are not a field name at all, so a row cannot hold a line
//! break that a later writer would trust.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// The most headers one provider may carry. The client enforces the same bound.
pub const MAX_HEADERS: usize = 16;

/// True when the text is an HTTP field name (RFC 9110's `token`).
#[must_use]
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

/// Replaces every header on one provider with the given sealed values.
///
/// The call is the whole set, not one row: a provider's headers are a small list, and "the list I
/// just validated" is what a caller means. An empty list removes them all.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a name that is not a field name or more than [`MAX_HEADERS`]
/// names, and [`AerieError::Storage`] when the rows cannot be written.
pub async fn replace(
    pool: &AnyPool,
    provider_id: &str,
    headers: &[(String, String)],
) -> Result<()> {
    if headers.len() > MAX_HEADERS {
        return Err(AerieError::Invalid(format!(
            "a provider may carry at most {MAX_HEADERS} extra headers"
        )));
    }
    for (name, value) in headers {
        if !valid_name(name) {
            return Err(AerieError::Invalid(format!(
                "{name:?} is not an HTTP header name"
            )));
        }
        if value.is_empty() {
            return Err(AerieError::Invalid(format!(
                "the header {name} has an empty value"
            )));
        }
    }
    let mut transaction = pool.begin().await?;
    sqlx::query("DELETE FROM provider_headers WHERE provider_id = $1")
        .bind(provider_id)
        .execute(&mut *transaction)
        .await?;
    for (name, sealed) in headers {
        sqlx::query(
            "INSERT INTO provider_headers (provider_id, name, sealed_value, updated_at) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(provider_id)
        .bind(name)
        .bind(sealed)
        .bind(now_unix())
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(())
}

/// Sets one header's sealed value, leaving the others alone.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a name that is not a field name, and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn put(pool: &AnyPool, provider_id: &str, name: &str, sealed_value: &str) -> Result<()> {
    if !valid_name(name) {
        return Err(AerieError::Invalid(format!(
            "{name:?} is not an HTTP header name"
        )));
    }
    if sealed_value.is_empty() {
        return Err(AerieError::Invalid(format!(
            "the header {name} has an empty value"
        )));
    }
    sqlx::query(
        "INSERT INTO provider_headers (provider_id, name, sealed_value, updated_at) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (provider_id, name) DO UPDATE SET sealed_value = $3, updated_at = $4",
    )
    .bind(provider_id)
    .bind(name)
    .bind(sealed_value)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Removes one header. Returns true when a row went.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be deleted.
pub async fn remove(pool: &AnyPool, provider_id: &str, name: &str) -> Result<bool> {
    let result = sqlx::query("DELETE FROM provider_headers WHERE provider_id = $1 AND name = $2")
        .bind(provider_id)
        .bind(name)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Returns the header names one provider carries, in name order. No value is read.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool, provider_id: &str) -> Result<Vec<String>> {
    let rows =
        sqlx::query("SELECT name FROM provider_headers WHERE provider_id = $1 ORDER BY name ASC")
            .bind(provider_id)
            .fetch_all(pool)
            .await?;
    Ok(rows.iter().map(|row| row.get("name")).collect())
}

/// Returns each header's name and its sealed value, for the one caller that can open them.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn sealed(pool: &AnyPool, provider_id: &str) -> Result<Vec<(String, String)>> {
    let rows = sqlx::query(
        "SELECT name, sealed_value FROM provider_headers WHERE provider_id = $1 ORDER BY name ASC",
    )
    .bind(provider_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| (row.get("name"), row.get("sealed_value")))
        .collect())
}

/// Removes every header from one provider. Returns how many rows went.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be deleted.
pub async fn clear(pool: &AnyPool, provider_id: &str) -> Result<u64> {
    let result = sqlx::query("DELETE FROM provider_headers WHERE provider_id = $1")
        .bind(provider_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store_with_a_provider() -> crate::Store {
        let store = crate::Store::open_memory().await.unwrap();
        crate::providers::add(
            store.pool(),
            None,
            "azure",
            crate::providers::Kind::OpenAICompatible,
            crate::providers::ReasoningDialect::OpenAi,
            "https://azure.example/v1",
            "sealed",
            &["deployment".to_owned()],
        )
        .await
        .unwrap();
        store
    }

    async fn provider_id(store: &crate::Store) -> String {
        crate::providers::resolve(store.pool(), None, "azure")
            .await
            .unwrap()
            .id
    }

    #[tokio::test]
    async fn a_header_is_a_name_and_a_sealed_value_and_only_names_are_listed() {
        let store = store_with_a_provider().await;
        let id = provider_id(&store).await;
        replace(
            store.pool(),
            &id,
            &[("api-key".to_owned(), "sealed-value".to_owned())],
        )
        .await
        .unwrap();
        assert_eq!(list(store.pool(), &id).await.unwrap(), vec!["api-key"]);
        let sealed_rows = sealed(store.pool(), &id).await.unwrap();
        assert_eq!(sealed_rows[0].1, "sealed-value");
        // A second replace is the whole set, not an addition.
        replace(
            store.pool(),
            &id,
            &[("x-routing".to_owned(), "other".to_owned())],
        )
        .await
        .unwrap();
        assert_eq!(list(store.pool(), &id).await.unwrap(), vec!["x-routing"]);
        assert_eq!(clear(store.pool(), &id).await.unwrap(), 1);
        assert!(list(store.pool(), &id).await.unwrap().is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn a_header_name_with_a_line_break_or_a_space_is_refused() {
        let store = store_with_a_provider().await;
        let id = provider_id(&store).await;
        for name in ["bad name", "bad:name", "bad\r\nname", ""] {
            let refused =
                replace(store.pool(), &id, &[(name.to_owned(), "value".to_owned())]).await;
            assert!(refused.is_err(), "{name:?} is not a header name");
        }
        store.close().await;
    }

    #[test]
    fn the_name_rule_is_the_token_rule() {
        assert!(valid_name("api-key"));
        assert!(valid_name("X-Routing.Token_1"));
        assert!(!valid_name("has space"));
        assert!(!valid_name("has:colon"));
        assert!(!valid_name(""));
    }
}
