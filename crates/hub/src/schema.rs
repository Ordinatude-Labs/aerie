//! JSON Schema validation for a connector's response and a subtask's output.
//!
//! ADR 0061 makes draft 2020-12 the schema dialect and the `jsonschema` crate the validator. One
//! module owns the rule so a connector and a subtask cannot drift into two subsets again.
//!
//! Three facts are code here:
//!
//!   * **A schema is checked when it is written.** [`validate_schema`] parses the document and
//!     compiles it with draft 2020-12, so a typo is a sentence at the desk rather than a failed
//!     request later.
//!   * **A value is checked before it is stored.** [`check`] compiles the schema and validates the
//!     response or the subtask's answer against it.
//!   * **An empty schema accepts.** An empty string and `{}` both mean "no check", which is how a
//!     connector or a subtask says it has no shape to promise.
//!
//! A `$ref` to another document is not fetched. The hub has no reason to read a schema from the
//! network, and a schema that needs one is refused at write time. A local `$ref` in `$defs` works.

use aerie_core::{AerieError, Result};
use serde_json::Value;

/// The JSON Schema draft this module validates against.
pub const DRAFT: &str = "2020-12";

/// Checks that a schema is a valid draft 2020-12 document.
///
/// An empty or whitespace-only string is valid and checks nothing. A schema that is not JSON is a
/// [`AerieError::Config`] that says so, and a JSON document that is not a valid schema is a
/// different [`AerieError::Config`] with the validator's reason. Both are refused when a connector
/// or an adapter is written, so the typo never becomes a failed call.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the text is not JSON or the document is not a valid schema of
/// draft 2020-12.
pub fn validate_schema(schema: &str) -> Result<()> {
    match parse_schema(schema)? {
        Some(schema) => compile(&schema).map(|_| ()),
        None => Ok(()),
    }
}

/// Checks a JSON text against a schema, as a connector does with a response body.
///
/// An empty schema accepts any text, including text that is not JSON, because the connector promised
/// no shape. A non-empty schema needs the body to be JSON and to match; a body that is not JSON is a
/// distinct [`AerieError::Protocol`] sentence from a body that is JSON and does not match.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the schema itself is malformed, and [`AerieError::Protocol`]
/// when the body is not JSON or does not match. The mismatch names the path that failed, such as
/// `$.items[0].id`.
pub fn check(schema: &str, body: &str) -> Result<()> {
    let Some(schema) = parse_schema(schema)? else {
        return Ok(());
    };
    let validator = compile(&schema)?;
    let body: Value = serde_json::from_str(body).map_err(|error| {
        AerieError::Protocol(format!(
            "the other system did not answer with JSON, and the connector has a response schema: \
             {error}"
        ))
    })?;
    validator.validate(&body).map_err(|error| {
        AerieError::Protocol(format!(
            "the answer at {} does not match the connector's response schema: {error}",
            path_of(error.instance_path().as_str())
        ))
    })
}

/// Returns true when a parsed value matches a parsed schema.
///
/// This is the subtask path, where the answer and the schema are already JSON values. An invalid
/// schema accepts nothing: a subtask with a malformed schema fails its check rather than passing
/// every answer.
#[must_use]
pub fn matches(value: &Value, schema: &Value) -> bool {
    compile(schema).is_ok_and(|validator| validator.is_valid(value))
}

/// Parses a schema text, or answers `None` for an empty one.
fn parse_schema(schema: &str) -> Result<Option<Value>> {
    let schema = schema.trim();
    if schema.is_empty() {
        return Ok(None);
    }
    serde_json::from_str(schema)
        .map(Some)
        .map_err(|error| AerieError::Config(format!("the response schema is not JSON: {error}")))
}

/// Compiles a parsed schema with draft 2020-12 and one sentence for every refusal.
fn compile(schema: &Value) -> Result<jsonschema::Validator> {
    if let Some(draft) = schema.get("$schema").and_then(Value::as_str)
        && !DRAFT_URIS.contains(&draft)
    {
        return Err(AerieError::Config(format!(
            "the response schema names the draft {draft:?}; this build validates draft {DRAFT} \
             only, so remove `$schema` or name the {DRAFT} schema"
        )));
    }
    jsonschema::draft202012::new(schema).map_err(|error| {
        AerieError::Config(format!(
            "the response schema is not a valid JSON Schema (draft {DRAFT}): {error}"
        ))
    })
}

/// The `$schema` spellings that mean draft 2020-12.
const DRAFT_URIS: [&str; 4] = [
    "https://json-schema.org/draft/2020-12/schema",
    "https://json-schema.org/draft/2020-12/schema#",
    "http://json-schema.org/draft/2020-12/schema",
    "http://json-schema.org/draft/2020-12/schema#",
];

/// Turns a JSON pointer into the `$.items[0].id` form the guide uses.
fn path_of(pointer: &str) -> String {
    let mut path = String::from("$");
    for segment in pointer.split('/').filter(|segment| !segment.is_empty()) {
        if segment.parse::<usize>().is_ok() {
            path.push('[');
            path.push_str(segment);
            path.push(']');
        } else {
            path.push('.');
            path.push_str(&segment.replace("~1", "/").replace("~0", "~"));
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_valid_instance_passes() {
        let schema =
            r#"{"type":"object","required":["id"],"properties":{"id":{"type":"integer"}}}"#;
        assert!(check(schema, r#"{"id":7}"#).is_ok());
    }

    #[test]
    fn a_missing_required_key_fails_and_the_sentence_names_it() {
        let schema = r#"{"type":"object","required":["id"]}"#;
        let refused = check(schema, r#"{"number":7}"#).unwrap_err();
        assert!(refused.message().contains("id"), "{}", refused.message());
    }

    #[test]
    fn a_wrong_type_fails_and_the_sentence_names_the_path() {
        let schema = r#"{"type":"object","properties":{"id":{"type":"integer"}}}"#;
        let refused = check(schema, r#"{"id":"seven"}"#).unwrap_err();
        assert!(refused.message().contains("$.id"), "{}", refused.message());
    }

    #[test]
    fn a_nested_object_and_an_array_item_are_checked() {
        let schema = r#"{"type":"object","properties":{"items":{"type":"array","items":{"type":"object","required":["id"],"properties":{"id":{"type":"integer"}}}}}}"#;
        assert!(check(schema, r#"{"items":[{"id":1},{"id":2}]}"#).is_ok());
        let refused = check(schema, r#"{"items":[{"id":1},{"number":2}]}"#).unwrap_err();
        assert!(
            refused.message().contains("$.items[1]"),
            "{}",
            refused.message()
        );
        let wrong_type = check(schema, r#"{"items":[{"id":"one"}]}"#).unwrap_err();
        assert!(
            wrong_type.message().contains("$.items[0].id"),
            "{}",
            wrong_type.message()
        );
    }

    #[test]
    fn an_empty_schema_accepts_everything() {
        // An empty text is "no check": the body need not even be JSON.
        assert!(check("", "not json at all").is_ok());
        assert!(check("   ", "<html>").is_ok());
        // An empty object schema accepts every JSON value, as the draft says.
        assert!(check("{}", "anything at all").is_err());
        assert!(check("{}", r#"{"anything":true}"#).is_ok());
        assert!(check("{}", "42").is_ok());
        assert!(validate_schema("").is_ok());
        assert!(validate_schema("{}").is_ok());
    }

    #[test]
    fn a_malformed_schema_and_a_mismatch_have_distinct_sentences() {
        let not_json = validate_schema("{not json").unwrap_err();
        assert!(
            not_json.message().contains("not JSON"),
            "{}",
            not_json.message()
        );
        let invalid = validate_schema(r#"{"type":"rumour"}"#).unwrap_err();
        assert!(
            invalid.message().contains("not a valid JSON Schema"),
            "{}",
            invalid.message()
        );
        assert!(
            invalid.message().contains(DRAFT),
            "the refusal names the draft: {}",
            invalid.message()
        );
        let mismatch = check(r#"{"type":"object"}"#, "[]").unwrap_err();
        assert!(
            mismatch.message().contains("does not match"),
            "{}",
            mismatch.message()
        );
        assert_ne!(invalid.message(), mismatch.message());
    }

    #[test]
    fn a_malformed_schema_is_refused_at_write_time() {
        for schema in [
            r#"{"type":"rumour"}"#,
            r#"{"type":7}"#,
            r#"{"required":"id"}"#,
            r#"{"properties":[]}"#,
            r#"{"items":[]}"#,
            r#"[]"#,
        ] {
            assert!(
                validate_schema(schema).is_err(),
                "{schema} was accepted as a schema"
            );
        }
        assert!(
            validate_schema(r#"{"type":"object","properties":{"x":{"type":"string"}}}"#).is_ok()
        );
        // Another draft is named rather than silently read as 2020-12.
        let other = validate_schema(
            r#"{"$schema":"http://json-schema.org/draft-07/schema#","type":"object"}"#,
        )
        .unwrap_err();
        assert!(
            other.message().contains("draft 2020-12"),
            "{}",
            other.message()
        );
        assert!(
            validate_schema(
                r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object"}"#
            )
            .is_ok()
        );
    }

    #[test]
    fn the_full_draft_is_used_not_a_subset() {
        // Keywords the old hand-rolled check ignored now decide the answer.
        assert!(check(r#"{"enum":["a","b"]}"#, "\"c\"").is_err());
        assert!(check(r#"{"minimum":5}"#, "3").is_err());
        assert!(check(r#"{"type":"string","minLength":3}"#, "\"ab\"").is_err());
        assert!(
            check(
                r#"{"additionalProperties":false,"properties":{"id":{}}}"#,
                r#"{"id":1,"extra":2}"#
            )
            .is_err()
        );
        assert!(
            check(
                r#"{"allOf":[{"type":"object"},{"required":["id"]}]}"#,
                r#"{"id":1}"#
            )
            .is_ok()
        );
        // A local reference in `$defs` resolves without a network fetch.
        assert!(
            check(
                r##"{"$defs":{"id":{"type":"integer"}},"properties":{"id":{"$ref":"#/$defs/id"}}}"##,
                r#"{"id":1}"#
            )
            .is_ok()
        );
        assert!(
            check(
                r##"{"$defs":{"id":{"type":"integer"}},"properties":{"id":{"$ref":"#/$defs/id"}}}"##,
                r#"{"id":"one"}"#
            )
            .is_err()
        );
    }

    #[test]
    fn matches_is_the_subtask_check() {
        let schema = serde_json::json!({
            "type": "object",
            "required": ["answer"],
            "properties": {"answer": {"type": "string"}}
        });
        assert!(matches(&serde_json::json!({"answer": "yes"}), &schema));
        assert!(!matches(&serde_json::json!({"answer": 3}), &schema));
        assert!(matches(
            &serde_json::json!("anything"),
            &serde_json::json!({})
        ));
        assert!(!matches(
            &serde_json::json!("anything"),
            &serde_json::json!({"type": "rumour"})
        ));
    }
}
