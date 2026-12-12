//! The reasoning levels a model supports, from data rather than a match in the request builder.
//!
//! Three sources decide one level, in order of authority: an operator row in the store, a row the
//! provider discovered about itself, and the shipped catalog in `data/model_reasoning.json`. A model
//! that none of them names passes the request through unchanged, because the provider is still the
//! authority on a model Aerie does not know.
//!
//! The catalog is versioned data, not code. Its match is the longest case-insensitive model-id
//! prefix, so the more specific family wins, and a new family is a line of JSON rather than a
//! branch in the request builder. It stays conservative: an unsupported level in the catalog is a
//! provider 400, while a missing level only clamps lower.

use std::sync::OnceLock;

use aerie_core::Result;
use aerie_store::provider_model_reasoning::{Level, Record};
use serde::Deserialize;
use sqlx::AnyPool;

/// One family in the shipped catalog.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
struct CatalogEntry {
    /// The model-id prefix, compared without case.
    prefix: String,
    /// The supported levels, cheapest first.
    levels: Vec<String>,
    /// The level a request that names none uses.
    default: String,
    /// True when the model always reasons.
    #[serde(default)]
    mandatory: bool,
    /// The levels a call that offers function tools may use.
    #[serde(default)]
    tool_levels: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct CatalogFile {
    models: Vec<CatalogEntry>,
}

/// One model's ladder, whether it came from the store or the catalog.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Ladder {
    levels: Vec<Level>,
    default_level: Level,
    mandatory: bool,
    tool_levels: Option<Vec<Level>>,
}

/// Parses the shipped catalog, refusing a level the parser does not know.
///
/// # Errors
///
/// Returns a sentence when the JSON is malformed, a level is unknown, or a default is not one of
/// the entry's levels.
fn parse_catalog(text: &str) -> std::result::Result<Vec<CatalogEntry>, String> {
    let file: CatalogFile =
        serde_json::from_str(text).map_err(|e| format!("the reasoning catalog: {e}"))?;
    for entry in &file.models {
        if entry.prefix.trim().is_empty() {
            return Err("a reasoning catalog entry has an empty prefix".to_owned());
        }
        let ladder = ladder_of(entry)?;
        if ladder.levels.is_empty() {
            return Err(format!(
                "the reasoning catalog entry {:?} has no levels",
                entry.prefix
            ));
        }
    }
    Ok(file.models)
}

fn ladder_of(entry: &CatalogEntry) -> std::result::Result<Ladder, String> {
    let levels = parse_levels(&entry.levels, &entry.prefix)?;
    let default_level = Level::parse(&entry.default).ok_or_else(|| {
        format!(
            "the reasoning catalog entry {:?} has the unknown default {:?}",
            entry.prefix, entry.default
        )
    })?;
    if !levels.contains(&default_level) {
        return Err(format!(
            "the reasoning catalog entry {:?} has a default it does not support",
            entry.prefix
        ));
    }
    let tool_levels = match &entry.tool_levels {
        Some(words) => Some(parse_levels(words, &entry.prefix)?),
        None => None,
    };
    Ok(Ladder {
        levels,
        default_level,
        mandatory: entry.mandatory,
        tool_levels,
    })
}

fn parse_levels(words: &[String], prefix: &str) -> std::result::Result<Vec<Level>, String> {
    let mut levels = Vec::with_capacity(words.len());
    for word in words {
        levels.push(Level::parse(word).ok_or_else(|| {
            format!("the reasoning catalog entry {prefix:?} holds the unknown level {word:?}")
        })?);
    }
    if levels.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(format!(
            "the reasoning catalog entry {prefix:?} is not ascending, cheapest first"
        ));
    }
    Ok(levels)
}

fn catalog() -> &'static [CatalogEntry] {
    static CATALOG: OnceLock<Vec<CatalogEntry>> = OnceLock::new();
    // A catalog that cannot be parsed is an empty catalog, which passes every request through
    // rather than stopping the hub. The test asserts the shipped file parses and holds families.
    CATALOG.get_or_init(|| {
        parse_catalog(include_str!("../data/model_reasoning.json")).unwrap_or_default()
    })
}

/// Returns the catalog entry with the longest matching prefix, compared without case.
fn entry_for(model: &str) -> Option<&'static CatalogEntry> {
    let model = model.trim().to_ascii_lowercase();
    catalog()
        .iter()
        .filter(|entry| model.starts_with(&entry.prefix.to_ascii_lowercase()))
        .max_by_key(|entry| entry.prefix.len())
}

/// Clamps a requested level to the levels one model supports.
///
/// An empty request omits the key, so the provider's own default applies. A supported level passes.
/// A level above the top clamps down to the highest level below it, and a level below the bottom
/// uses the lowest supported level. A request for `none` on a mandatory model uses the lowest
/// supported level. An unknown word uses the record's default level rather than reaching the
/// provider as a refusal.
fn clamp(ladder: &Ladder, requested: Option<&str>, tools: bool) -> Option<Level> {
    let levels = if tools {
        ladder.tool_levels.as_deref().unwrap_or(&ladder.levels)
    } else {
        &ladder.levels
    };
    if levels.is_empty() {
        return None;
    }
    let Some(text) = requested.map(str::trim).filter(|level| !level.is_empty()) else {
        // An empty request is the provider's own default: the key is omitted.
        return None;
    };
    let asked = Level::parse(text).unwrap_or(ladder.default_level);
    if asked == Level::None && ladder.mandatory {
        return Some(levels[0]);
    }
    if levels.contains(&asked) {
        return Some(asked);
    }
    Some(
        levels
            .iter()
            .rev()
            .find(|level| **level < asked)
            .copied()
            .unwrap_or(levels[0]),
    )
}

/// Returns the level to send for one model call, or `None` to omit the key.
///
/// The precedence is operator, then discovered, then the shipped catalog, then pass-through. A
/// model with no record in any source keeps the level the caller asked for, because an unknown
/// model is not a reason to change a request.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the record cannot be read or is corrupt.
pub async fn resolve(
    pool: &AnyPool,
    provider_id: &str,
    model: &str,
    requested: Option<&str>,
    tools: bool,
) -> Result<Option<String>> {
    let record = aerie_store::provider_model_reasoning::get(pool, provider_id, model).await?;
    if let Some(record) = record {
        return Ok(clamp(&ladder_of_record(&record), requested, tools).map(level_text));
    }
    if let Some(entry) = entry_for(model) {
        let Ok(ladder) = ladder_of(entry) else {
            return Ok(requested
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned));
        };
        return Ok(clamp(&ladder, requested, tools).map(level_text));
    }
    Ok(requested
        .map(str::trim)
        .filter(|level| !level.is_empty())
        .map(str::to_owned))
}

fn ladder_of_record(record: &Record) -> Ladder {
    Ladder {
        levels: record.levels.clone(),
        default_level: record.default_level,
        mandatory: record.mandatory,
        tool_levels: record.tool_levels.clone(),
    }
}

fn level_text(level: Level) -> String {
    level.as_str().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    fn ladder(levels: &[Level], default_level: Level, mandatory: bool) -> Ladder {
        Ladder {
            levels: levels.to_vec(),
            default_level,
            mandatory,
            tool_levels: None,
        }
    }

    #[test]
    fn the_shipped_catalog_parses_and_names_the_openai_families() {
        let catalog = catalog();
        assert!(
            catalog.len() >= 15,
            "the catalog holds too few families: {}",
            catalog.len()
        );
        assert_eq!(
            entry_for("gpt-5-pro").unwrap().prefix,
            "gpt-5-pro",
            "gpt-5-pro matched a shorter family"
        );
        assert_eq!(
            entry_for("gpt-5.2-pro-2026-01-01").unwrap().prefix,
            "gpt-5.2-pro",
            "a dated model id lost its family"
        );
        assert_eq!(entry_for("gpt-5.4").unwrap().prefix, "gpt-5.4");
        assert_eq!(entry_for("GPT-5.6").unwrap().prefix, "gpt-5.6");
        assert_eq!(entry_for("o3-mini").unwrap().prefix, "o3");
        assert_eq!(
            entry_for("some-other-model"),
            None,
            "an unknown model matched the catalog"
        );
    }

    #[test]
    fn the_catalog_has_the_levels_the_documentation_names() {
        let check = |model: &str, expected: &[Level]| {
            let entry = entry_for(model).expect(model);
            assert_eq!(ladder_of(entry).unwrap().levels, expected, "{model}");
        };
        check("gpt-5-pro", &[Level::High]);
        check("o1", &[Level::Low, Level::Medium, Level::High]);
        check("o4-mini", &[Level::Low, Level::Medium, Level::High]);
        check(
            "gpt-5",
            &[Level::Minimal, Level::Low, Level::Medium, Level::High],
        );
        check(
            "gpt-5-mini",
            &[Level::Minimal, Level::Low, Level::Medium, Level::High],
        );
        check("gpt-5-codex", &[Level::Low, Level::Medium, Level::High]);
        check(
            "gpt-5.1",
            &[Level::None, Level::Low, Level::Medium, Level::High],
        );
        check(
            "gpt-5.1-codex-max",
            &[
                Level::None,
                Level::Low,
                Level::Medium,
                Level::High,
                Level::XHigh,
            ],
        );
        check(
            "gpt-5.2",
            &[
                Level::None,
                Level::Low,
                Level::Medium,
                Level::High,
                Level::XHigh,
            ],
        );
        check(
            "gpt-5.6",
            &[
                Level::None,
                Level::Low,
                Level::Medium,
                Level::High,
                Level::XHigh,
            ],
        );
        check("gpt-5.2-pro", &[Level::Medium, Level::High, Level::XHigh]);
        check("gpt-5.2-chat-latest", &[Level::Medium]);
        assert!(
            !ladder_of(entry_for("gpt-5.2").unwrap())
                .unwrap()
                .levels
                .contains(&Level::Max),
            "max is Responses-only for these families"
        );
    }

    #[test]
    fn the_gpt_5_6_family_narrows_to_none_when_tools_are_offered() {
        let entry = entry_for("gpt-5.6").unwrap();
        let ladder = ladder_of(entry).unwrap();
        assert_eq!(
            clamp(&ladder, Some("high"), true),
            Some(Level::None),
            "a tool call to gpt-5.6 kept a level Chat Completions refuses"
        );
        assert_eq!(
            clamp(&ladder, Some("high"), false),
            Some(Level::High),
            "a call without tools lost the high level"
        );
    }

    #[test]
    fn the_clamp_cases_are_the_five_the_design_names() {
        let value = ladder(
            &[Level::Low, Level::Medium, Level::High],
            Level::Medium,
            false,
        );
        assert_eq!(
            clamp(&value, Some("medium"), false),
            Some(Level::Medium),
            "a supported level did not pass"
        );
        assert_eq!(
            clamp(&value, Some("xhigh"), false),
            Some(Level::High),
            "a level above the top did not clamp down"
        );
        assert_eq!(
            clamp(&value, Some("minimal"), false),
            Some(Level::Low),
            "a level below the bottom did not use the lowest"
        );
        assert_eq!(
            clamp(&value, Some("none"), false),
            Some(Level::Low),
            "none without mandatory did not clamp to the lowest"
        );
        let mandatory = ladder(
            &[Level::Low, Level::Medium, Level::High],
            Level::Medium,
            true,
        );
        assert_eq!(
            clamp(&mandatory, Some("none"), false),
            Some(Level::Low),
            "none on a mandatory model did not use the lowest supported level"
        );
        let none = ladder(&[], Level::None, false);
        assert_eq!(
            clamp(&none, Some("high"), false),
            None,
            "a model with no levels did not omit the key"
        );
        let tools = Ladder {
            levels: vec![Level::None, Level::Low, Level::High],
            default_level: Level::Low,
            mandatory: false,
            tool_levels: Some(vec![Level::None, Level::Low]),
        };
        assert_eq!(
            clamp(&tools, Some("high"), true),
            Some(Level::Low),
            "tools did not clamp within tool_levels"
        );
        assert_eq!(
            clamp(&tools, Some("high"), false),
            Some(Level::High),
            "a call without tools was clamped by tool_levels"
        );
        assert_eq!(
            clamp(&value, Some("nonsense"), false),
            Some(Level::Medium),
            "an unknown word did not use the record's default"
        );
        assert_eq!(
            clamp(&value, None, false),
            None,
            "an empty request did not omit the key"
        );
        assert_eq!(
            clamp(&value, Some(""), false),
            None,
            "a blank request did not omit the key"
        );
    }

    #[tokio::test]
    async fn precedence_is_operator_then_discovered_then_catalog_then_pass_through() {
        let store = Store::open_memory().await.unwrap();
        let provider_id = aerie_store::providers::add(
            store.pool(),
            None,
            "openai",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            "https://api.example/v1",
            "sealed",
            &["gpt-5".to_owned()],
        )
        .await
        .unwrap();

        // Catalog: gpt-5 supports minimal through high.
        assert_eq!(
            resolve(store.pool(), &provider_id, "gpt-5", Some("xhigh"), false)
                .await
                .unwrap()
                .as_deref(),
            Some("high"),
            "the catalog did not clamp"
        );

        // Discovery: gpt-5 over this provider supports low and medium only.
        aerie_store::provider_model_reasoning::put(
            store.pool(),
            &aerie_store::provider_model_reasoning::NewRecord {
                provider_id: provider_id.clone(),
                model: "gpt-5".to_owned(),
                levels: vec![Level::Low, Level::Medium],
                default_level: Level::Low,
                mandatory: false,
                tool_levels: None,
                source: aerie_store::provider_model_reasoning::Source::Discovered,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            resolve(store.pool(), &provider_id, "gpt-5", Some("high"), false)
                .await
                .unwrap()
                .as_deref(),
            Some("medium"),
            "discovery did not outrank the catalog"
        );

        // Operator: high only.
        aerie_store::provider_model_reasoning::put(
            store.pool(),
            &aerie_store::provider_model_reasoning::NewRecord {
                provider_id: provider_id.clone(),
                model: "gpt-5".to_owned(),
                levels: vec![Level::High],
                default_level: Level::High,
                mandatory: true,
                tool_levels: None,
                source: aerie_store::provider_model_reasoning::Source::Operator,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            resolve(store.pool(), &provider_id, "gpt-5", Some("low"), false)
                .await
                .unwrap()
                .as_deref(),
            Some("high"),
            "the operator row did not outrank discovery"
        );

        // An unknown model passes a request through unchanged.
        assert_eq!(
            resolve(
                store.pool(),
                &provider_id,
                "mystery-model",
                Some("xhigh"),
                false
            )
            .await
            .unwrap()
            .as_deref(),
            Some("xhigh"),
            "an unknown model did not pass through"
        );
        assert_eq!(
            resolve(store.pool(), &provider_id, "mystery-model", None, false)
                .await
                .unwrap(),
            None,
            "an unknown model invented a level"
        );
        store.close().await;
    }
}
