//! The reasoning levels one model supports on one provider.
//!
//! A provider refuses a level its model does not support, and the whole call fails. The row here is
//! the data that lets the hub clamp the level before the request leaves: `levels` is ordered
//! cheapest first, `tool_levels` narrows the set for a call that offers function tools, and
//! `default_level` fills a request that names none. `source` records whether the provider
//! discovered the row or a person set it, because an operator row outranks a discovery.
//!
//! The parser is closed. A level outside [`Level::ALL`] is refused rather than guessed, and a stored
//! list that is not strictly ascending is refused as a corrupt row.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// One reasoning level, cheapest first.
///
/// The order of the variants is the order the levels ascend, so a comparison of two levels is a
/// comparison of their cost. `Max` is Responses-only for the OpenAI families the shipped catalog
/// names, so the catalog leaves it out while the parser still accepts it.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Level {
    /// No reasoning.
    None,
    /// The least reasoning above none.
    Minimal,
    /// Low effort.
    Low,
    /// Medium effort.
    Medium,
    /// High effort.
    High,
    /// Extra-high effort.
    XHigh,
    /// The most effort.
    Max,
}

impl Level {
    /// Every level, cheapest first.
    pub const ALL: [Self; 7] = [
        Self::None,
        Self::Minimal,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::XHigh,
        Self::Max,
    ];

    /// The level as stored and as a person types it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }

    /// Reads one level, or `None` when the text is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "none" => Some(Self::None),
            "minimal" => Some(Self::Minimal),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" => Some(Self::XHigh),
            "max" => Some(Self::Max),
            _ => None,
        }
    }

    /// Reads a comma-separated list, sorts it cheapest first, and removes duplicates.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for an empty list or a word that is not a level.
    pub fn parse_list(text: &str) -> Result<Vec<Self>> {
        let mut levels = Vec::new();
        for word in text.split(',') {
            let word = word.trim();
            if word.is_empty() {
                continue;
            }
            let level = Self::parse(word).ok_or_else(|| {
                AerieError::Invalid(format!(
                    "{word:?} is not a reasoning level; use {}",
                    Self::names()
                ))
            })?;
            levels.push(level);
        }
        if levels.is_empty() {
            return Err(AerieError::Invalid(
                "a reasoning record needs at least one level".to_owned(),
            ));
        }
        levels.sort_unstable();
        levels.dedup();
        Ok(levels)
    }

    /// Every level as text, for a refusal that tells the caller what to use.
    #[must_use]
    pub fn names() -> String {
        Self::ALL
            .iter()
            .map(|level| level.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl std::fmt::Display for Level {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where one row came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    /// The provider's own model list returned the ladder.
    Discovered,
    /// A person set the row, and it outranks a discovery.
    Operator,
}

impl Source {
    /// The source as the schema spells it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Discovered => "discovered",
            Self::Operator => "operator",
        }
    }

    /// Reads a source, or `None` when the text is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "discovered" => Some(Self::Discovered),
            "operator" => Some(Self::Operator),
            _ => None,
        }
    }
}

/// One model's supported reasoning levels on one provider.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    /// The provider's identifier.
    pub provider_id: String,
    /// The model identifier this record describes.
    pub model: String,
    /// The supported levels, cheapest first.
    pub levels: Vec<Level>,
    /// The level a request that names none uses.
    pub default_level: Level,
    /// True when the model always reasons, so `none` must become the lowest supported level.
    pub mandatory: bool,
    /// The levels a call that offers function tools may use, or `None` when tools do not narrow it.
    pub tool_levels: Option<Vec<Level>>,
    /// Where the row came from.
    pub source: Source,
}

/// A record a caller wants to write.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewRecord {
    /// The provider's identifier.
    pub provider_id: String,
    /// The model identifier.
    pub model: String,
    /// The supported levels, cheapest first.
    pub levels: Vec<Level>,
    /// The level a request that names none uses.
    pub default_level: Level,
    /// True when the model always reasons.
    pub mandatory: bool,
    /// The levels tools may use, when tools narrow the set.
    pub tool_levels: Option<Vec<Level>>,
    /// Where the row came from.
    pub source: Source,
}

/// Writes one row, replacing the row for the same provider and model.
///
/// An operator row replaces whatever was there. A discovered row never replaces an operator row,
/// because the operator's override outranks what an endpoint says about itself; it does replace an
/// earlier discovery, so a provider that changes its answer updates the row.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the levels are empty, not ascending, or the default is not
/// one of them, and [`AerieError::Storage`] when the write fails.
pub async fn put(pool: &AnyPool, new: &NewRecord) -> Result<Record> {
    validate(&new.levels, new.default_level, new.tool_levels.as_deref())?;
    let levels_json = serde_json::to_string(
        &new.levels
            .iter()
            .map(|level| level.as_str())
            .collect::<Vec<_>>(),
    )
    .map_err(|e| AerieError::Invalid(format!("the reasoning levels: {e}")))?;
    let tool_levels_json = match &new.tool_levels {
        Some(levels) => Some(
            serde_json::to_string(
                &levels
                    .iter()
                    .map(|level| level.as_str())
                    .collect::<Vec<_>>(),
            )
            .map_err(|e| AerieError::Invalid(format!("the tool reasoning levels: {e}")))?,
        ),
        None => None,
    };
    let now = now_unix();
    let id = uuid::Uuid::new_v4().to_string();
    // An operator write always lands. A discovery lands only over another discovery, so it can
    // never erase a person's override.
    sqlx::query(
        "INSERT INTO provider_model_reasoning \
         (id, provider_id, model, levels_json, default_level, mandatory, tool_levels_json, source, \
          updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
         ON CONFLICT (provider_id, model) DO UPDATE SET \
          levels_json = excluded.levels_json, default_level = excluded.default_level, \
          mandatory = excluded.mandatory, tool_levels_json = excluded.tool_levels_json, \
          source = excluded.source, updated_at = excluded.updated_at \
         WHERE excluded.source = 'operator' OR provider_model_reasoning.source = 'discovered'",
    )
    .bind(&id)
    .bind(&new.provider_id)
    .bind(new.model.trim())
    .bind(&levels_json)
    .bind(new.default_level.as_str())
    .bind(i64::from(u8::from(new.mandatory)))
    .bind(&tool_levels_json)
    .bind(new.source.as_str())
    .bind(now)
    .execute(pool)
    .await?;
    get(pool, &new.provider_id, &new.model)
        .await?
        .ok_or_else(|| AerieError::Storage("the reasoning record was not written".to_owned()))
}

/// Returns one model's record on one provider.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails or the row is corrupt.
pub async fn get(pool: &AnyPool, provider_id: &str, model: &str) -> Result<Option<Record>> {
    let row = sqlx::query(
        "SELECT provider_id, model, levels_json, default_level, mandatory, tool_levels_json, source \
         FROM provider_model_reasoning WHERE provider_id = $1 AND model = $2 LIMIT 1",
    )
    .bind(provider_id)
    .bind(model.trim())
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(row_to_record).transpose()
}

/// Lists every record one provider holds, in model order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails or a row is corrupt.
pub async fn list(pool: &AnyPool, provider_id: &str) -> Result<Vec<Record>> {
    let rows = sqlx::query(
        "SELECT provider_id, model, levels_json, default_level, mandatory, tool_levels_json, source \
         FROM provider_model_reasoning WHERE provider_id = $1 ORDER BY model",
    )
    .bind(provider_id)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_record).collect()
}

/// Removes one model's record from one provider.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the delete fails.
pub async fn remove(pool: &AnyPool, provider_id: &str, model: &str) -> Result<bool> {
    let removed =
        sqlx::query("DELETE FROM provider_model_reasoning WHERE provider_id = $1 AND model = $2")
            .bind(provider_id)
            .bind(model.trim())
            .execute(pool)
            .await?
            .rows_affected();
    Ok(removed > 0)
}

/// Reads the levels out of a stored JSON list, refusing a word the parser does not know.
fn parse_stored(text: &str, column: &str) -> Result<Vec<Level>> {
    let words: Vec<String> = serde_json::from_str(text)
        .map_err(|e| AerieError::Storage(format!("the {column} is not a list: {e}")))?;
    let mut levels = Vec::with_capacity(words.len());
    for word in words {
        levels.push(Level::parse(&word).ok_or_else(|| {
            AerieError::Storage(format!("{word:?} is not a reasoning level in {column}"))
        })?);
    }
    Ok(levels)
}

fn row_to_record(row: &sqlx::any::AnyRow) -> Result<Record> {
    let levels_json: String = row.try_get("levels_json")?;
    let levels = parse_stored(&levels_json, "levels_json")?;
    validate_order(&levels, "levels_json")?;
    let default: String = row.try_get("default_level")?;
    let default_level = Level::parse(&default)
        .ok_or_else(|| AerieError::Storage(format!("{default:?} is not a reasoning level")))?;
    if !levels.contains(&default_level) {
        return Err(AerieError::Storage(format!(
            "the default reasoning level {default_level} is not one the model supports"
        )));
    }
    let tool_levels_json: Option<String> = row.try_get("tool_levels_json")?;
    let tool_levels = match tool_levels_json {
        Some(text) => {
            let levels = parse_stored(&text, "tool_levels_json")?;
            validate_order(&levels, "tool_levels_json")?;
            Some(levels)
        }
        None => None,
    };
    let source: String = row.try_get("source")?;
    let source = Source::parse(&source)
        .ok_or_else(|| AerieError::Storage(format!("{source:?} is not a reasoning source")))?;
    Ok(Record {
        provider_id: row.try_get("provider_id")?,
        model: row.try_get("model")?,
        levels,
        default_level,
        mandatory: row.try_get::<i64, _>("mandatory")? != 0,
        tool_levels,
        source,
    })
}

/// Refuses an empty list or one that is not strictly ascending, cheapest first.
fn validate_order(levels: &[Level], column: &str) -> Result<()> {
    if levels.is_empty() {
        return Err(AerieError::Storage(format!(
            "a reasoning record needs at least one level in {column}"
        )));
    }
    if levels.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(AerieError::Storage(format!(
            "the reasoning levels in {column} are not strictly ascending, cheapest first"
        )));
    }
    Ok(())
}

/// Refuses a list that is empty, out of order, or does not hold its own default.
fn validate(levels: &[Level], default_level: Level, tool_levels: Option<&[Level]>) -> Result<()> {
    if levels.is_empty() {
        return Err(AerieError::Invalid(
            "a reasoning record needs at least one level".to_owned(),
        ));
    }
    if levels.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(AerieError::Invalid(
            "the reasoning levels must be strictly ascending, cheapest first".to_owned(),
        ));
    }
    if !levels.contains(&default_level) {
        return Err(AerieError::Invalid(format!(
            "the default reasoning level {default_level} is not one the model supports"
        )));
    }
    if let Some(tool_levels) = tool_levels {
        if tool_levels.is_empty() {
            return Err(AerieError::Invalid(
                "a tool reasoning list needs at least one level, or no list".to_owned(),
            ));
        }
        if tool_levels.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err(AerieError::Invalid(
                "the tool reasoning levels must be strictly ascending, cheapest first".to_owned(),
            ));
        }
        if let Some(level) = tool_levels.iter().find(|level| !levels.contains(level)) {
            return Err(AerieError::Invalid(format!(
                "the tool reasoning level {level} is not one the model supports"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    async fn fixture() -> (Store, String) {
        let store = Store::open_memory().await.unwrap();
        let id = crate::providers::add(
            store.pool(),
            None,
            "openai",
            crate::providers::Kind::OpenAICompatible,
            crate::providers::ReasoningDialect::OpenAi,
            "https://api.example/v1",
            "sealed",
            &["gpt-5".to_owned()],
        )
        .await
        .unwrap();
        (store, id)
    }

    fn new(provider_id: &str, source: Source) -> NewRecord {
        NewRecord {
            provider_id: provider_id.to_owned(),
            model: "gpt-5".to_owned(),
            levels: vec![Level::Minimal, Level::Low, Level::Medium, Level::High],
            default_level: Level::Medium,
            mandatory: false,
            tool_levels: None,
            source,
        }
    }

    #[test]
    fn the_level_parser_orders_cheapest_first_and_refuses_a_word_it_does_not_know() {
        assert_eq!(
            Level::parse_list("high, none,low, high").unwrap(),
            vec![Level::None, Level::Low, Level::High],
            "the list is sorted cheapest first and deduplicated"
        );
        for level in Level::ALL {
            assert_eq!(
                Level::parse(level.as_str()),
                Some(level),
                "{level} did not round trip"
            );
        }
        let refused = Level::parse_list("high, super").expect_err("a typo was accepted");
        assert!(refused.message().contains("super"), "{refused}");
        assert!(
            Level::parse_list(" , ").is_err(),
            "an empty list was accepted"
        );
        assert_eq!(
            Level::names(),
            "none, minimal, low, medium, high, xhigh, max",
            "a refusal names every level in ascending order"
        );
    }

    #[tokio::test]
    async fn a_record_round_trips_and_a_removed_row_is_gone() {
        let (store, provider_id) = fixture().await;
        let written = put(store.pool(), &new(&provider_id, Source::Operator))
            .await
            .unwrap();
        assert_eq!(written.levels, new(&provider_id, Source::Operator).levels);
        assert_eq!(written.source, Source::Operator);
        let read = get(store.pool(), &provider_id, "gpt-5")
            .await
            .unwrap()
            .expect("the record is there");
        assert_eq!(read, written);
        assert_eq!(list(store.pool(), &provider_id).await.unwrap().len(), 1);
        assert!(remove(store.pool(), &provider_id, "gpt-5").await.unwrap());
        assert!(
            get(store.pool(), &provider_id, "gpt-5")
                .await
                .unwrap()
                .is_none()
        );
        assert!(!remove(store.pool(), &provider_id, "gpt-5").await.unwrap());
        store.close().await;
    }

    #[tokio::test]
    async fn an_operator_row_survives_a_discovery_but_a_discovery_replaces_a_discovery() {
        let (store, provider_id) = fixture().await;
        put(store.pool(), &new(&provider_id, Source::Operator))
            .await
            .unwrap();
        let mut discovered = new(&provider_id, Source::Discovered);
        discovered.levels = vec![Level::Low, Level::High];
        discovered.default_level = Level::Low;
        put(store.pool(), &discovered).await.unwrap();
        let read = get(store.pool(), &provider_id, "gpt-5")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            read.source,
            Source::Operator,
            "a discovery replaced an operator row"
        );
        assert_eq!(read.levels.len(), 4);

        // With the operator row gone, a discovery replaces the earlier discovery.
        remove(store.pool(), &provider_id, "gpt-5").await.unwrap();
        put(store.pool(), &discovered).await.unwrap();
        let mut second = new(&provider_id, Source::Discovered);
        second.levels = vec![Level::None, Level::High];
        second.default_level = Level::None;
        put(store.pool(), &second).await.unwrap();
        let read = get(store.pool(), &provider_id, "gpt-5")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            read.source,
            Source::Discovered,
            "a second discovery did not replace the first"
        );
        assert_eq!(read.levels, vec![Level::None, Level::High]);
        store.close().await;
    }

    #[tokio::test]
    async fn a_bad_record_is_refused_before_it_is_written() {
        let (store, provider_id) = fixture().await;
        let mut out_of_order = new(&provider_id, Source::Operator);
        out_of_order.levels = vec![Level::High, Level::Low];
        assert!(
            put(store.pool(), &out_of_order).await.is_err(),
            "an out-of-order list was accepted"
        );
        let mut bad_default = new(&provider_id, Source::Operator);
        bad_default.default_level = Level::Max;
        assert!(
            put(store.pool(), &bad_default).await.is_err(),
            "a default the model does not support was accepted"
        );
        let mut bad_tool = new(&provider_id, Source::Operator);
        bad_tool.tool_levels = Some(vec![Level::None, Level::Max]);
        assert!(
            put(store.pool(), &bad_tool).await.is_err(),
            "a tool level the model does not support was accepted"
        );
        assert!(
            get(store.pool(), &provider_id, "gpt-5")
                .await
                .unwrap()
                .is_none(),
            "a refused record was written"
        );
        store.close().await;
    }
}
