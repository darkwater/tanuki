//! Dynamic values: properties, events, call arguments and results are opaque
//! [`Value`]s to the server.

use alloc::{collections::BTreeMap, string::String, vec::Vec};
use core::fmt;

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, MapAccess, SeqAccess, Visitor},
    ser::{SerializeMap, SerializeSeq},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Bytes(Vec<u8>),
    List(Vec<Value>),
    Map(BTreeMap<String, Value>),
    Timestamp(jiff::Timestamp),
    Duration(jiff::SignedDuration),
}

/// The kind of a [`Value`], for error messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    Null,
    Bool,
    Int,
    Float,
    String,
    Bytes,
    List,
    Map,
    Timestamp,
    Duration,
}

impl fmt::Display for ValueKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Null => "null",
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Float => "float",
            Self::String => "string",
            Self::Bytes => "bytes",
            Self::List => "list",
            Self::Map => "map",
            Self::Timestamp => "timestamp",
            Self::Duration => "duration",
        })
    }
}

impl Value {
    #[must_use]
    pub fn kind(&self) -> ValueKind {
        match self {
            Self::Null => ValueKind::Null,
            Self::Bool(_) => ValueKind::Bool,
            Self::Int(_) => ValueKind::Int,
            Self::Float(_) => ValueKind::Float,
            Self::String(_) => ValueKind::String,
            Self::Bytes(_) => ValueKind::Bytes,
            Self::List(_) => ValueKind::List,
            Self::Map(_) => ValueKind::Map,
            Self::Timestamp(_) => ValueKind::Timestamp,
            Self::Duration(_) => ValueKind::Duration,
        }
    }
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
            Self::Float(value) => serializer.serialize_f64(*value),
            Self::String(value) => serializer.serialize_str(value),
            Self::Bytes(bytes) => serializer.serialize_bytes(bytes),
            Self::List(values) => {
                let mut seq = serializer.serialize_seq(Some(values.len()))?;
                for value in values {
                    seq.serialize_element(value)?;
                }
                seq.end()
            }
            // Phase 2 replaces serde with Data; the wire codec will encode these natively.
            Self::Timestamp(_) | Self::Duration(_) => Err(serde::ser::Error::custom(
                "timestamps and durations are not supported through serde",
            )),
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
        deserializer.deserialize_any(ValueVisitor)
    }
}

struct ValueVisitor;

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
        Ok(Value::Float(value))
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
        Ok(Value::Map(entries))
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(self, _: D) -> Result<Value, D::Error> {
        // rmp-serde presents MessagePack extension types as newtype structs.
        Err(de::Error::custom(
            "MessagePack extension types are not values",
        ))
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use alloc::vec;

    use super::*;

    fn sample() -> Value {
        [
            ("null", Value::Null),
            ("on", true.into()),
            ("level", 72.into()),
            ("brightness", Value::Float(0.75)),
            ("whole_float", Value::Float(1.0)),
            ("name", "desk".into()),
            ("image", Value::Bytes(vec![0, 1, 254, 255])),
            ("list", Value::List(vec![1.into(), "two".into()])),
        ]
        .into_iter()
        .collect()
    }

    #[test]
    fn messagepack_round_trips_every_kind_with_native_bytes() {
        let bytes = rmp_serde::to_vec(&sample()).unwrap();
        assert_eq!(rmp_serde::from_slice::<Value>(&bytes).unwrap(), sample());

        let encoded = rmp_serde::to_vec(&Value::Bytes(vec![7])).unwrap();
        assert_eq!(encoded, [0xc4, 1, 7], "bin 8 with one byte");
    }

    #[test]
    fn messagepack_keeps_integers_and_whole_floats_apart() {
        let encoded = rmp_serde::to_vec(&Value::Int(1)).unwrap();
        assert_eq!(encoded, [0x01]);
        let encoded = rmp_serde::to_vec(&Value::Float(1.0)).unwrap();
        assert_eq!(encoded[0], 0xcb, "float 64");
    }

    #[test]
    fn messagepack_rejects_out_of_range_integers() {
        let bytes = rmp_serde::to_vec(&u64::MAX).unwrap();
        assert!(rmp_serde::from_slice::<Value>(&bytes).is_err());
    }

    #[test]
    fn messagepack_accepts_nonfinite_floats() {
        for float in [f64::INFINITY, f64::NEG_INFINITY] {
            let bytes = rmp_serde::to_vec(&float).unwrap();
            assert_eq!(
                rmp_serde::from_slice::<Value>(&bytes).unwrap(),
                Value::Float(float)
            );
        }
        let bytes = rmp_serde::to_vec(&f64::NAN).unwrap();
        let Value::Float(nan) = rmp_serde::from_slice::<Value>(&bytes).unwrap() else {
            panic!("not a float");
        };
        assert!(nan.is_nan());
    }

    #[test]
    fn a_map_with_a_dollar_key_is_just_a_map() {
        let map: Value = [("$bytes", Value::from("AA=="))].into_iter().collect();
        let bytes = rmp_serde::to_vec(&map).unwrap();
        assert_eq!(rmp_serde::from_slice::<Value>(&bytes).unwrap(), map);
    }
}
