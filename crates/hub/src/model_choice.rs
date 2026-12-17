//! What the model picker shows: the price and capability of each admitted model, the reason the
//! router chose one, and whether a cheaper model would have done the same work.
//!
//! The decision itself is [`aerie_store::routing`], and this module does not make a second one. It
//! asks the same two functions the chat path and `provider route` ask — `admitted` and `choose` — and
//! adds nothing but the shape a window can draw. The one extra question is `suggest`, which is the
//! same route asked with the current model already chosen (§7.49.237).
//!
//! A right-sizing answer is remembered by task class through `model_fit::remember`, so "never ask me
//! that again" is a row and not a forgotten click. The window is loopback-only for the same reason
//! the provider route is: the person answering is at the machine the hub runs on.
//!
//! The estimate is a stated assumption, not a bill: a thousand tokens in and five hundred out is the
//! CLI's own default, and the audit row is where the tokens actually spent land.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::AnyPool;

use crate::admin_api::Answer;

/// The path that reads the picker's facts and remembers a right-sizing answer.
pub const PATH: &str = "/models/fit";

/// The task class the chat surface asks about, when the request names none.
pub const DEFAULT_TASK_CLASS: &str = "chat";

/// Input tokens the per-call estimate assumes.
const ESTIMATE_IN: i64 = 1_000;

/// Output tokens the per-call estimate assumes.
const ESTIMATE_OUT: i64 = 500;

/// Reads the admitted models, the chosen one, and a cheaper suggestion.
///
/// `model` empty or `auto` asks what the router would choose now. A named model asks what that model
/// costs and whether something cheaper could do the same work.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read, and [`AerieError::NotFound`] when
/// the installation has no owner yet.
pub async fn snapshot(
    pool: &AnyPool,
    model: &str,
    provider: &str,
    task_class: &str,
) -> Result<serde_json::Value> {
    let owner = aerie_store::bootstrap::current_owner(pool).await?;
    let owner_id = owner.user_id.to_string();
    let day = crate::cli::utc_day(now_unix());
    let admitted = aerie_store::routing::admitted(
        pool,
        &owner_id,
        aerie_store::grants::Purpose::General,
        &day,
    )
    .await?;
    let mut limits = aerie_store::routing::Limits {
        input_tokens: ESTIMATE_IN,
        output_tokens: ESTIMATE_OUT,
        ..aerie_store::routing::Limits::default()
    };
    aerie_store::routing::apply_policy(pool, &owner_id, None, &mut limits).await?;

    let chosen =
        aerie_store::routing::choose(&admitted.candidates, &limits, &admitted.disabled).ok();
    let models: Vec<serde_json::Value> = admitted
        .candidates
        .iter()
        .map(|candidate| {
            let price = candidate.price.as_ref();
            serde_json::json!({
                "provider": candidate.provider,
                "model": candidate.model,
                "input_micros_per_million": price.map(|price| price.input_micros_per_million),
                "output_micros_per_million": price.map(|price| price.output_micros_per_million),
                "discount_percent": price.map_or(0, |price| price.discount_percent),
                "free": price.is_some_and(|price| price.free),
                "local": candidate.local,
                "confidence": price.map_or("unknown", |price| price.confidence.as_str()),
                "quality": candidate.traits.as_ref().map_or(0, |traits| traits.quality),
                "capabilities": candidate
                    .traits
                    .as_ref()
                    .map(|traits| traits.capabilities.clone())
                    .unwrap_or_default(),
                "estimate_micros": candidate.estimate(ESTIMATE_IN, ESTIMATE_OUT),
            })
        })
        .collect();

    let suggestion = suggestion_for(
        pool, &owner_id, &admitted, &limits, model, provider, task_class,
    )
    .await?;

    Ok(serde_json::json!({
        "task_class": task_class,
        "models": models,
        "chosen": chosen.map(|choice| serde_json::json!({
            "provider": choice.provider,
            "model": choice.model,
            "reason": choice.reason.as_str(),
            "estimate_micros": choice.estimate_micros,
        })),
        "suggestion": suggestion,
        "refused": admitted.refused,
        "max_latency": limits.max_latency.map(aerie_store::model_fit::Latency::as_str),
        "estimate": {
            "input_tokens": ESTIMATE_IN,
            "output_tokens": ESTIMATE_OUT,
        },
    }))
}

/// The cheaper model, when one exists, a person has not answered "never" for the class, and the
/// current model can be named unambiguously.
async fn suggestion_for(
    pool: &AnyPool,
    user: &str,
    admitted: &aerie_store::routing::Admitted,
    limits: &aerie_store::routing::Limits,
    model: &str,
    provider: &str,
    task_class: &str,
) -> Result<Option<serde_json::Value>> {
    let model = model.trim();
    if model.is_empty() || model == "auto" {
        return Ok(None);
    }
    // A remembered "never" is an answer to the question, so it is answered before any model is
    // compared: suggesting one after a person said never is what makes them stop reading.
    if aerie_store::model_fit::preference_for(pool, user, None, task_class).await?
        == Some(aerie_store::model_fit::Preference::DenyAlways)
    {
        return Ok(None);
    }
    let provider = if provider.trim().is_empty() {
        // The provider that serves this model, when one does. Two providers serving one name is not
        // a suggestion the window can act on without guessing, so it is not made.
        let mut serving = admitted
            .candidates
            .iter()
            .filter(|candidate| candidate.model == model)
            .map(|candidate| candidate.provider.clone());
        match (serving.next(), serving.next()) {
            (Some(name), None) => name,
            _ => return Ok(None),
        }
    } else {
        provider.trim().to_owned()
    };
    Ok(aerie_store::routing::suggest(
        &admitted.candidates,
        limits,
        &admitted.disabled,
        (&provider, model),
    )
    .map(|suggestion| {
        serde_json::json!({
            "provider": suggestion.provider,
            "model": suggestion.model,
            "estimate_micros": suggestion.estimate_micros,
            "current_micros": suggestion.current_micros,
            "saving_micros": suggestion.saving_micros(),
            "reason": suggestion.reason.as_str(),
        })
    }))
}

/// One answer to a right-sizing suggestion, as the window sends it.
#[derive(serde::Deserialize)]
struct PreferenceRequest {
    #[serde(default)]
    task_class: String,
    decision: String,
}

/// Remembers one answer for the owner's own scope.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body names no task class or no known decision, and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn decide(pool: &AnyPool, body: &[u8]) -> Result<Answer> {
    let Ok(request) = serde_json::from_slice::<PreferenceRequest>(body) else {
        return Err(AerieError::Invalid(
            "the body needs a task_class and one of allow, allow-always, deny, deny-always"
                .to_owned(),
        ));
    };
    let task_class = request.task_class.trim();
    if task_class.is_empty() {
        return Err(AerieError::Invalid(
            "a right-sizing answer names the task class it is about".to_owned(),
        ));
    }
    let Some(preference) = aerie_store::model_fit::Preference::parse(&request.decision) else {
        return Err(AerieError::Invalid(format!(
            "{} is not an answer; use allow, allow-always, deny, or deny-always",
            request.decision
        )));
    };
    let owner = aerie_store::bootstrap::current_owner(pool).await?;
    let owner_id = owner.user_id.to_string();
    aerie_store::model_fit::remember(
        pool,
        aerie_store::model_fit::Scope::User,
        &owner_id,
        task_class,
        preference,
    )
    .await?;
    aerie_store::append_audit(
        pool,
        Some(&owner_id),
        None,
        "model.preference",
        &serde_json::json!({
            "task_class": task_class,
            "decision": preference.as_str(),
        }),
    )
    .await?;
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "task_class": task_class,
            "remembered": preference.as_str(),
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::prices::Price;
    use aerie_store::providers::Kind;
    use aerie_store::providers::ReasoningDialect;

    #[test]
    fn the_path_is_the_one_the_window_asks_for() {
        assert_eq!(PATH, "/models/fit");
        assert_eq!(DEFAULT_TASK_CLASS, "chat");
    }

    /// A store with an owner and two priced providers: one dear model and one cheap one.
    async fn two_priced_models() -> (aerie_store::Store, String, String) {
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let dear = aerie_store::providers::add(
            store.pool(),
            None,
            "dear",
            Kind::OpenAICompatible,
            ReasoningDialect::OpenAi,
            "https://dear.example/v1",
            "",
            &["big".to_owned()],
        )
        .await
        .unwrap();
        let cheap = aerie_store::providers::add(
            store.pool(),
            None,
            "cheap",
            Kind::OpenAICompatible,
            ReasoningDialect::OpenAi,
            "https://cheap.example/v1",
            "",
            &["small".to_owned()],
        )
        .await
        .unwrap();
        aerie_store::prices::set(
            store.pool(),
            &dear,
            "big",
            Price::per_million(10_000_000, 10_000_000),
        )
        .await
        .unwrap();
        aerie_store::prices::set(
            store.pool(),
            &cheap,
            "small",
            Price::per_million(1_000_000, 1_000_000),
        )
        .await
        .unwrap();
        (store, dear, cheap)
    }

    #[tokio::test]
    async fn the_cheapest_model_is_chosen_and_a_dearer_choice_gets_a_suggestion() {
        let (store, _dear, _cheap) = two_priced_models().await;
        let fit = snapshot(store.pool(), "big", "dear", "chat").await.unwrap();
        assert_eq!(fit["models"].as_array().unwrap().len(), 2, "{fit}");
        assert_eq!(fit["chosen"]["model"], "small", "{fit}");
        assert_eq!(fit["chosen"]["reason"], "cheapest", "{fit}");
        // A named model is compared with its own price, and the cheaper one is offered with the
        // saving computed, not asserted.
        assert_eq!(fit["suggestion"]["model"], "small", "{fit}");
        assert!(
            fit["suggestion"]["saving_micros"].as_i64().unwrap() > 0,
            "{fit}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_remembered_never_stops_the_question() {
        let (store, _dear, _cheap) = two_priced_models().await;
        let owner = aerie_store::bootstrap::current_owner(store.pool())
            .await
            .unwrap()
            .user_id
            .to_string();
        aerie_store::model_fit::remember(
            store.pool(),
            aerie_store::model_fit::Scope::User,
            &owner,
            "chat",
            aerie_store::model_fit::Preference::DenyAlways,
        )
        .await
        .unwrap();
        let fit = snapshot(store.pool(), "big", "dear", "chat").await.unwrap();
        assert!(fit["suggestion"].is_null(), "{fit}");
        // The route still answers: the question is silenced, not the picker.
        assert_eq!(fit["chosen"]["model"], "small", "{fit}");
        store.close().await;
    }

    #[tokio::test]
    async fn an_unknown_answer_is_refused_before_anything_is_written() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let owner = aerie_store::bootstrap::current_owner(store.pool())
            .await
            .unwrap()
            .user_id
            .to_string();
        let refused = decide(
            store.pool(),
            br#"{"task_class":"chat","decision":"sometimes"}"#,
        )
        .await;
        assert!(refused.is_err(), "an unknown answer is not stored");
        let remembered = aerie_store::model_fit::preference_for(store.pool(), &owner, None, "chat")
            .await
            .unwrap();
        assert!(remembered.is_none(), "nothing was written");
        store.close().await;
    }
}
