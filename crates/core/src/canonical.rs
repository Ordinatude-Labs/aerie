//! Canonical JSON.
//!
//! An action hash must not depend on key order, whitespace, or number
//! formatting. This module writes JSON in one fixed form:
//!
//! - object keys sort by their UTF-8 bytes;
//! - no whitespace between tokens;
//! - strings escape only the characters that JSON requires;
//! - integers print in decimal and floats print with the shortest form that
//!   round-trips.
//!
//! A caller hashes the result with SHA-256. See [`crate::hash`].

use serde_json::{Map, Value, json};

use crate::{AerieError, Result};

/// Writes a JSON value in canonical form.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a number cannot be represented. A
/// `serde_json` value never holds a NaN, so the error is a guard.
pub fn to_canonical_bytes(value: &Value) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    write_value(value, &mut out)?;
    Ok(out)
}

/// Writes a JSON value in canonical form and returns it as a string.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a number cannot be represented.
pub fn to_canonical_string(value: &Value) -> Result<String> {
    let bytes = to_canonical_bytes(value)?;
    String::from_utf8(bytes).map_err(|e| AerieError::Internal(format!("canonical utf8: {e}")))
}

/// Returns the SHA-256 hex digest of the canonical form of a value.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a number cannot be represented.
pub fn canonical_sha256_hex(value: &Value) -> Result<String> {
    Ok(crate::hash::sha256_hex(&to_canonical_bytes(value)?))
}

fn write_value(value: &Value, out: &mut Vec<u8>) -> Result<()> {
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                out.extend_from_slice(int.to_string().as_bytes());
            } else if let Some(uint) = number.as_u64() {
                out.extend_from_slice(uint.to_string().as_bytes());
            } else if let Some(float) = number.as_f64() {
                if float.is_finite() {
                    out.extend_from_slice(trim_float(float).as_bytes());
                } else {
                    return Err(AerieError::Invalid("non-finite number".to_owned()));
                }
            } else {
                return Err(AerieError::Invalid("unrepresentable number".to_owned()));
            }
        }
        Value::String(text) => write_string(text, out),
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_value(item, out)?;
            }
            out.push(b']');
        }
        Value::Object(map) => write_object(map, out)?,
    }
    Ok(())
}

fn write_object(map: &Map<String, Value>, out: &mut Vec<u8>) -> Result<()> {
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    out.push(b'{');
    for (index, key) in keys.iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        write_string(key, out);
        out.push(b':');
        match map.get(*key) {
            Some(value) => write_value(value, out)?,
            None => return Err(AerieError::Internal("map key vanished".to_owned())),
        }
    }
    out.push(b'}');
    Ok(())
}

fn write_string(text: &str, out: &mut Vec<u8>) {
    // `serde_json` already writes the minimal escape set for a string.
    let quoted = json!(text).to_string();
    out.extend_from_slice(quoted.as_bytes());
}

fn trim_float(value: f64) -> String {
    let text = value.to_string();
    if text.contains(['.', 'e', 'E']) {
        text
    } else {
        format!("{text}.0")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_sort_and_whitespace_is_gone() {
        let a: Value = serde_json::from_str(r#"{"b":1,"a":{"d":2,"c":3}}"#).unwrap_or(Value::Null);
        let b: Value = serde_json::from_str(r#"{"a":{"c":3,"d":2},"b":1}"#).unwrap_or(Value::Null);
        assert_eq!(
            to_canonical_string(&a).unwrap_or_default(),
            r#"{"a":{"c":3,"d":2},"b":1}"#
        );
        assert_eq!(
            canonical_sha256_hex(&a).unwrap(),
            canonical_sha256_hex(&b).unwrap()
        );
    }

    #[test]
    fn strings_escape_minimally() {
        let value = json!({"cmd":"echo \"hi\"\n"});
        assert_eq!(
            to_canonical_string(&value).unwrap_or_default(),
            r#"{"cmd":"echo \"hi\"\n"}"#
        );
    }

    #[test]
    fn unicode_is_not_escaped() {
        let value = json!({"n": "café"});
        assert_eq!(
            to_canonical_string(&value).unwrap_or_default(),
            "{\"n\":\"café\"}"
        );
    }

    #[test]
    fn floats_round_trip() {
        assert_eq!(trim_float(1.5), "1.5");
        assert_eq!(trim_float(2.0), "2.0");
    }

    #[test]
    fn arrays_keep_order() {
        let value = json!({"a":[3,1,2]});
        assert_eq!(
            to_canonical_string(&value).unwrap_or_default(),
            r#"{"a":[3,1,2]}"#
        );
    }
}
