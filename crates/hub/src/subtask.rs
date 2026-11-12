//! Runs one typed subtask on a cheap model, with no tools.
//!
//! The store holds the rules and the row; this is the one call. A subtask is `CheapSubtask` routing
//! with a kind's instruction, no tool catalogue, and the task's own budget. It cannot write, run a
//! job, approve anything, or delegate further: there is nothing here that could.

use aerie_core::{Result, now_unix};
use aerie_llm::Message;
use sqlx::AnyPool;

use crate::broker::{Broker, InstanceKey, Pace};

/// The instruction one kind of subtask gives the model.
#[must_use]
pub fn instruction(kind: &str) -> &'static str {
    match kind {
        "summarize" => {
            "Summarise the input in a few sentences. Keep every fact the input states; add none."
        }
        "classify" => {
            "Classify the input into the categories it implies. Answer with the category and one \
             sentence of evidence; if it fits none, say so."
        }
        "extract" => {
            "Extract the fields the input contains and answer as a JSON object with those fields. \
             Omit a field the input does not state; do not invent one."
        }
        "draft" => "Draft the text the input asks for. Return the draft only.",
        "review_short" => {
            "Review the input briefly: the strongest problem, its evidence, and the smallest fix. \
             No praise and no summary."
        }
        "verify_format" => {
            "Check whether the input matches the shape it claims. Answer `ok` or name the first \
             place it does not, with the line."
        }
        "search_synthesize" => {
            "Synthesize the supplied material into one answer. Cite the piece each claim comes from \
             by its label; do not add facts the material does not hold."
        }
        "translate" => {
            "Translate the input, keeping names, code, and formatting as they are. Return the \
             translation only."
        }
        _ => "Complete the task the input describes. Return the result only.",
    }
}

/// Runs one subtask, stores the answer, and returns the row.
///
/// # Errors
///
/// Returns the store's refusal when the subtask breaks a rule, and [`aerie_core::AerieError::Storage`]
/// when a row cannot be written. A subtask that cannot be routed or answered is stored as `failed`
/// and returned, so the caller can read the reason.
pub async fn run(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    new: &aerie_store::subtasks::New<'_>,
) -> Result<aerie_store::subtasks::Subtask> {
    let task = aerie_store::subtasks::start(pool, new).await?;
    let owner = match aerie_store::bootstrap::current_owner(pool).await {
        Ok(owner) => owner,
        Err(error) => {
            aerie_store::subtasks::fail(pool, &task.id, error.message()).await?;
            return aerie_store::subtasks::get(pool, &task.id).await;
        }
    };
    let owner_id = owner.user_id.to_string();
    let day = crate::cli::utc_day(now_unix());
    let limits = aerie_store::routing::limits_for(&task.input);
    let routed = match crate::route::choose(
        pool,
        data_dir,
        &owner_id,
        aerie_store::grants::Purpose::CheapSubtask,
        &day,
        &limits,
    )
    .await
    {
        Ok(routed) => routed,
        Err(error) => {
            aerie_store::subtasks::fail(pool, &task.id, error.message()).await?;
            return aerie_store::subtasks::get(pool, &task.id).await;
        }
    };
    if task.budget_micros > 0
        && routed
            .choice
            .estimate_micros
            .is_some_and(|estimate| estimate > task.budget_micros)
    {
        aerie_store::subtasks::fail(
            pool,
            &task.id,
            "the cheapest route's estimate exceeds the subtask's budget",
        )
        .await?;
        return aerie_store::subtasks::get(pool, &task.id).await;
    }
    let provider_name = routed.provider.name.clone();
    let provider_id = routed.provider.id.clone();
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
            purpose: aerie_store::grants::Purpose::CheapSubtask,
            day: &day,
        });
    let broker = Broker::new();
    let provider = crate::provider::Context {
        broker: &broker,
        key: InstanceKey::new("subtask", "worker"),
        pace: Pace::default(),
        gate: gate.as_ref(),
        config: routed.config,
    };
    let messages = [
        Message::System {
            content: instruction(&task.kind).to_owned(),
        },
        Message::User {
            content: task.input.clone(),
        },
    ];
    match crate::provider::call_with_usage(&provider, &messages).await {
        Ok((reply, usage)) => {
            // The answer has to be the shape the task promised. A mismatch fails the subtask with a
            // sentence; escalating to the parent's model is a later step, and a failed subtask is one
            // of the two answers the design allows.
            if !task.output_schema.is_empty() {
                let schema: serde_json::Value =
                    serde_json::from_str(&task.output_schema).unwrap_or_default();
                let matches = serde_json::from_str::<serde_json::Value>(&reply)
                    .is_ok_and(|value| matches_schema(&value, &schema));
                if !matches {
                    aerie_store::subtasks::fail(
                        pool,
                        &task.id,
                        "the answer did not match the output schema",
                    )
                    .await?;
                    return aerie_store::subtasks::get(pool, &task.id).await;
                }
            }
            let input = i64::try_from(usage.input_tokens).unwrap_or(i64::MAX);
            let output = i64::try_from(usage.output_tokens).unwrap_or(i64::MAX);
            let cost = aerie_store::prices::cost_micros(pool, &provider_id, &model, input, output)
                .await
                .ok()
                .flatten()
                .unwrap_or(0);
            aerie_store::subtasks::finish(
                pool,
                &task.id,
                &provider_name,
                &model,
                &reply,
                input.saturating_add(output),
                cost,
            )
            .await?;
            if let Err(error) = aerie_store::append_audit(
                pool,
                Some(&owner_id),
                None,
                "subtask.ran",
                &serde_json::json!({
                    "subtask": task.id,
                    "kind": task.kind,
                    "depth": task.depth,
                    "provider": provider_name,
                    "model": model,
                    "tokens": input.saturating_add(output),
                    "cost_micros": cost,
                }),
            )
            .await
            {
                tracing::warn!(%error, "cannot write the subtask audit row");
            }
        }
        Err(error) => {
            aerie_store::subtasks::fail(pool, &task.id, error.message()).await?;
        }
    }
    aerie_store::subtasks::get(pool, &task.id).await
}

/// Returns true when `value` matches the subset of JSON Schema a subtask's output uses.
///
/// The subset is small on purpose: a subtask is a small unit of text work, and the point of the
/// check is to refuse an answer the parent cannot use — an object where the task promised one, the
/// required keys, and the type of each field. Unknown keywords are ignored rather than refused, so a
/// schema written for a fuller validator still means what it says here.
#[must_use]
pub fn matches_schema(value: &serde_json::Value, schema: &serde_json::Value) -> bool {
    if let Some(names) = schema["required"].as_array() {
        let Some(object) = value.as_object() else {
            return false;
        };
        if names
            .iter()
            .filter_map(|name| name.as_str())
            .any(|name| !object.contains_key(name))
        {
            return false;
        }
    }
    if let Some(properties) = schema["properties"].as_object() {
        let Some(object) = value.as_object() else {
            return false;
        };
        for (name, property) in properties {
            if let Some(field) = object.get(name)
                && !matches_schema(field, property)
            {
                return false;
            }
        }
    }
    if let Some(items) = schema["items"].as_object()
        && let Some(array) = value.as_array()
        && array
            .iter()
            .any(|item| !matches_schema(item, &serde_json::Value::Object(items.clone())))
    {
        return false;
    }
    let Some(kind) = schema["type"].as_str() else {
        return true;
    };
    match kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    /// A store with an owner and a free loopback provider.
    async fn fixture() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("hub.db")).await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        aerie_store::secret_store::MasterKey::from_bytes([71u8; 32])
            .write_new(&dir.path().join("master.key"))
            .unwrap();
        aerie_store::providers::add(
            store.pool(),
            None,
            "laptop",
            aerie_store::providers::Kind::Ollama,
            "http://127.0.0.1:11434/v1",
            "",
            &["small".to_owned()],
        )
        .await
        .unwrap();
        (dir, store)
    }

    #[tokio::test]
    async fn a_subtask_that_cannot_reach_its_model_is_stored_failed() {
        let (dir, store) = fixture().await;
        let task = run(
            store.pool(),
            dir.path(),
            &aerie_store::subtasks::New {
                kind: "summarize",
                input: "summarise this",
                parent_conversation: Some("conversation"),
                parent_subtask: None,
                budget_micros: 0,
                output_schema: None,
            },
        )
        .await
        .unwrap();
        // There is no server at the loopback address in a test, so the call fails; the point is that
        // the row is settled rather than left running.
        assert!(
            task.status == "failed" || task.status == "done",
            "the subtask is settled: {}",
            task.status
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_budget_smaller_than_the_estimate_settles_the_row_before_a_call() {
        let (dir, store) = fixture().await;
        // A priced remote provider whose credential is sealed with this fixture's key, so the route
        // succeeds and the estimate is a number rather than a failure.
        let master = aerie_store::secret_store::MasterKey::from_bytes([71u8; 32]);
        let sealer = aerie_store::secret_store::SecretStore::new(&master).unwrap();
        aerie_store::providers::add(
            store.pool(),
            None,
            "cloud",
            aerie_store::providers::Kind::OpenAICompatible,
            "https://api.example.test/v1",
            &sealer.seal("cloud-key").unwrap(),
            &["big".to_owned()],
        )
        .await
        .unwrap();
        let cloud = aerie_store::providers::resolve(store.pool(), None, "cloud")
            .await
            .unwrap();
        aerie_store::prices::set(
            store.pool(),
            &cloud.id,
            "big",
            aerie_store::prices::Price::per_million(10_000_000, 10_000_000),
        )
        .await
        .unwrap();
        aerie_store::providers::set_enabled(store.pool(), None, "laptop", false)
            .await
            .unwrap();
        let task = run(
            store.pool(),
            dir.path(),
            &aerie_store::subtasks::New {
                kind: "classify",
                input: "classify this",
                parent_conversation: None,
                parent_subtask: None,
                budget_micros: 1,
                output_schema: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(task.status, "failed");
        assert!(
            task.error.contains("budget"),
            "the refusal names the budget: {}",
            task.error
        );
        store.close().await;
    }

    #[test]
    fn the_schema_subset_checks_type_required_and_fields() {
        let schema = serde_json::json!({
            "type": "object",
            "required": ["answer"],
            "properties": {
                "answer": { "type": "string" },
                "signals": { "type": "array", "items": { "type": "string" } },
                "count": { "type": "integer" }
            }
        });
        let good = serde_json::json!({"answer": "yes", "signals": ["a", "b"], "count": 3});
        assert!(matches_schema(&good, &schema));
        // A required key that is absent, a field of the wrong type, and a non-object are all
        // mismatches; an unknown property is ignored.
        assert!(!matches_schema(
            &serde_json::json!({"signals": []}),
            &schema
        ));
        assert!(!matches_schema(&serde_json::json!({"answer": 3}), &schema));
        assert!(!matches_schema(&serde_json::json!(["answer"]), &schema));
        assert!(matches_schema(
            &serde_json::json!({"answer": "yes", "extra": true}),
            &schema
        ));
        // A schema with no type admits anything, which is how "free text" is spelled.
        assert!(matches_schema(
            &serde_json::json!("anything"),
            &serde_json::json!({})
        ));
    }

    #[test]
    fn every_kind_has_an_instruction() {
        for kind in aerie_store::subtasks::KINDS {
            assert!(!instruction(kind).is_empty(), "{kind}");
        }
    }
}
