//! JSON as a way to write [`Value`]s, for the HTTP layer, in both directions.
//!
//! JSON has no bytes, timestamps or durations. Bytes are written as an object
//! with exactly one key, `{"$bytes": "<base64>"}` (standard alphabet, padded).
//! A number is an `Int` if JSON wrote it as an integer that fits `i64` (`1`,
//! not `1.0`) and a `Float` otherwise; the typed side accepts either where a
//! whole number is meant (see "Numbers are loose" in the spec).
//!
//! [`to_json`] is only partly reversible. A `NaN` or infinite `Float` becomes
//! `null`, a `Timestamp` an RFC 3339 string and a `Duration` a number of
//! seconds (a float); [`from_json`] reads those back as a `Null`, a `String`
//! and a `Float`.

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

/// Converts a [`Value`] into JSON; see the module docs for the lossy cases.
#[must_use]
pub fn to_json(value: &Value) -> serde_json::Value {
    use serde_json::Value as Json;
    match value {
        Value::Null => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Int(int) => Json::from(*int),
        // `from_f64` refuses NaN and infinities.
        Value::Float(float) => {
            serde_json::Number::from_f64(*float).map_or(Json::Null, Json::Number)
        }
        Value::String(s) => Json::String(s.clone()),
        Value::Bytes(bytes) => {
            let mut object = serde_json::Map::new();
            object.insert(BYTES_KEY.into(), Json::String(STANDARD.encode(bytes)));
            Json::Object(object)
        }
        Value::List(items) => Json::Array(items.iter().map(to_json).collect()),
        Value::Map(map) => Json::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), to_json(value)))
                .collect(),
        ),
        Value::Timestamp(timestamp) => Json::String(timestamp.to_string()),
        Value::Duration(duration) => {
            // Finite, so `from_f64` accepts it.
            serde_json::Number::from_f64(duration.as_secs_f64()).map_or(Json::Null, Json::Number)
        }
    }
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

    #[test]
    fn reversible_values_round_trip() {
        let value = Value::from_iter([
            ("n", Value::Null),
            ("b", Value::Bool(false)),
            ("i", Value::Int(-7)),
            ("f", Value::Float(0.5)),
            ("s", "x".into()),
            ("bytes", Value::Bytes(vec![0, 255, 1])),
            ("l", Value::List(vec![Value::Int(1), Value::Float(2.5)])),
            ("o", Value::from_iter([("k", Value::Int(1))])),
        ]);
        assert_eq!(from_json(to_json(&value)).unwrap(), value);
    }

    #[test]
    fn bytes_are_padded_standard_base64() {
        assert_eq!(
            to_json(&Value::Bytes(b"hi".to_vec())),
            json!({"$bytes": "aGk="})
        );
    }

    #[test]
    fn non_finite_floats_are_null() {
        for float in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(to_json(&Value::Float(float)), json!(null));
        }
    }

    #[test]
    fn timestamps_are_rfc3339_and_durations_seconds() {
        let timestamp = "2026-12-09T00:10:00Z".parse().unwrap();
        assert_eq!(
            to_json(&Value::Timestamp(timestamp)),
            json!("2026-12-09T00:10:00Z")
        );
        assert_eq!(
            to_json(&Value::Duration(
                tanuki_protocol::SignedDuration::from_millis(1500)
            )),
            json!(1.5)
        );
        // Not reversible: they come back as a string and a float.
        assert_eq!(
            from_json(to_json(&Value::Timestamp(timestamp))).unwrap(),
            Value::String("2026-12-09T00:10:00Z".into())
        );
    }
}
