//! JSON as a way to write [`Value`]s, for the HTTP layer.
//!
//! JSON has no bytes, timestamps or durations. Bytes are written as an object
//! with exactly one key, `{"$bytes": "<base64>"}` (standard alphabet, padded).
//! A number is an `Int` if JSON wrote it as an integer that fits `i64` (`1`,
//! not `1.0`) and a `Float` otherwise; the typed side accepts either where a
//! whole number is meant (see "Numbers are loose" in the spec).
//!
//! Only JSON to `Value` exists for now.

use std::collections::BTreeMap;

use base64::{Engine, engine::general_purpose::STANDARD};
use tanuki_protocol::Value;

/// The key of the bytes object.
const BYTES_KEY: &str = "$bytes";

#[derive(Debug, thiserror::Error)]
pub enum JsonError {
    #[error("invalid base64 in `{BYTES_KEY}`: {0}")]
    Base64(#[from] base64::DecodeError),
    #[error("`{BYTES_KEY}` must be a string")]
    BytesNotString,
}

/// Converts parsed JSON into a [`Value`].
pub fn from_json(json: serde_json::Value) -> Result<Value, JsonError> {
    use serde_json::Value as Json;
    Ok(match json {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Bool(b),
        Json::Number(number) => match number.as_i64() {
            Some(int) => Value::Int(int),
            // Without `arbitrary_precision` every number has an `f64`.
            None => Value::Float(number.as_f64().unwrap_or(f64::NAN)),
        },
        Json::String(s) => Value::String(s),
        Json::Array(items) => {
            Value::List(items.into_iter().map(from_json).collect::<Result<_, _>>()?)
        }
        Json::Object(mut map) => {
            if map.len() == 1 && map.contains_key(BYTES_KEY) {
                match map.remove(BYTES_KEY) {
                    Some(Json::String(encoded)) => Value::Bytes(STANDARD.decode(encoded)?),
                    _ => return Err(JsonError::BytesNotString),
                }
            } else {
                Value::Map(
                    map.into_iter()
                        .map(|(key, value)| Ok((key, from_json(value)?)))
                        .collect::<Result<BTreeMap<_, _>, JsonError>>()?,
                )
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn scalars_and_containers_map_one_to_one() {
        let value = from_json(json!({"a": [null, true, "x"], "b": {}})).unwrap();
        assert_eq!(
            value,
            Value::from_iter([
                (
                    "a",
                    Value::List(vec![Value::Null, Value::Bool(true), "x".into()])
                ),
                ("b", Value::Map(BTreeMap::new())),
            ])
        );
    }

    #[test]
    fn integers_are_int_and_everything_else_float() {
        let parse = |text: &str| from_json(serde_json::from_str(text).unwrap()).unwrap();
        assert_eq!(parse("80"), Value::Int(80));
        assert_eq!(parse("-3"), Value::Int(-3));
        assert_eq!(parse("80.0"), Value::Float(80.0));
        assert_eq!(parse("0.5"), Value::Float(0.5));
        assert_eq!(parse("1e2"), Value::Float(100.0));
        assert_eq!(parse("9223372036854775807"), Value::Int(i64::MAX));
        assert_eq!(
            parse("9223372036854775808"),
            Value::Float(9_223_372_036_854_775_808.0)
        );
    }

    #[test]
    fn a_bytes_object_is_bytes() {
        assert_eq!(
            from_json(json!({"$bytes": "aGk="})).unwrap(),
            Value::Bytes(b"hi".to_vec())
        );
    }

    #[test]
    fn a_bytes_object_must_be_exactly_that() {
        // More keys: an ordinary map.
        let value = from_json(json!({"$bytes": "aGk=", "x": 1})).unwrap();
        assert!(matches!(value, Value::Map(map) if map.len() == 2));
        assert!(matches!(
            from_json(json!({"$bytes": 1})),
            Err(JsonError::BytesNotString)
        ));
        assert!(matches!(
            from_json(json!({"$bytes": "not base64!"})),
            Err(JsonError::Base64(_))
        ));
        // Padding is required.
        assert!(from_json(json!({"$bytes": "aGk"})).is_err());
    }
}
