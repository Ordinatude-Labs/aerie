//! How much of a conversation's context is used, and what to do when it fills.
//!
//! A conversation that grows past the model's window is either compacted or it fails. This module
//! gives the three things the design asks for: a usage meter, a suggestion at seventy percent, a
//! forced compaction at ninety, and a record a person can review. The record is arithmetic — what
//! was dropped, what was kept, and the focus hint — and not a model-written summary, because a
//! summary written by a model costs the call it is trying to save and cannot be reviewed without
//! another one.
//!
//! # Where the numbers come from
//!
//! The token estimate is the rule the router uses: four bytes to a token, rounded up. It is an
//! estimate, and the record keeps the estimate it used, so a later reader can tell what the
//! decision was made on.
//!
//! # What a compaction keeps
//!
//! The first turn when it is a system prompt, because that is the instruction the conversation
//! runs under, and the newest turns that fit. Everything between them is dropped and counted. A
//! focus hint is kept with the record: the person is saying what the conversation is *about*, and
//! that is the one thing arithmetic cannot recover.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// The share of the window at which a compaction is suggested, in percent.
pub const SUGGEST_PERCENT: i64 = 70;

/// The share at which a compaction is required, in percent.
pub const FORCE_PERCENT: i64 = 90;

/// What a person should do about the context.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Advice {
    /// There is room.
    Fine,
    /// There is room, and it is worth compacting soon.
    Suggest,
    /// The next turn may not fit.
    Must,
}

impl Advice {
    /// The advice as the command line and the audit row spell it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fine => "fine",
            Self::Suggest => "suggest",
            Self::Must => "must",
        }
    }
}

/// Why a compaction happened.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    /// The person accepted a suggestion.
    Suggested,
    /// The context reached the limit.
    Forced,
    /// Somebody asked.
    Manual,
}

impl Decision {
    /// The decision as stored.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Suggested => "suggested",
            Self::Forced => "forced",
            Self::Manual => "manual",
        }
    }

    /// Parses a stored value.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::Suggested, Self::Forced, Self::Manual]
            .into_iter()
            .find(|decision| decision.as_str() == text.trim())
    }
}

/// One message, as the context is measured and kept.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Turn {
    /// `system`, `user`, or `assistant`.
    pub role: String,
    /// What was said.
    pub content: String,
}

impl Turn {
    /// Builds one turn.
    #[must_use]
    pub fn new(role: &str, content: &str) -> Self {
        Self {
            role: role.to_owned(),
            content: content.to_owned(),
        }
    }

    /// The tokens this turn is estimated at.
    #[must_use]
    pub fn tokens(&self) -> i64 {
        crate::routing::limits_for(&self.content).input_tokens
    }
}

/// Returns the estimated size of a conversation in tokens.
#[must_use]
pub fn tokens(turns: &[Turn]) -> i64 {
    turns
        .iter()
        .map(Turn::tokens)
        .fold(0_i64, |total, tokens| total.saturating_add(tokens))
}

/// Returns what to do about a context of `used` tokens against a window of `window`.
///
/// A window of zero or less means nobody has said how large the model's context is, and the answer
/// is [`Advice::Fine`]: a meter with no scale is not a reason to compact.
#[must_use]
pub fn advice(used: i64, window: i64) -> Advice {
    if window <= 0 || used < 0 {
        return Advice::Fine;
    }
    let percent = used.saturating_mul(100).saturating_div(window);
    if percent >= FORCE_PERCENT {
        Advice::Must
    } else if percent >= SUGGEST_PERCENT {
        Advice::Suggest
    } else {
        Advice::Fine
    }
}

/// What a compaction kept, dropped, and why.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Compaction {
    /// The turns that remain.
    pub kept: Vec<Turn>,
    /// How many turns were dropped.
    pub dropped: usize,
    /// The estimated tokens before.
    pub tokens_before: i64,
    /// The estimated tokens the kept turns come to.
    pub tokens_after: i64,
    /// The focus hint the person gave, if any.
    pub focus_hint: Option<String>,
}

impl Compaction {
    /// The record as it is stored: counts and the retained range, never the dropped text.
    #[must_use]
    pub fn summary(&self) -> serde_json::Value {
        serde_json::json!({
            "dropped": self.dropped,
            "tokens_before": self.tokens_before,
            "tokens_after": self.tokens_after,
            "focus_hint": self.focus_hint,
            "kept_roles": self.kept.iter().map(|turn| turn.role.clone()).collect::<Vec<_>>(),
        })
    }
}

/// Compacts a conversation to fit `budget` tokens, keeping the newest turns that fit.
///
/// The first turn is kept when it is a system prompt: it is the instruction the conversation runs
/// under, and dropping it would change the answer rather than shorten it. A conversation whose
/// newest turn alone exceeds the budget keeps that turn anyway — a turn is never split, and
/// refusing to keep the question a person just asked is not a compaction.
#[must_use]
pub fn compact(turns: &[Turn], budget: i64, focus_hint: Option<&str>) -> Compaction {
    let before = tokens(turns);
    let mut kept: Vec<Turn> = Vec::new();
    let mut used = 0_i64;
    // Newest first, so the budget is spent on what the conversation is about now.
    for turn in turns.iter().rev() {
        let cost = turn.tokens();
        if !kept.is_empty() && used.saturating_add(cost) > budget {
            break;
        }
        used = used.saturating_add(cost);
        kept.push(turn.clone());
    }
    kept.reverse();
    // A leading system prompt is restored after the budget is spent: it is not news, and it is not
    // negotiable.
    if let Some(first) = turns.first()
        && first.role == "system"
        && !kept.iter().any(|turn| turn.content == first.content)
    {
        used = used.saturating_add(first.tokens());
        kept.insert(0, first.clone());
    }
    let dropped = turns.len() - kept.len();
    Compaction {
        tokens_before: before,
        tokens_after: used,
        dropped,
        kept,
        focus_hint: focus_hint.map(str::to_owned),
    }
}

/// Records one compaction and returns its identifier.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the conversation is not named, and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn record(
    pool: &AnyPool,
    conversation_id: &str,
    decision: Decision,
    compaction: &Compaction,
) -> Result<String> {
    let conversation_id = conversation_id.trim();
    if conversation_id.is_empty() {
        return Err(AerieError::Invalid(
            "a compaction belongs to a conversation".to_owned(),
        ));
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO context_compactions \
         (id, conversation_id, decision, focus_hint, tokens_before, tokens_after, summary_json, \
          created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(&id)
    .bind(conversation_id)
    .bind(decision.as_str())
    .bind(compaction.focus_hint.as_deref())
    .bind(compaction.tokens_before)
    .bind(compaction.tokens_after)
    .bind(
        serde_json::to_string(&compaction.summary())
            .unwrap_or_else(|_| "{\"dropped\":0}".to_owned()),
    )
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(id)
}

/// One recorded compaction, as a reader sees it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recorded {
    /// When it happened.
    pub created_at: i64,
    /// Why.
    pub decision: String,
    /// The focus hint the person gave.
    pub focus_hint: Option<String>,
    /// The estimate before.
    pub tokens_before: i64,
    /// The estimate after.
    pub tokens_after: i64,
    /// The stored summary, as text.
    pub summary: String,
}

/// Returns the compactions of one conversation, newest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn history(pool: &AnyPool, conversation_id: &str, limit: i64) -> Result<Vec<Recorded>> {
    let rows = sqlx::query(
        "SELECT created_at, decision, focus_hint, tokens_before, tokens_after, summary_json \
         FROM context_compactions WHERE conversation_id = $1 \
         ORDER BY created_at DESC, id DESC LIMIT $2",
    )
    .bind(conversation_id)
    .bind(limit.clamp(1, 200))
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(Recorded {
                created_at: row.try_get("created_at")?,
                decision: row.try_get("decision")?,
                focus_hint: row.try_get("focus_hint")?,
                tokens_before: row.try_get("tokens_before")?,
                tokens_after: row.try_get("tokens_after")?,
                summary: row.try_get("summary_json")?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conversation() -> Vec<Turn> {
        // Twenty turns of four thousand characters, which is a thousand tokens each.
        (0..20)
            .map(|index| {
                Turn::new(
                    if index % 2 == 0 { "user" } else { "assistant" },
                    &format!("{}{index}", "x".repeat(3_995)),
                )
            })
            .collect()
    }

    #[test]
    fn the_meter_names_the_threshold_it_crossed() {
        assert_eq!(advice(0, 1_000), Advice::Fine);
        assert_eq!(advice(699, 1_000), Advice::Fine);
        assert_eq!(advice(700, 1_000), Advice::Suggest);
        assert_eq!(advice(899, 1_000), Advice::Suggest);
        assert_eq!(advice(900, 1_000), Advice::Must);
        // A window nobody stated is not a scale, so there is nothing to advise.
        assert_eq!(advice(10_000, 0), Advice::Fine);
    }

    #[test]
    fn a_compaction_keeps_the_newest_turns_that_fit_and_counts_the_rest() {
        let turns = conversation();
        assert_eq!(tokens(&turns), 19_980);
        let compaction = compact(&turns, 5_000, Some("the failing test"));
        assert_eq!(compaction.tokens_before, 19_980);
        assert!(compaction.tokens_after <= 5_000, "{compaction:?}");
        assert_eq!(compaction.kept.len(), 5);
        assert_eq!(compaction.dropped, 15);
        // The newest turn is what the conversation is about now, so it survives.
        assert_eq!(
            compaction.kept.last().map(|turn| turn.content.as_str()),
            turns.last().map(|turn| turn.content.as_str())
        );
        assert_eq!(compaction.focus_hint.as_deref(), Some("the failing test"));
        let summary = compaction.summary();
        assert_eq!(summary["dropped"], 15);
        assert!(
            summary.get("kept_roles").is_some(),
            "the summary says what it kept"
        );
    }

    #[test]
    fn a_system_prompt_survives_a_compaction_that_cannot_hold_it() {
        let mut turns = vec![Turn::new("system", &"s".repeat(8_000))];
        turns.extend(conversation());
        // A budget far below the system prompt: it is kept anyway, because it is the instruction
        // the conversation runs under and not a message that can be forgotten.
        let compaction = compact(&turns, 1_000, None);
        assert_eq!(
            compaction.kept.first().map(|turn| turn.role.as_str()),
            Some("system")
        );
        assert!(compaction.dropped > 0);
        // One turn always survives, even when it alone is over budget: a turn is never split.
        let huge = vec![Turn::new("user", &"y".repeat(40_000))];
        let compaction = compact(&huge, 10, None);
        assert_eq!(compaction.kept.len(), 1);
        assert_eq!(compaction.dropped, 0);
    }

    #[tokio::test]
    async fn a_recorded_compaction_is_read_back_with_its_reason_and_history() {
        let store = crate::Store::open_memory().await.unwrap();
        let compaction = compact(&conversation(), 3_000, Some("the release"));
        let id = record(store.pool(), "conv-1", Decision::Forced, &compaction)
            .await
            .unwrap();
        assert!(!id.is_empty());
        let rows = history(store.pool(), "conv-1", 10).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].decision, "forced");
        assert_eq!(rows[0].focus_hint.as_deref(), Some("the release"));
        assert_eq!(rows[0].tokens_before, 19_980);
        assert_eq!(Decision::parse(&rows[0].decision), Some(Decision::Forced));

        // A compaction with no conversation is refused rather than stored under an empty key.
        let refused = record(store.pool(), "  ", Decision::Manual, &compaction)
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "invalid");
        // And another conversation does not see it.
        assert!(
            history(store.pool(), "conv-2", 10)
                .await
                .unwrap()
                .is_empty()
        );
        store.close().await;
    }
}
