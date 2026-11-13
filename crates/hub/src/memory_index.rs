//! Embeddings for memory: a backfill and a semantic search.
//!
//! The store holds a vector beside an entry; this module is the one place that asks a provider for
//! one. It routes for `Summarization` — the cheapest capable model, the same rule every other
//! background call follows — and it uses the same gate a call by another account needs. A failure to
//! route or embed is returned rather than swallowed, so a caller can fall back to the word search it
//! already had.
//!
//! A vector is only comparable with one from the same model, and the store records which model made
//! it. [`reembed`] is the recovery after the model changes: it clears every vector and rewrites them
//! in one space, choosing the route before it clears anything so a missing model cannot leave an
//! empty catalogue behind.

use aerie_core::{Result, now_unix};
use sqlx::AnyPool;

use crate::broker::{Broker, InstanceKey, Pace};

/// Embeds up to `limit` live entries that have no embedding yet, and returns how many were written.
///
/// # Errors
///
/// Returns the route's refusal when no model can embed, and the store's error when a row cannot be
/// written. An entry that the provider refuses is left without an embedding; the next backfill tries
/// it again.
pub async fn embed_pending(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    limit: i64,
) -> Result<usize> {
    let entries = aerie_store::memory::without_embedding(pool, limit).await?;
    if entries.is_empty() {
        return Ok(0);
    }
    let owner = aerie_store::bootstrap::current_owner(pool).await?;
    let owner_id = owner.user_id.to_string();
    let day = crate::cli::utc_day(now_unix());
    let routed = crate::route::choose(
        pool,
        data_dir,
        &owner_id,
        aerie_store::grants::Purpose::Summarization,
        &day,
        &aerie_store::routing::limits_for(""),
    )
    .await?;
    let provider_name = routed.provider.name.clone();
    let model = routed.choice.model.clone();
    let gate = routed
        .provider
        .owner_user_id
        .as_deref()
        .filter(|owner| *owner != owner_id)
        .map(|_| crate::provider::Gate {
            pool,
            user_id: &owner_id,
            provider_name: &provider_name,
            purpose: aerie_store::grants::Purpose::Summarization,
            day: &day,
        });
    let broker = Broker::new();
    let provider = crate::provider::Context {
        broker: &broker,
        key: InstanceKey::new("memory", "embed"),
        pace: Pace::default(),
        gate: gate.as_ref(),
        config: routed.config,
    };
    let mut written = 0;
    for (id, text) in entries {
        let vectors = match crate::provider::embed(&provider, &[text]).await {
            Ok(vectors) => vectors,
            Err(error) => {
                tracing::warn!(%error, entry = %id, "cannot embed a memory entry");
                continue;
            }
        };
        let Some(vector) = vectors.into_iter().next() else {
            continue;
        };
        aerie_store::memory::set_embedding(pool, &id, &model, &vector).await?;
        written += 1;
    }
    Ok(written)
}

/// Clears every stored vector and rewrites it with one routed model.
///
/// This is the recovery after a change of embedding model: a semantic search compares only vectors
/// from the model it is querying with, so entries left in the old space would quietly stop matching.
/// The route is chosen **before** anything is cleared, so an installation with no model to embed with
/// keeps its vectors rather than ending with an empty catalogue.
///
/// It returns how many rows were cleared and how many were rewritten. An entry the provider refuses
/// is left without a vector; the loop stops when a whole batch made no progress rather than spinning.
///
/// # Errors
///
/// Returns the route's refusal when no model can embed, and the store's error when a row cannot be
/// read or written.
pub async fn reembed(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    limit: i64,
) -> Result<(u64, usize)> {
    let owner = aerie_store::bootstrap::current_owner(pool).await?;
    let owner_id = owner.user_id.to_string();
    let day = crate::cli::utc_day(now_unix());
    let routed = crate::route::choose(
        pool,
        data_dir,
        &owner_id,
        aerie_store::grants::Purpose::Summarization,
        &day,
        &aerie_store::routing::limits_for(""),
    )
    .await?;
    let provider_name = routed.provider.name.clone();
    let model = routed.choice.model.clone();
    let gate = routed
        .provider
        .owner_user_id
        .as_deref()
        .filter(|owner| *owner != owner_id)
        .map(|_| crate::provider::Gate {
            pool,
            user_id: &owner_id,
            provider_name: &provider_name,
            purpose: aerie_store::grants::Purpose::Summarization,
            day: &day,
        });
    let broker = Broker::new();
    let provider = crate::provider::Context {
        broker: &broker,
        key: InstanceKey::new("memory", "reembed"),
        pace: Pace::default(),
        gate: gate.as_ref(),
        config: routed.config,
    };
    let cleared = aerie_store::memory::clear_embeddings(pool).await?;
    let mut written = 0;
    loop {
        let entries = aerie_store::memory::without_embedding(pool, limit).await?;
        if entries.is_empty() {
            break;
        }
        let mut progressed = 0;
        for (id, text) in entries {
            let vectors = match crate::provider::embed(&provider, &[text]).await {
                Ok(vectors) => vectors,
                Err(error) => {
                    tracing::warn!(%error, entry = %id, "cannot re-embed a memory entry");
                    continue;
                }
            };
            let Some(vector) = vectors.into_iter().next() else {
                continue;
            };
            aerie_store::memory::set_embedding(pool, &id, &model, &vector).await?;
            written += 1;
            progressed += 1;
        }
        if progressed == 0 {
            break;
        }
    }
    Ok((cleared, written))
}

/// Searches memory by meaning, and returns each entry with its similarity, best first.
///
/// # Errors
///
/// Returns the route's refusal when no model can embed the query, and the store's error when the
/// candidates cannot be read.
pub async fn search(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    query: &str,
    filter: &aerie_store::memory::Filter<'_>,
) -> Result<Vec<(aerie_store::memory::Entry, f32)>> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let owner = aerie_store::bootstrap::current_owner(pool).await?;
    let owner_id = owner.user_id.to_string();
    let day = crate::cli::utc_day(now_unix());
    let routed = crate::route::choose(
        pool,
        data_dir,
        &owner_id,
        aerie_store::grants::Purpose::Summarization,
        &day,
        &aerie_store::routing::limits_for(query),
    )
    .await?;
    let provider_name = routed.provider.name.clone();
    let model = routed.choice.model.clone();
    let gate = routed
        .provider
        .owner_user_id
        .as_deref()
        .filter(|owner| *owner != owner_id)
        .map(|_| crate::provider::Gate {
            pool,
            user_id: &owner_id,
            provider_name: &provider_name,
            purpose: aerie_store::grants::Purpose::Summarization,
            day: &day,
        });
    let broker = Broker::new();
    let provider = crate::provider::Context {
        broker: &broker,
        key: InstanceKey::new("memory", "query"),
        pace: Pace::default(),
        gate: gate.as_ref(),
        config: routed.config,
    };
    let vectors = crate::provider::embed(&provider, &[query.to_owned()]).await?;
    let Some(query_vector) = vectors.into_iter().next() else {
        return Ok(Vec::new());
    };
    // Only vectors from the same model are comparable; a row embedded with another one is left out
    // rather than compared across two spaces.
    let mut scored: Vec<(aerie_store::memory::Entry, f32)> =
        aerie_store::memory::embedded(pool, filter)
            .await?
            .into_iter()
            .filter(|(entry, _)| entry.embedding_model.is_empty() || entry.embedding_model == model)
            .map(|(entry, vector)| {
                let score = aerie_store::memory::cosine(&query_vector, &vector);
                (entry, score)
            })
            .collect();
    scored.sort_by(|left, right| {
        right
            .1
            .partial_cmp(&left.1)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(scored)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    #[tokio::test]
    async fn a_query_with_no_provider_is_refused_rather_than_answered_from_nowhere() {
        let store = Store::open_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let refused = search(
            store.pool(),
            dir.path(),
            "a question",
            &aerie_store::memory::Filter::default(),
        )
        .await;
        assert!(refused.is_err(), "no model is configured to embed with");
        store.close().await;
    }

    #[tokio::test]
    async fn a_reembed_with_no_provider_keeps_the_vectors_it_has() {
        // The route is chosen before anything is cleared: a person who runs the command on an
        // installation with no model must not lose the catalogue.
        let store = Store::open_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let id = aerie_store::memory::add(
            store.pool(),
            &aerie_store::memory::New {
                text: "the deploy box is at .41",
                kind: "fact",
                scope: "workspace",
                scope_key: "aerie",
                source: "docs/operations/memory.md",
                author: "owner",
                confidence: 0.9,
                expires_at: None,
            },
        )
        .await
        .unwrap();
        aerie_store::memory::set_embedding(store.pool(), &id, "old-embed", &[1.0, 0.0])
            .await
            .unwrap();
        let refused = reembed(store.pool(), dir.path(), 100).await;
        assert!(refused.is_err(), "no model is configured to embed with");
        let kept =
            aerie_store::memory::embedded(store.pool(), &aerie_store::memory::Filter::default())
                .await
                .unwrap();
        assert_eq!(kept.len(), 1, "a refused reembed clears nothing");
        assert_eq!(kept[0].0.embedding_model, "old-embed");
        store.close().await;
    }

    #[test]
    fn cosine_is_one_for_the_same_direction_and_zero_for_no_overlap() {
        assert!((aerie_store::memory::cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert!(aerie_store::memory::cosine(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
        assert_eq!(aerie_store::memory::cosine(&[], &[1.0]), 0.0);
        assert_eq!(aerie_store::memory::cosine(&[1.0], &[1.0, 2.0]), 0.0);
    }
}
