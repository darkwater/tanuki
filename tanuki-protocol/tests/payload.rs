use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use tanuki_protocol::*;

/// Serializes a `Vec<u8>` through `serialize_bytes`, like `serde_bytes`.
mod bytes_field {
    use serde::{Deserializer, Serializer, de};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(bytes)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = Vec<u8>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("bytes")
            }
            fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Vec<u8>, E> {
                Ok(v.to_vec())
            }
        }
        deserializer.deserialize_bytes(Visitor)
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct Payload {
    #[serde(rename = "$bytes")]
    literal: String,
    limit: i64,
    mode: Mode,
    optional: Option<u16>,
    #[serde(with = "bytes_field")]
    bytes: Vec<u8>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
enum Mode {
    Idle,
    Level(u16),
    Pair(u8, u8),
    Named { hue: u16 },
}

#[test]
fn structs_enum_shapes_bytes_options_and_reserved_keys_round_trip() {
    for mode in [
        Mode::Idle,
        Mode::Level(120),
        Mode::Pair(1, 2),
        Mode::Named { hue: 35 },
    ] {
        let payload = Payload {
            literal: "not base64".into(),
            limit: i64::MAX,
            mode,
            optional: Some(65535),
            bytes: vec![0, 255],
        };
        let value = to_value(&payload).unwrap();
        let Value::Map(ref fields) = value else {
            panic!("struct must be a map")
        };
        assert_eq!(fields["bytes"], Value::Bytes(vec![0, 255]));
        assert_eq!(fields["$bytes"], Value::String("not base64".into()));
        assert_eq!(from_value::<Payload>(&value).unwrap(), payload);
    }
    assert_eq!(to_value(&None::<u16>).unwrap(), Value::Null);
    assert_eq!(from_value::<Option<u16>>(&Value::Null).unwrap(), None);
    assert_eq!(
        from_value::<Option<u16>>(&Value::Int(70)).unwrap(),
        Some(70)
    );
}

#[test]
fn enum_variants_are_externally_tagged() {
    let map = |key: &str, value: Value| Value::Map(BTreeMap::from([(key.to_owned(), value)]));
    assert_eq!(to_value(&Mode::Idle).unwrap(), Value::String("Idle".into()));
    assert_eq!(
        to_value(&Mode::Level(3)).unwrap(),
        map("Level", Value::Int(3))
    );
    assert_eq!(
        to_value(&Mode::Pair(1, 2)).unwrap(),
        map("Pair", Value::List(vec![Value::Int(1), Value::Int(2)]))
    );
    assert_eq!(
        to_value(&Mode::Named { hue: 9 }).unwrap(),
        map("Named", map("hue", Value::Int(9)))
    );
    assert!(from_value::<Mode>(&Value::String("Nope".into())).is_err());
    assert!(from_value::<Mode>(&Value::Int(1)).is_err());
}

#[test]
fn conversion_rejects_nonfinite_overflow_and_nonstring_keys_without_rounding() {
    assert_eq!(to_value(&(i64::MAX as u64)).unwrap(), Value::Int(i64::MAX));
    assert_eq!(to_value(&i64::MIN).unwrap(), Value::Int(i64::MIN));
    assert!(matches!(
        to_value(&u64::MAX),
        Err(PayloadError::IntegerOverflow)
    ));
    assert!(matches!(
        to_value(&i128::MIN),
        Err(PayloadError::IntegerOverflow)
    ));
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(matches!(
            to_value(&value),
            Err(PayloadError::Float(NonFiniteFloat))
        ));
    }
    assert!(matches!(
        to_value(&BTreeMap::from([(1u8, "bad")])),
        Err(PayloadError::MapKey)
    ));
    assert!(from_value::<u8>(&Value::Int(256)).is_err());
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct Reading {
    level: u8,
    extra: Value,
}

fn sample() -> Value {
    Value::Map(BTreeMap::from([
        ("null".into(), Value::Null),
        ("min".into(), Value::Int(i64::MIN)),
        ("float".into(), Value::Float(FiniteF64::new(0.5).unwrap())),
        ("bytes".into(), Value::Bytes(vec![0, 255])),
        (
            "list".into(),
            Value::List(vec![Value::Bool(true), Value::String("tanuki".into())]),
        ),
        ("$bytes".into(), Value::String("literal".into())),
    ]))
}

#[test]
fn value_is_an_ordinary_serde_type_and_converts_exactly() {
    let value = sample();
    assert_eq!(to_value(&value).unwrap(), value);
    assert_eq!(from_value::<Value>(&value).unwrap(), value);

    // Inside a user type the Value keeps its exact shape.
    let reading = Reading {
        level: 70,
        extra: Value::Bytes(vec![1, 2]),
    };
    let converted = to_value(&reading).unwrap();
    assert_eq!(
        converted,
        Value::Map(BTreeMap::from([
            ("extra".into(), Value::Bytes(vec![1, 2])),
            ("level".into(), Value::Int(70)),
        ]))
    );
    assert_eq!(from_value::<Reading>(&converted).unwrap(), reading);
}

#[test]
fn converted_values_survive_messagepack_messages() {
    let reading = Reading {
        level: 70,
        extra: sample(),
    };
    let value = to_value(&reading).unwrap();
    let message = ClientMessage::Provide {
        request: RequestId(1),
        key: InstanceKey {
            entity: "living_room.lamp".parse().unwrap(),
            interface: "tanuki.on_off".parse().unwrap(),
        },
        properties: [("reading", value.clone())].into_iter().collect(),
    };

    let decoded: ClientMessage =
        decode_messagepack(&encode_messagepack(&message).unwrap()).unwrap();
    let ClientMessage::Provide { properties, .. } = decoded else {
        panic!("variant changed on the wire")
    };
    let Value::Map(mut properties) = properties else {
        panic!("properties must be a map")
    };
    let received = properties.remove("reading").unwrap();
    assert_eq!(received, value);
    assert_eq!(from_value::<Reading>(&received).unwrap(), reading);
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct Shapes {
    blob: Vec<u8>,
    rgb: [u8; 3],
    #[serde(with = "bytes_field")]
    packed: Vec<u8>,
}

#[test]
fn sequences_are_lists_and_only_serialize_bytes_makes_bytes() {
    let shapes = Shapes {
        blob: vec![0, 1, 255],
        rgb: [255, 0, 0],
        packed: vec![9, 8],
    };
    let value = to_value(&shapes).unwrap();
    let Value::Map(fields) = &value else {
        panic!("a struct is a map")
    };
    let list = |items: &[i64]| Value::List(items.iter().copied().map(Value::Int).collect());
    assert_eq!(fields["blob"], list(&[0, 1, 255]));
    assert_eq!(fields["rgb"], list(&[255, 0, 0]));
    assert_eq!(fields["packed"], Value::Bytes(vec![9, 8]));
    assert_eq!(to_value(&Vec::<u8>::new()).unwrap(), Value::List(vec![]));
    assert_eq!(from_value::<Shapes>(&value).unwrap(), shapes);

    // Reading is lenient: bytes also fill a Vec<u8> or [u8; N].
    assert_eq!(
        from_value::<[u8; 2]>(&Value::Bytes(vec![7, 8])).unwrap(),
        [7, 8]
    );
    assert!(from_value::<Vec<u8>>(&list(&[256])).is_err());
}
