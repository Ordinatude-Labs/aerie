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
    // A key the provider refuses is the pool's question: quarantine it, leave it out, and route
    // again. Any other failure is the subtask's own and is stored with the provider's sentence.
    let messages = [
        Message::System {
            content: instruction(&task.kind).to_owned(),
        },
        Message::User {
            content: task.input.clone(),
        },
    ];
    let mut skip: Vec<String> = Vec::new();
    let mut last_error: Option<aerie_core::AerieError> = None;
    let mut answered: Option<(
        String,
        aerie_store::providers::Provider,
        String,
        Option<String>,
        aerie_llm::TokenUsage,
    )> = None;
    for _ in 0..crate::route::MAX_KEY_ATTEMPTS {
        let routed = match crate::route::choose_pinned(
            pool,
            data_dir,
            &owner_id,
            aerie_store::grants::Purpose::CheapSubtask,
            &day,
            &limits,
            None,
            &skip,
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
        let model = routed.choice.model.clone();
        let key_id = routed.key_id.clone();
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
        match crate::provider::call_with_usage(&provider, &messages).await {
            Ok((reply, usage)) => {
                answered = Some((reply, routed.provider, model, key_id, usage));
                break;
            }
            Err(error) => {
                if crate::route::key_refused(&error)
                    && let Some(key_id) = &key_id
                {
                    crate::route::retire_key(pool, key_id, error.message(), &mut skip).await;
                    last_error = Some(error);
                    continue;
                }
                aerie_store::subtasks::fail(pool, &task.id, error.message()).await?;
                return aerie_store::subtasks::get(pool, &task.id).await;
            }
        }
    }
    let Some((reply, provider_row, model, key_id, usage)) = answered else {
        let reason = last_error.map_or_else(
            || "the provider keys were all refused".to_owned(),
            |error| error.message().to_owned(),
        );
        aerie_store::subtasks::fail(pool, &task.id, &reason).await?;
        return aerie_store::subtasks::get(pool, &task.id).await;
    };
    let provider_name = provider_row.name.clone();
    let provider_id = provider_row.id.clone();
    // The answer has to be the shape the task promised. A mismatch fails the subtask with a
    // sentence; escalating to the parent's model is a later step, and a failed subtask is one of
    // the two answers the design allows.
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
    // What the pool key spent, so the cap the next selection reads counts this call too.
    if let Some(key_id) = &key_id
        && let Err(error) = aerie_store::provider_keys::record(
            pool,
            key_id,
            None,
            &aerie_store::provider_keys::Spend {
                provider_id: &provider_id,
                model: &model,
                day: &day,
                input_tokens: input,
                output_tokens: output,
                cost_micros: cost,
            },
        )
        .await
    {
        tracing::warn!(%error, "cannot record a provider key's usage");
    }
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
    async fn a_refused_key_is_quarantined_and_the_subtask_tries_the_next_one() {
        // Two pool keys, and a provider that refuses the first with 401 and answers the second. The
        // subtask must settle `done` with the second key's answer, and the first key must be out of
        // the pool for the next call as well.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("hub.db")).await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let master = aerie_store::secret_store::MasterKey::from_bytes([71u8; 32]);
        master.write_new(&dir.path().join("master.key")).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let recorded = std::sync::Arc::clone(&seen);
        let server = tokio::spawn(async move {
            for attempt in 0..2 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let mut buffer = vec![0u8; 8192];
                let read = stream.read(&mut buffer).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buffer[..read]).to_ascii_lowercase();
                if let Some(line) = head.lines().find(|line| line.starts_with("authorization:")) {
                    recorded.lock().unwrap().push(line.to_owned());
                }
                let (status, body) = if attempt == 0 {
                    (
                        "401 Unauthorized",
                        r#"{"error":{"message":"bad key"}}"#.to_owned(),
                    )
                } else {
                    (
                        "200 OK",
                        r#"{"choices":[{"message":{"role":"assistant","content":"summarised"}}],"usage":{"prompt_tokens":3,"completion_tokens":2}}"#
                            .to_owned(),
                    )
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: \
                     {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.flush().await;
            }
        });
        let provider = aerie_store::providers::add(
            store.pool(),
            None,
            "laptop",
            aerie_store::providers::Kind::Ollama,
            &format!("http://{address}/v1"),
            "",
            &["small".to_owned()],
        )
        .await
        .unwrap();
        let sealer = aerie_store::secret_store::SecretStore::new(&master).unwrap();
        for (label, secret) in [("one", "first-pool-key"), ("two", "second-pool-key")] {
            aerie_store::provider_keys::add(
                store.pool(),
                &provider,
                label,
                &sealer.seal(secret).unwrap(),
                0,
                0,
            )
            .await
            .unwrap();
        }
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
        server.abort();
        assert_eq!(task.status, "done", "{}", task.error);
        assert_eq!(task.output, "summarised");
        let headers = seen.lock().unwrap().clone();
        assert_eq!(headers.len(), 2, "the first key was tried and refused");
        assert!(
            headers[1].contains("second-pool-key"),
            "the answer came from the second key: {:?}",
            headers[1]
        );
        let keys = aerie_store::provider_keys::list(store.pool(), &provider)
            .await
            .unwrap();
        let first = keys.iter().find(|key| key.label == "one").unwrap();
        assert!(
            first
                .quarantined_until
                .is_some_and(|until| until > aerie_core::now_unix()),
            "the refused key is quarantined"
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
