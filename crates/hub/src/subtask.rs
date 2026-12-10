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

/// One successful model call a subtask made.
#[derive(Clone)]
struct Attempt {
    provider_name: String,
    provider_id: String,
    model: String,
    key_id: Option<String>,
    reply: String,
    usage: aerie_llm::TokenUsage,
}

/// Makes one routed call, trying another key when the provider refuses one.
///
/// The budget check is the same one the subtask always made: an estimate above the task's ceiling
/// settles the task before the call rather than spending it. A pin names the model the retry must
/// use, and the router still decides whether the grants admit it.
#[allow(clippy::too_many_arguments)]
async fn call_once(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    owner_id: &str,
    day: &str,
    limits: &aerie_store::routing::Limits,
    pin: Option<&str>,
    budget_micros: i64,
    messages: &[Message],
) -> Result<Attempt> {
    let mut skip: Vec<String> = Vec::new();
    let mut last_error: Option<aerie_core::AerieError> = None;
    for _ in 0..crate::route::MAX_KEY_ATTEMPTS {
        let routed = crate::route::choose_pinned(
            pool,
            data_dir,
            owner_id,
            aerie_store::grants::Purpose::CheapSubtask,
            day,
            limits,
            pin,
            &skip,
        )
        .await?;
        if budget_micros > 0
            && routed
                .choice
                .estimate_micros
                .is_some_and(|estimate| estimate > budget_micros)
        {
            return Err(aerie_core::AerieError::Invalid(
                "the cheapest route's estimate exceeds the subtask's budget".to_owned(),
            ));
        }
        let provider_row = routed.provider;
        let provider_name = provider_row.name.clone();
        let provider_id = provider_row.id.clone();
        let model = routed.choice.model.clone();
        let key_id = routed.key_id.clone();
        let gate = provider_row
            .owner_user_id
            .as_deref()
            .filter(|owner| *owner != owner_id)
            .map(|_| crate::provider::Gate {
                pool,
                user_id: owner_id,
                provider_name: &provider_name,
                purpose: aerie_store::grants::Purpose::CheapSubtask,
                day,
            });
        let broker = Broker::new();
        let provider = crate::provider::Context {
            broker: &broker,
            key: InstanceKey::new("subtask", "worker"),
            pace: Pace::default(),
            gate: gate.as_ref(),
            config: routed.config,
        };
        match crate::provider::call_with_usage(&provider, messages).await {
            Ok((reply, usage)) => {
                return Ok(Attempt {
                    provider_name,
                    provider_id,
                    model,
                    key_id,
                    reply,
                    usage,
                });
            }
            Err(error) => {
                if crate::route::key_refused(&error)
                    && let Some(key_id) = &key_id
                {
                    crate::route::retire_key(pool, key_id, error.message(), &mut skip).await;
                    last_error = Some(error);
                    continue;
                }
                return Err(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| {
        aerie_core::AerieError::Invalid("the provider keys were all refused".to_owned())
    }))
}

/// Records what one call spent and returns the tokens and cost, in millionths of a dollar.
async fn record_spend(pool: &AnyPool, attempt: &Attempt, day: &str) -> (i64, i64) {
    let input = i64::try_from(attempt.usage.input_tokens).unwrap_or(i64::MAX);
    let output = i64::try_from(attempt.usage.output_tokens).unwrap_or(i64::MAX);
    let cost =
        aerie_store::prices::cost_micros(pool, &attempt.provider_id, &attempt.model, input, output)
            .await
            .ok()
            .flatten()
            .unwrap_or(0);
    // What the pool key spent, so the cap the next selection reads counts this call too.
    if let Some(key_id) = &attempt.key_id
        && let Err(error) = aerie_store::provider_keys::record(
            pool,
            key_id,
            None,
            &aerie_store::provider_keys::Spend {
                provider_id: &attempt.provider_id,
                model: &attempt.model,
                day,
                input_tokens: input,
                output_tokens: output,
                cost_micros: cost,
            },
        )
        .await
    {
        tracing::warn!(%error, "cannot record a provider key's usage");
    }
    (input.saturating_add(output), cost)
}

/// Checks the answer against the task's schema, retrying once on the parent's model.
///
/// Returns the attempt to store with its running spend, or `None` when the task was already failed
/// and written with the reason.
#[allow(clippy::too_many_arguments)]
async fn match_schema_or_escalate(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    owner_id: &str,
    day: &str,
    limits: &aerie_store::routing::Limits,
    task: &aerie_store::subtasks::Subtask,
    messages: &[Message],
    used: Attempt,
    mut tokens: i64,
    mut cost: i64,
) -> Result<Option<(Attempt, i64, i64)>> {
    let schema: serde_json::Value = serde_json::from_str(&task.output_schema).unwrap_or_default();
    if matches_schema_text(&used.reply, &schema) {
        return Ok(Some((used, tokens, cost)));
    }
    let parent_model = task.parent_model.trim().to_owned();
    if parent_model.is_empty() {
        aerie_store::subtasks::fail(pool, &task.id, "the answer did not match the output schema")
            .await?;
        return Ok(None);
    }
    let first_tokens = tokens;
    let first_cost = cost;
    if let Err(error) = aerie_store::append_audit(
        pool,
        Some(owner_id),
        None,
        "subtask.escalated",
        &serde_json::json!({
            "subtask": task.id,
            "kind": task.kind,
            "depth": task.depth,
            "from_provider": used.provider_name,
            "from_model": used.model,
            "to_model": parent_model,
            "reason": "the answer did not match the output schema",
            "tokens": first_tokens,
            "cost_micros": first_cost,
        }),
    )
    .await
    {
        tracing::warn!(%error, "cannot write the subtask escalation audit row");
    }
    let escalated = match call_once(
        pool,
        data_dir,
        owner_id,
        day,
        limits,
        Some(&parent_model),
        task.budget_micros,
        messages,
    )
    .await
    {
        Ok(attempt) => attempt,
        Err(error) => {
            aerie_store::subtasks::fail(
                pool,
                &task.id,
                &format!(
                    "escalating to the parent's model failed: {}",
                    error.message()
                ),
            )
            .await?;
            return Ok(None);
        }
    };
    let (second_tokens, second_cost) = record_spend(pool, &escalated, day).await;
    tokens = tokens.saturating_add(second_tokens);
    cost = cost.saturating_add(second_cost);
    if !matches_schema_text(&escalated.reply, &schema) {
        aerie_store::subtasks::fail(
            pool,
            &task.id,
            "the answer did not match the output schema on the parent's model",
        )
        .await?;
        return Ok(None);
    }
    Ok(Some((escalated, tokens, cost)))
}

/// Returns true when the reply is JSON that matches the schema.
fn matches_schema_text(reply: &str, schema: &serde_json::Value) -> bool {
    serde_json::from_str::<serde_json::Value>(reply)
        .is_ok_and(|value| matches_schema(&value, schema))
}

/// Runs one subtask, stores the answer, and returns the row.
///
/// A subtask whose answer does not match its output schema is retried once on the model the parent
/// conversation was using, when that model was recorded. The retry is the same route, budget, and
/// grant rules; it is recorded as `subtask.escalated` and the row stores the model that answered.
/// With no parent model the task fails as it always did.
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
    run_started(pool, data_dir, &task, "").await
}

/// Calls the model for a subtask that is already started, with optional process output.
///
/// A subtask that needs a secret runs as a job first. The job's redacted output is the context the
/// model answers over; the value that reached the job's process is not in it, because the agent
/// removed it before the output left the machine.
///
/// # Errors
///
/// Returns the store's refusal when a row cannot be read or written. A subtask that cannot be
/// routed or answered is stored as `failed` and returned, so the caller can read the reason.
pub async fn run_started(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    task: &aerie_store::subtasks::Subtask,
    context: &str,
) -> Result<aerie_store::subtasks::Subtask> {
    let Some(owner_id) = task_owner(pool, task).await? else {
        return aerie_store::subtasks::get(pool, &task.id).await;
    };
    let day = crate::cli::utc_day(now_unix());
    let limits = aerie_store::routing::limits_for(&task.input);
    let input = if context.trim().is_empty() {
        task.input.clone()
    } else {
        format!("{}\n{context}", task.input)
    };
    let messages = [
        Message::System {
            content: instruction(&task.kind).to_owned(),
        },
        Message::User { content: input },
    ];
    let Some(mut used) =
        first_attempt(pool, data_dir, &owner_id, &day, &limits, task, &messages).await?
    else {
        return aerie_store::subtasks::get(pool, &task.id).await;
    };
    let (mut tokens, mut cost) = record_spend(pool, &used, &day).await;
    // The answer has to be the shape the task promised. A mismatch is retried once on the parent's
    // model when one was recorded; otherwise it fails with a sentence.
    if !task.output_schema.is_empty() {
        let Some((matched, matched_tokens, matched_cost)) = match_schema_or_escalate(
            pool, data_dir, &owner_id, &day, &limits, task, &messages, used, tokens, cost,
        )
        .await?
        else {
            return aerie_store::subtasks::get(pool, &task.id).await;
        };
        used = matched;
        tokens = matched_tokens;
        cost = matched_cost;
    }
    finish_and_audit(pool, &owner_id, task, &used, tokens, cost).await?;
    aerie_store::subtasks::get(pool, &task.id).await
}

/// Reads the owner that pays for the call, failing the task with the reason when it cannot.
async fn task_owner(
    pool: &AnyPool,
    task: &aerie_store::subtasks::Subtask,
) -> Result<Option<String>> {
    match aerie_store::bootstrap::current_owner(pool).await {
        Ok(owner) => Ok(Some(owner.user_id.to_string())),
        Err(error) => {
            aerie_store::subtasks::fail(pool, &task.id, error.message()).await?;
            Ok(None)
        }
    }
}

/// Makes the first call, failing the task with the reason when the route refuses it.
#[allow(clippy::too_many_arguments)]
async fn first_attempt(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    owner_id: &str,
    day: &str,
    limits: &aerie_store::routing::Limits,
    task: &aerie_store::subtasks::Subtask,
    messages: &[Message],
) -> Result<Option<Attempt>> {
    match call_once(
        pool,
        data_dir,
        owner_id,
        day,
        limits,
        None,
        task.budget_micros,
        messages,
    )
    .await
    {
        Ok(attempt) => Ok(Some(attempt)),
        Err(error) => {
            aerie_store::subtasks::fail(pool, &task.id, error.message()).await?;
            Ok(None)
        }
    }
}

/// Stores the answer and its spend, then audits the run.
async fn finish_and_audit(
    pool: &AnyPool,
    owner_id: &str,
    task: &aerie_store::subtasks::Subtask,
    used: &Attempt,
    tokens: i64,
    cost: i64,
) -> Result<()> {
    let provider_name = used.provider_name.clone();
    let model = used.model.clone();
    let reply = used.reply.clone();
    aerie_store::subtasks::finish(pool, &task.id, &provider_name, &model, &reply, tokens, cost)
        .await?;
    if let Err(error) = aerie_store::append_audit(
        pool,
        Some(owner_id),
        None,
        "subtask.ran",
        &serde_json::json!({
            "subtask": task.id,
            "kind": task.kind,
            "depth": task.depth,
            "provider": provider_name,
            "model": model,
            "tokens": tokens,
            "cost_micros": cost,
        }),
    )
    .await
    {
        tracing::warn!(%error, "cannot write the subtask audit row");
    }
    Ok(())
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
                parent_model: None,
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
                parent_model: None,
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
    async fn a_schema_mismatch_escalates_once_to_the_parent_model_and_stores_it() {
        // Two models on one loopback provider. The cheap route answers `small` with text that is not
        // the promised object; the parent recorded `strong`, so the runner retries once on it and the
        // row keeps the model that actually answered.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("hub.db")).await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        aerie_store::secret_store::MasterKey::from_bytes([71u8; 32])
            .write_new(&dir.path().join("master.key"))
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let recorded = std::sync::Arc::clone(&seen);
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let mut buffer = vec![0u8; 16_384];
                let read = stream.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
                let model = request
                    .split_once("\r\n\r\n")
                    .and_then(|(_, body)| serde_json::from_str::<serde_json::Value>(body).ok())
                    .and_then(|body| body["model"].as_str().map(str::to_owned))
                    .unwrap_or_default();
                recorded.lock().unwrap().push(model.clone());
                let content = if model == "strong" {
                    r#"{"answer":"yes"}"#.to_owned()
                } else {
                    "not a structured answer".to_owned()
                };
                let body = serde_json::json!({
                    "choices": [{ "message": { "role": "assistant", "content": content } }],
                    "usage": { "prompt_tokens": 3, "completion_tokens": 2 }
                })
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: \
                     {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.flush().await;
            }
        });
        aerie_store::providers::add(
            store.pool(),
            None,
            "laptop",
            aerie_store::providers::Kind::Ollama,
            &format!("http://{address}/v1"),
            "",
            &["small".to_owned(), "strong".to_owned()],
        )
        .await
        .unwrap();
        let task = run(
            store.pool(),
            dir.path(),
            &aerie_store::subtasks::New {
                kind: "extract",
                input: "extract the answer",
                parent_conversation: Some("conversation"),
                parent_subtask: None,
                parent_model: Some("strong"),
                budget_micros: 0,
                output_schema: Some(
                    r#"{"type":"object","required":["answer"],"properties":{"answer":{"type":"string"}}}"#,
                ),
            },
        )
        .await
        .unwrap();
        server.abort();
        assert_eq!(task.status, "done", "{}", task.error);
        assert_eq!(task.output, r#"{"answer":"yes"}"#);
        assert_eq!(
            task.model, "strong",
            "the row stores the model that answered"
        );
        assert_eq!(task.tokens, 10, "both calls were counted");
        assert_eq!(
            seen.lock().unwrap().clone(),
            vec!["small".to_owned(), "strong".to_owned()],
            "the first call was cheap and the retry was the parent's model"
        );
        let audit = aerie_store::audit::rows_after(store.pool(), 0, 100)
            .await
            .unwrap();
        let escalated = audit
            .iter()
            .find(|row| row.action == "subtask.escalated")
            .expect("the escalation is an audit row");
        assert!(
            escalated.detail_json.contains("strong"),
            "{}",
            escalated.detail_json
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_schema_mismatch_with_no_parent_model_fails_as_before() {
        // The design allows failing instead of escalating. With no recorded parent model there is
        // nothing to escalate to, so the row is failed with the same sentence it always carried.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("hub.db")).await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut buffer = vec![0u8; 8192];
            let _ = stream.read(&mut buffer).await;
            let body = r#"{"choices":[{"message":{"role":"assistant","content":"plain text"}}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: \
                 {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
        });
        aerie_store::providers::add(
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
        let task = run(
            store.pool(),
            dir.path(),
            &aerie_store::subtasks::New {
                kind: "extract",
                input: "extract the answer",
                parent_conversation: Some("conversation"),
                parent_subtask: None,
                parent_model: None,
                budget_micros: 0,
                output_schema: Some(r#"{"type":"object","required":["answer"]}"#),
            },
        )
        .await
        .unwrap();
        server.abort();
        assert_eq!(task.status, "failed");
        assert!(
            task.error.contains("did not match the output schema"),
            "{}",
            task.error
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
                parent_model: None,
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
