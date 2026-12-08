//! The MessagePack codec: encoding rules, agreement with `to_value`, byte
//! compatibility with `rmp-serde`, and robustness against hostile input.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tanuki_protocol::*;

/// Serializes through `serialize_bytes`, like `serde_bytes`.
#[derive(Debug, Clone, PartialEq)]
struct Blob(Vec<u8>);

impl Serialize for Blob {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.0)
    }
}

impl<'de> Deserialize<'de> for Blob {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = Blob;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("bytes")
            }
            fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<Blob, E> {
                Ok(Blob(v.to_vec()))
            }
        }
        deserializer.deserialize_bytes(Visitor)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Record {
    id: u8,
    name: String,
    level: Option<i32>,
    history: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum Shape {
    Unit,
    Newtype(i32),
    Tuple(u8, String),
    Struct { x: i64, ok: bool },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Marker;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Id(i32);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Everything {
    record: Record,
    shapes: Vec<Shape>,
    blob: Blob,
    map: BTreeMap<String, Vec<Option<bool>>>,
    float: f64,
    tuple: (u8, i8, String),
    id: Id,
    unit: (),
    some: Option<Option<i32>>,
    value: Value,
}

fn sample_value() -> Value {
    let mut map = BTreeMap::new();
    map.insert(
        "list".to_string(),
        Value::List(vec![
            Value::Null,
            Value::Bool(true),
            Value::Int(-5),
            Value::Float(FiniteF64::new(2.5).unwrap()),
        ]),
    );
    map.insert("bytes".to_string(), Value::Bytes(vec![1, 2, 3]));
    map.insert("text".to_string(), Value::String("héllo".into()));
    Value::Map(map)
}

fn record() -> Record {
    Record {
        id: 7,
        name: "hi".into(),
        level: Some(-3),
        history: vec![1, 2, 300],
    }
}

fn everything() -> Everything {
    Everything {
        record: record(),
        shapes: vec![
            Shape::Unit,
            Shape::Newtype(1),
            Shape::Tuple(2, "z".into()),
            Shape::Struct { x: 3, ok: false },
        ],
        blob: Blob(vec![1, 2]),
        map: BTreeMap::from([("k".to_string(), vec![Some(true), None])]),
        float: 0.1,
        tuple: (1, -1, "t".into()),
        id: Id(9),
        unit: (),
        some: Some(Some(1)),
        value: sample_value(),
    }
}

/// Calls `$check(name, value)` for a representative corpus. `$check` is a
/// generic function, so each case can have its own type. Types whose `Value`
/// does not exist (integers above `i64`) are in `corpus_beyond_value!`.
macro_rules! corpus {
    ($check:ident) => {
        $check("struct", record());
        $check(
            "struct with none",
            Record {
                level: None,
                ..record()
            },
        );
        $check("unit variant", Shape::Unit);
        $check("newtype variant", Shape::Newtype(5));
        $check("tuple variant", Shape::Tuple(1, "x".into()));
        $check("struct variant", Shape::Struct { x: -1, ok: true });
        $check("bytes", Blob(vec![0, 1, 255]));
        $check("empty bytes", Blob(vec![]));
        $check("bin16", Blob(vec![9; 300]));
        $check("bin32", Blob(vec![9; 70_000]));
        $check("list of u8 is a list", vec![1u8, 2, 3]);
        $check("fixstr", "x".repeat(31));
        $check("str8", "x".repeat(40));
        $check("str16", "x".repeat(300));
        $check("str32", "x".repeat(70_000));
        $check("fixarray", vec![1i32; 15]);
        $check("array16", vec![1i32; 20]);
        $check("array32", vec![1i32; 70_000]);
        for int in [
            0i64,
            1,
            127,
            128,
            255,
            256,
            65_535,
            65_536,
            i64::from(u32::MAX),
            i64::from(u32::MAX) + 1,
            i64::MAX,
            -1,
            -32,
            -33,
            -128,
            -129,
            -32_768,
            -32_769,
            i64::from(i32::MIN),
            i64::from(i32::MIN) - 1,
            i64::MIN,
        ] {
            $check(&format!("i64 {int}"), int);
        }
        $check("u8", 200u8);
        $check("i8", -100i8);
        $check("u32", u32::MAX);
        for float in [0.0f64, 1.0, 1.5, -2.25, 1e300, f64::MIN_POSITIVE, 3.0] {
            $check(&format!("f64 {float}"), float);
        }
        $check("f32", 1.5f32);
        $check("bool", true);
        $check("unit", ());
        $check("newtype struct", Id(4));
        $check("tuple", (1u8, "a".to_string(), -2i8));
        $check("some", Some(5i32));
        $check("none", None::<i32>);
        $check(
            "map",
            BTreeMap::from([("k".to_string(), vec![Some(true), None])]),
        );
        $check("value", sample_value());
        $check("everything", everything());
    };
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> T {
    decode_messagepack(bytes).unwrap()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().take(48).map(|b| format!("{b:02x}")).collect()
}

#[test]
fn corpus_round_trips_and_decodes_to_the_value_of_to_value() {
    fn check<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(name: &str, x: T) {
        let bytes = encode_messagepack(&x).unwrap();
        assert_eq!(decode::<T>(&bytes), x, "{name}: round trip");
        assert_eq!(
            decode::<Value>(&bytes),
            to_value(&x).unwrap(),
            "{name}: Value of the bytes differs from to_value"
        );
        // And the Value converts back to the same type.
        assert_eq!(
            from_value::<T>(&decode::<Value>(&bytes)).unwrap(),
            x,
            "{name}: from_value"
        );
    }
    corpus!(check);
}

#[test]
fn integers_beyond_i64_round_trip_but_are_not_values() {
    let bytes = encode_messagepack(&u64::MAX).unwrap();
    assert_eq!(
        bytes,
        [0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]
    );
    assert_eq!(decode::<u64>(&bytes), u64::MAX);
    assert!(matches!(
        decode_messagepack::<Value>(&bytes),
        Err(CodecError::MessagePackDecode(_))
    ));
    assert!(matches!(
        encode_messagepack(&u128::MAX),
        Err(CodecError::MessagePackEncode(
            EncodeError::UnsupportedInteger
        ))
    ));
}

/// The bytes equal `rmp_serde::to_vec_named` for the whole corpus. The one
/// intentional difference is a unit struct: `rmp-serde` writes an empty array,
/// we write `nil` because that is what `to_value` produces (`Value::Null`),
/// and the spec says the `Value` of a type is exactly what the codec encodes.
#[test]
fn encoding_is_byte_identical_to_rmp_serde() {
    fn check<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(name: &str, x: T) {
        let ours = encode_messagepack(&x).unwrap();
        let theirs = rmp_serde::to_vec_named(&x).unwrap();
        assert_eq!(hex(&ours), hex(&theirs), "{name}");
        assert_eq!(ours, theirs, "{name}");
        // What rmp-serde wrote is also readable.
        assert_eq!(decode::<T>(&theirs), x, "{name}: decoding rmp-serde bytes");
    }
    corpus!(check);

    assert_eq!(rmp_serde::to_vec_named(&Marker).unwrap(), [0x90]);
    assert_eq!(encode_messagepack(&Marker).unwrap(), [0xc0]);
    assert_eq!(decode::<Marker>(&[0xc0]), Marker);
    assert_eq!(to_value(&Marker).unwrap(), Value::Null);
}

#[test]
fn integers_use_the_smallest_encoding_and_decode_from_any_width() {
    let cases: [(i64, &[u8]); 10] = [
        (0, &[0x00]),
        (127, &[0x7f]),
        (128, &[0xcc, 0x80]),
        (256, &[0xcd, 0x01, 0x00]),
        (65_536, &[0xce, 0x00, 0x01, 0x00, 0x00]),
        (-1, &[0xff]),
        (-32, &[0xe0]),
        (-33, &[0xd0, 0xdf]),
        (-129, &[0xd1, 0xff, 0x7f]),
        (-32_769, &[0xd2, 0xff, 0xff, 0x7f, 0xff]),
    ];
    for (int, bytes) in cases {
        assert_eq!(encode_messagepack(&int).unwrap(), bytes);
        assert_eq!(decode::<i64>(bytes), int);
    }
    // Wider than necessary is fine to read.
    assert_eq!(decode::<u8>(&[0xcf, 0, 0, 0, 0, 0, 0, 0, 5]), 5);
    assert_eq!(decode::<i64>(&[0xd3, 0, 0, 0, 0, 0, 0, 0, 5]), 5);
    assert_eq!(decode::<Value>(&[0xcd, 0, 5]), Value::Int(5));
    // But not out of range.
    assert!(decode_messagepack::<u8>(&[0xcd, 0x01, 0x00]).is_err());
    assert!(decode_messagepack::<u8>(&[0xff]).is_err());
}

#[test]
fn floats_stay_floats() {
    assert_eq!(
        encode_messagepack(&1.0f64).unwrap(),
        [0xcb, 0x3f, 0xf0, 0, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        encode_messagepack(&1.0f32).unwrap(),
        [0xca, 0x3f, 0x80, 0, 0]
    );
    assert_eq!(
        decode::<Value>(&encode_messagepack(&1.0f64).unwrap()),
        Value::Float(FiniteF64::new(1.0).unwrap())
    );
    let nan = encode_messagepack(&f64::NAN).unwrap();
    assert!(decode_messagepack::<Value>(&nan).is_err());
    let inf = encode_messagepack(&f64::INFINITY).unwrap();
    assert!(decode_messagepack::<Value>(&inf).is_err());
}

#[test]
fn enums_use_strings_and_single_entry_maps() {
    assert_eq!(
        encode_messagepack(&Shape::Unit).unwrap(),
        [0xa4, b'U', b'n', b'i', b't']
    );
    let newtype = encode_messagepack(&Shape::Newtype(1)).unwrap();
    assert_eq!(newtype[0], 0x81);
    let value = decode::<Value>(&newtype);
    assert_eq!(value, [("Newtype", Value::Int(1))].into_iter().collect());
    // A unit variant may also arrive as a one-entry map holding nil.
    assert_eq!(
        decode::<Shape>(&[0x81, 0xa4, b'U', b'n', b'i', b't', 0xc0]),
        Shape::Unit
    );
    // But not a bare string for a variant with content, nor a bigger map.
    assert!(
        decode_messagepack::<Shape>(&[0xa7, b'N', b'e', b'w', b't', b'y', b'p', b'e']).is_err()
    );
    assert!(decode_messagepack::<Shape>(&[0x80]).is_err());
    assert!(decode_messagepack::<Shape>(&[0x82, 0xa1, b'a', 0xc0, 0xa1, b'b', 0xc0]).is_err());
    assert!(decode_messagepack::<Shape>(&[0x05]).is_err());
}

#[test]
fn bytes_are_bin_and_read_as_sequences_of_u8_too() {
    assert_eq!(
        encode_messagepack(&Blob(vec![1, 2])).unwrap(),
        [0xc4, 2, 1, 2]
    );
    assert_eq!(encode_messagepack(&vec![1u8, 2]).unwrap(), [0x92, 1, 2]);
    assert_eq!(decode::<Value>(&[0xc4, 2, 1, 2]), Value::Bytes(vec![1, 2]));
    assert_eq!(decode::<Vec<u8>>(&[0xc4, 2, 1, 2]), vec![1, 2]);
    assert_eq!(decode::<[u8; 2]>(&[0xc4, 2, 1, 2]), [1, 2]);
    assert_eq!(decode::<Blob>(&[0xc4, 2, 1, 2]), Blob(vec![1, 2]));
}

#[test]
fn extension_types_and_reserved_markers_are_rejected() {
    for bytes in [&[0xd4, 1, 0][..], &[0xc7, 0, 1], &[0xc1]] {
        assert!(decode_messagepack::<Value>(bytes).is_err());
    }
    assert!(matches!(
        decode_messagepack::<Value>(&[0xd4, 1, 0]),
        Err(CodecError::MessagePackDecode(
            DecodeError::UnsupportedExtension
        ))
    ));
    assert!(matches!(
        decode_messagepack::<Value>(&[0xc1]),
        Err(CodecError::MessagePackDecode(DecodeError::ReservedMarker))
    ));
}

#[test]
fn invalid_utf8_is_an_error_with_its_source() {
    let err = decode_messagepack::<String>(&[0xa2, 0xff, 0xfe]).unwrap_err();
    assert!(matches!(
        err,
        CodecError::MessagePackDecode(DecodeError::InvalidUtf8(_))
    ));
    let source = std::error::Error::source(match &err {
        CodecError::MessagePackDecode(inner) => inner,
        _ => unreachable!(),
    });
    assert!(source.is_some());
}

#[test]
fn unknown_length_sequences_are_an_error() {
    struct Unsized;
    impl Serialize for Unsized {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            use serde::ser::SerializeSeq;
            serializer.serialize_seq(None)?.end()
        }
    }
    assert!(matches!(
        encode_messagepack(&Unsized),
        Err(CodecError::MessagePackEncode(EncodeError::UnknownLength))
    ));
}

#[test]
fn trailing_bytes_are_rejected() {
    let mut bytes = encode_messagepack(&Handshake::Hello {
        client: "x".parse().unwrap(),
    })
    .unwrap();
    assert!(decode_messagepack::<Handshake>(&bytes).is_ok());
    bytes.push(0xc0);
    assert!(matches!(
        decode_messagepack::<Handshake>(&bytes),
        Err(CodecError::MessagePackTrailingBytes)
    ));
    // Also behind a scalar and behind a complete container.
    assert!(matches!(
        decode_messagepack::<u8>(&[1, 2]),
        Err(CodecError::MessagePackTrailingBytes)
    ));
    assert!(matches!(
        decode_messagepack::<Value>(&[0x90, 0x90]),
        Err(CodecError::MessagePackTrailingBytes)
    ));
}

#[test]
fn leftover_collection_elements_are_rejected() {
    // A struct, a tuple and a fixed array that read fewer elements than the array holds.
    assert!(decode_messagepack::<(u8, u8)>(&[0x93, 1, 2, 3]).is_err());
    assert!(decode_messagepack::<[u8; 1]>(&[0x92, 1, 2]).is_err());
    assert!(decode_messagepack::<(u8, u8)>(&[0x91, 1]).is_err());
}

/// Every strict prefix of a valid message is an error, for several target
/// types, and none panics.
#[test]
fn every_truncation_of_valid_messages_is_an_error() {
    let messages = [
        encode_messagepack(&record()).unwrap(),
        encode_messagepack(&everything()).unwrap(),
        encode_messagepack(&sample_value()).unwrap(),
        encode_messagepack(&Shape::Struct {
            x: 70_000,
            ok: true,
        })
        .unwrap(),
        encode_messagepack(&"x".repeat(300)).unwrap(),
    ];
    for message in &messages {
        for len in 0..message.len() {
            let prefix = &message[..len];
            assert!(
                decode_messagepack::<Value>(prefix).is_err(),
                "Value, {len} of {}",
                message.len()
            );
            assert!(decode_messagepack::<Record>(prefix).is_err());
            assert!(decode_messagepack::<Everything>(prefix).is_err());
            assert!(decode_messagepack::<Shape>(prefix).is_err());
            assert!(decode_messagepack::<String>(prefix).is_err());
        }
    }
}

/// A tiny deterministic generator, so the test needs no `rand`.
struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).unwrap()
    }
    fn byte(&mut self) -> u8 {
        self.next().to_le_bytes()[0]
    }
}

fn decode_everything(bytes: &[u8]) {
    let _ = decode_messagepack::<Value>(bytes);
    let _ = decode_messagepack::<Everything>(bytes);
    let _ = decode_messagepack::<Shape>(bytes);
    let _ = decode_messagepack::<Vec<u8>>(bytes);
    let _ = decode_messagepack::<Option<Record>>(bytes);
}

#[test]
fn random_and_mutated_input_never_panics() {
    let mut rng = XorShift(0x9e37_79b9_7f4a_7c15);
    for _ in 0..20_000 {
        let len = rng.below(64);
        let bytes: Vec<u8> = (0..len).map(|_| rng.byte()).collect();
        decode_everything(&bytes);
    }
    let messages = [
        encode_messagepack(&everything()).unwrap(),
        encode_messagepack(&sample_value()).unwrap(),
    ];
    for message in &messages {
        for _ in 0..10_000 {
            let mut bytes = message.clone();
            for _ in 0..=rng.below(3) {
                let at = rng.below(bytes.len());
                bytes[at] = rng.byte();
            }
            decode_everything(&bytes);
        }
    }
}

/// Length prefixes claiming gigabytes are refused before anything is
/// allocated for them (the error comes from the input being too short).
#[test]
fn huge_length_prefixes_are_rejected_without_allocating() {
    let claims: [&[u8]; 8] = [
        &[0xdd, 0xee, 0x6b, 0x28, 0x00],
        &[0xdd, 0xff, 0xff, 0xff, 0xff],
        &[0xdf, 0xee, 0x6b, 0x28, 0x00],
        &[0xdf, 0xff, 0xff, 0xff, 0xff],
        &[0xdb, 0xee, 0x6b, 0x28, 0x00, b'a'],
        &[0xc6, 0xee, 0x6b, 0x28, 0x00, 1],
        &[0xdd, 0x00, 0x01, 0x00, 0x00, 0xc0],
        &[0xde, 0xff, 0xff, 0xc0],
    ];
    for bytes in claims {
        for result in [
            decode_messagepack::<Value>(bytes).map(drop),
            decode_messagepack::<Vec<u8>>(bytes).map(drop),
            decode_messagepack::<Vec<i64>>(bytes).map(drop),
            decode_messagepack::<BTreeMap<String, i64>>(bytes).map(drop),
            decode_messagepack::<String>(bytes).map(drop),
            decode_messagepack::<Blob>(bytes).map(drop),
        ] {
            assert!(
                matches!(
                    result,
                    Err(CodecError::MessagePackDecode(
                        DecodeError::UnexpectedEnd | DecodeError::Message(_)
                    ))
                ),
                "{}: {result:?}",
                hex(bytes)
            );
        }
    }
}

fn nested_arrays(depth: usize) -> Vec<u8> {
    let mut bytes = vec![0x91; depth];
    bytes.push(0xc0);
    bytes
}

#[test]
fn nesting_is_limited_to_128_levels() {
    assert!(decode_messagepack::<Value>(&nested_arrays(128)).is_ok());
    assert!(matches!(
        decode_messagepack::<Value>(&nested_arrays(129)),
        Err(CodecError::MessagePackDecode(DecodeError::DepthLimit))
    ));
    // Far deeper than the stack could take: an error, not an overflow.
    assert!(matches!(
        decode_messagepack::<Value>(&nested_arrays(5_000_000)),
        Err(CodecError::MessagePackDecode(DecodeError::DepthLimit))
    ));
    // The limit is per path: wide structures are not affected.
    let wide: Vec<Vec<Vec<i32>>> = vec![vec![vec![1]; 50]; 50];
    assert_eq!(
        decode::<Vec<Vec<Vec<i32>>>>(&encode_messagepack(&wide).unwrap()),
        wide
    );
}

#[test]
fn nesting_limit_covers_maps_enums_and_ignored_values() {
    // {"a": {"a": ... nil}}
    let mut maps = Vec::new();
    for _ in 0..200 {
        maps.extend_from_slice(&[0x81, 0xa1, b'a']);
    }
    maps.push(0xc0);
    assert!(matches!(
        decode_messagepack::<Value>(&maps),
        Err(CodecError::MessagePackDecode(DecodeError::DepthLimit))
    ));
    // A deep value in a field the target type ignores.
    #[derive(Debug, Deserialize)]
    struct Small {
        #[allow(dead_code)]
        a: u8,
    }
    let mut bytes = vec![0x82, 0xa1, b'a', 0x01, 0xa1, b'b'];
    bytes.extend(nested_arrays(1000));
    assert!(decode_messagepack::<Small>(&bytes).is_err());
    // {"Newtype": {"Newtype": ...}} for a recursive enum.
    #[derive(Debug, Deserialize)]
    enum Chain {
        Next(#[allow(dead_code)] Box<Chain>),
        End,
    }
    let mut chain = Vec::new();
    for _ in 0..200 {
        chain.extend_from_slice(&[0x81, 0xa4, b'N', b'e', b'x', b't']);
    }
    chain.extend_from_slice(&[0xa3, b'E', b'n', b'd']);
    assert!(matches!(
        decode_messagepack::<Chain>(&chain),
        Err(CodecError::MessagePackDecode(DecodeError::DepthLimit))
    ));
    let chain_ok = &chain[chain.len() - 4 - 6 * 100..];
    assert!(matches!(decode::<Chain>(chain_ok), Chain::Next(_)));
    let _ = Chain::End;
}
