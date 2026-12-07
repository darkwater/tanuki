//! Dynamic values: properties, events, call arguments and results are opaque
//! [`Value`]s to the server.

use alloc::{collections::BTreeMap, string::String, vec::Vec};
use core::fmt;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, MapAccess, SeqAccess, Visitor},
    ser::{SerializeMap, SerializeSeq},
};

/// Key of the single-entry map that carries bytes in human-readable formats
/// (JSON): `{"$bytes": "<base64>"}`. Binary formats (MessagePack) use their
/// native byte type. A literal one-entry map with this key and a string value
/// is therefore read as bytes in JSON.
pub const BYTES_TAG: &str = "$bytes";

/// A finite `f64`. NaN and infinities have no JSON representation.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct FiniteF64(f64);

impl FiniteF64 {
    pub fn new(value: f64) -> Result<Self, NonFiniteFloat> {
        if value.is_finite() {
            Ok(Self(value))
        } else {
            Err(NonFiniteFloat)
        }
    }

    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("floats must be finite")]
pub struct NonFiniteFloat;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(FiniteF64),
    String(String),
    Bytes(Vec<u8>),
    List(Vec<Value>),
    Map(BTreeMap<String, Value>),
}

impl From<bool> for Value {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<i64> for Value {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<&str> for Value {
    fn from(value: &str) -> Self {
        Self::String(value.into())
    }
}

impl From<String> for Value {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl<K: Into<String>> FromIterator<(K, Value)> for Value {
    fn from_iter<I: IntoIterator<Item = (K, Value)>>(entries: I) -> Self {
        Self::Map(entries.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }
}

impl Serialize for Value {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Int(value) => serializer.serialize_i64(*value),
            Self::Float(value) => serializer.serialize_f64(value.get()),
            Self::String(value) => serializer.serialize_str(value),
            Self::Bytes(bytes) if serializer.is_human_readable() => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(BYTES_TAG, &BASE64.encode(bytes))?;
                map.end()
            }
            Self::Bytes(bytes) => serializer.serialize_bytes(bytes),
            Self::List(values) => {
                let mut seq = serializer.serialize_seq(Some(values.len()))?;
                for value in values {
                    seq.serialize_element(value)?;
                }
                seq.end()
            }
            Self::Map(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (key, value) in entries {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let human_readable = deserializer.is_human_readable();
        deserializer.deserialize_any(ValueVisitor { human_readable })
    }
}

struct ValueVisitor {
    human_readable: bool,
}

impl<'de> Visitor<'de> for ValueVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a Tanuki value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        Value::deserialize(deserializer)
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Value, E> {
        Ok(Value::Int(value))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Value, E> {
        i64::try_from(value)
            .map(Value::Int)
            .map_err(|_| E::custom("integer exceeds the signed 64-bit range"))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Value, E> {
        FiniteF64::new(value).map(Value::Float).map_err(E::custom)
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Value, E> {
        Ok(Value::String(value.into()))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Value, E> {
        Ok(Value::String(value))
    }

    fn visit_bytes<E: de::Error>(self, value: &[u8]) -> Result<Value, E> {
        Ok(Value::Bytes(value.into()))
    }

    fn visit_byte_buf<E: de::Error>(self, value: Vec<u8>) -> Result<Value, E> {
        Ok(Value::Bytes(value))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        // Don't trust a length header: allocate as elements arrive.
        let mut values = Vec::new();
        while let Some(value) = seq.next_element()? {
            values.push(value);
        }
        Ok(Value::List(values))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut entries = BTreeMap::new();
        while let Some((key, value)) = map.next_entry::<String, Value>()? {
            entries.insert(key, value);
        }
        if self.human_readable
            && entries.len() == 1
            && let Some(Value::String(encoded)) = entries.get(BYTES_TAG)
        {
            return BASE64
                .decode(encoded)
                .map(Value::Bytes)
                .map_err(de::Error::custom);
        }
        Ok(Value::Map(entries))
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(self, _: D) -> Result<Value, D::Error> {
        // rmp-serde presents MessagePack extension types as newtype structs.
        Err(de::Error::custom(
            "MessagePack extension types are not values",
        ))
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    fn sample() -> Value {
        [
            ("null", Value::Null),
            ("on", true.into()),
            ("level", 72.into()),
            ("brightness", Value::Float(FiniteF64::new(0.75).unwrap())),
            ("whole_float", Value::Float(FiniteF64::new(1.0).unwrap())),
            ("name", "desk".into()),
            ("image", Value::Bytes(vec![0, 1, 254, 255])),
            ("list", Value::List(vec![1.into(), "two".into()])),
        ]
        .into_iter()
        .collect()
    }

    #[test]
    fn json_round_trips_every_kind() {
        let json = serde_json::to_string(&sample()).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&json).unwrap(), sample());
    }

    #[test]
    fn json_keeps_integers_and_whole_floats_apart() {
        let json = serde_json::to_string(&sample()).unwrap();
        assert!(json.contains("\"level\":72,"), "{json}");
        assert!(json.contains("\"whole_float\":1.0"), "{json}");
    }

    #[test]
    fn json_carries_bytes_as_tagged_base64() {
        let json = serde_json::to_string(&Value::Bytes(vec![0, 1, 254, 255])).unwrap();
        assert_eq!(json, r#"{"$bytes":"AAH+/w=="}"#);
    }

    #[test]
    fn json_rejects_out_of_range_integers() {
        assert!(serde_json::from_str::<Value>("18446744073709551615").is_err());
    }

    #[cfg(feature = "std")]
    #[test]
    fn messagepack_round_trips_every_kind_with_native_bytes() {
        let bytes = rmp_serde::to_vec(&sample()).unwrap();
        assert_eq!(rmp_serde::from_slice::<Value>(&bytes).unwrap(), sample());

        let encoded = rmp_serde::to_vec(&Value::Bytes(vec![7])).unwrap();
        assert_eq!(encoded, [0xc4, 1, 7], "bin 8 with one byte");
    }

    #[cfg(feature = "std")]
    #[test]
    fn messagepack_does_not_interpret_the_bytes_tag() {
        let map: Value = [(BYTES_TAG, Value::from("AA=="))].into_iter().collect();
        let bytes = rmp_serde::to_vec(&map).unwrap();
        assert_eq!(rmp_serde::from_slice::<Value>(&bytes).unwrap(), map);
    }
}
