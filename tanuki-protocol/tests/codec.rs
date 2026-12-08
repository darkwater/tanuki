//! The MessagePack codec: encoding rules with golden bytes, round trips, and
//! robustness against hostile input.
use std::collections::BTreeMap;

use tanuki_protocol::*;

fn bytes(hex: &str) -> Vec<u8> {
    let hex: String = hex.split_whitespace().collect();
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn map<const N: usize>(entries: [(&str, Value); N]) -> Value {
    entries.into_iter().collect()
}

fn timestamp(secs: i64, nanos: i32) -> Value {
    Value::Timestamp(Timestamp::new(secs, nanos).unwrap())
}

fn duration(secs: i64, nanos: i32) -> Value {
    Value::Duration(SignedDuration::new(secs, nanos))
}

/// Encodes to exactly `expected` and decodes back.
#[track_caller]
fn golden(value: Value, expected: &str) {
    let encoded = encode(&value).unwrap();
    assert_eq!(encoded, bytes(expected), "encoding {value:?}");
    assert_eq!(decode(&encoded).unwrap(), value, "decoding {expected}");
}

#[track_caller]
fn rejects(input: &str) -> DecodeError {
    decode(&bytes(input)).unwrap_err()
}

fn sample_value() -> Value {
    map([
        (
            "list",
            Value::List(vec![
                Value::Null,
                Value::Bool(true),
                Value::Int(-5),
                Value::Float(2.5),
            ]),
        ),
        ("bytes", Value::Bytes(vec![1, 2, 3])),
        ("text", Value::String("héllo".into())),
        ("at", timestamp(1_700_000_000, 123)),
        ("for", duration(3, 0)),
    ])
}

#[test]
fn a_small_message_has_the_expected_bytes() {
    let hello = Handshake::Hello {
        client: "x".parse().unwrap(),
    };
    assert_eq!(
        encode_messagepack(&hello).unwrap(),
        bytes("81 a5 68656c6c6f  81 a6 636c69656e74 a1 78"),
        "{{\"hello\": {{\"client\": \"x\"}}}}"
    );

    let done = ServerMessage::Done {
        request: RequestId(3),
        result: Err(OpError::NotProvider),
    };
    let encoded = encode_messagepack(&done).unwrap();
    assert_eq!(
        encoded,
        bytes(
            "81 a4 646f6e65  82 a7 72657175657374 03  a6 726573756c74 \
             81 a3 657272 ac 6e6f742d70726f7669646572"
        ),
        r#"done: request 3, result err "not-provider""#
    );
    assert_eq!(decode_messagepack::<ServerMessage>(&encoded).unwrap(), done);
}

#[test]
fn scalars_have_the_expected_bytes() {
    golden(Value::Null, "c0");
    golden(Value::Bool(false), "c2");
    golden(Value::Bool(true), "c3");
    golden(Value::Float(1.0), "cb 3ff0000000000000");
    golden(Value::String("".into()), "a0");
    golden(Value::String("hé".into()), "a3 68c3a9");
    golden(Value::Bytes(vec![7]), "c4 01 07");
    golden(Value::Bytes(vec![]), "c4 00");
    golden(Value::List(vec![]), "90");
    golden(Value::List(vec![1.into(), "a".into()]), "92 01 a1 61");
    golden(Value::Map(BTreeMap::new()), "80");
    golden(
        map([("b", 2.into()), ("a", 1.into())]),
        "82 a1 61 01 a1 62 02",
    );
}

#[test]
fn integers_use_the_smallest_encoding_and_decode_from_any_width() {
    let cases: [(i64, &str); 14] = [
        (0, "00"),
        (127, "7f"),
        (128, "cc 80"),
        (255, "cc ff"),
        (256, "cd 0100"),
        (65_536, "ce 00010000"),
        (i64::from(u32::MAX) + 1, "cf 0000000100000000"),
        (i64::MAX, "cf 7fffffffffffffff"),
        (-1, "ff"),
        (-32, "e0"),
        (-33, "d0 df"),
        (-129, "d1 ff7f"),
        (-32_769, "d2 ffff7fff"),
        (i64::MIN, "d3 8000000000000000"),
    ];
    for (int, expected) in cases {
        golden(Value::Int(int), expected);
    }
    // Wider than necessary is fine to read.
    assert_eq!(
        decode(&bytes("cf 0000000000000005")).unwrap(),
        Value::Int(5)
    );
    assert_eq!(
        decode(&bytes("d3 0000000000000005")).unwrap(),
        Value::Int(5)
    );
    assert_eq!(decode(&bytes("cd 0005")).unwrap(), Value::Int(5));
}

#[test]
fn floats_stay_floats_and_f32_is_read() {
    assert_eq!(decode(&bytes("ca 3fc00000")).unwrap(), Value::Float(1.5));
    let nan = encode(&Value::Float(f64::NAN)).unwrap();
    assert!(matches!(decode(&nan).unwrap(), Value::Float(f) if f.is_nan()));
    for float in [f64::INFINITY, f64::NEG_INFINITY, -0.0, 1e300] {
        golden_round_trip(Value::Float(float));
    }
}

#[track_caller]
fn golden_round_trip(value: Value) {
    assert_eq!(decode(&encode(&value).unwrap()).unwrap(), value);
}

#[test]
fn timestamps_use_the_smallest_messagepack_form() {
    // ts32: no nanoseconds, seconds in `u32`.
    golden(timestamp(0, 0), "d6 ff 00000000");
    golden(timestamp(1_700_000_000, 0), "d6 ff 6553f100");
    // ts64: nanoseconds, or seconds beyond `u32`, below 2^34.
    golden(timestamp(1, 500_000_000), "d7 ff 7735940000000001");
    golden(timestamp(1 << 32, 0), "d7 ff 0000000100000000");
    // ts96: seconds before 1970 or from 2^34 on.
    golden(timestamp(1 << 34, 0), "c7 0c ff 00000000 0000000400000000");
    // Before 1970 jiff's nanoseconds are negative; MessagePack's never are,
    // so -1.5 s is -2 s plus 0.5 s.
    golden(
        timestamp(-1, -500_000_000),
        "c7 0c ff 1dcd6500 fffffffffffffffe",
    );
    golden(timestamp(-1, 0), "c7 0c ff 00000000 ffffffffffffffff");
    golden(timestamp(-2, -1), "c7 0c ff 3b9ac9ff fffffffffffffffd");
}

#[test]
fn timestamps_round_trip_across_the_range() {
    golden_round_trip(Value::Timestamp(Timestamp::MIN));
    golden_round_trip(Value::Timestamp(Timestamp::MAX));
    let mut rng = XorShift(0x1234_5678_9abc_def1);
    for _ in 0..5_000 {
        let secs = i64::try_from(rng.next() % 400_000_000_000).unwrap() - 150_000_000_000;
        let nanos = i32::try_from(rng.next() % 1_000_000_000).unwrap();
        let nanos = if secs < 0 { -nanos } else { nanos };
        golden_round_trip(timestamp(secs, nanos));
    }
}

#[test]
fn timestamps_decode_from_any_valid_form() {
    // ts96 holding something a smaller form would do.
    assert_eq!(
        decode(&bytes("c7 0c ff 00000000 0000000000000001")).unwrap(),
        timestamp(1, 0)
    );
    // ts64 with nanoseconds, from a foreign encoder, also as ext8.
    assert_eq!(
        decode(&bytes("c7 08 ff 7735940000000001")).unwrap(),
        timestamp(1, 500_000_000)
    );
}

#[test]
fn invalid_timestamps_are_rejected() {
    // Nanoseconds of a second or more, in ts64 and ts96.
    let packed = u64::from(1_000_000_000u32) << 34;
    assert!(matches!(
        decode(&[&bytes("d7 ff")[..], &packed.to_be_bytes()].concat()),
        Err(DecodeError::InvalidTimestamp(_))
    ));
    assert!(matches!(
        rejects("c7 0c ff 3b9aca00 0000000000000000"),
        DecodeError::InvalidTimestamp(_)
    ));
    // Outside jiff's range.
    assert!(matches!(
        rejects("c7 0c ff 00000000 7fffffffffffffff"),
        DecodeError::InvalidTimestamp(_)
    ));
    assert!(matches!(
        rejects("c7 0c ff 00000000 8000000000000000"),
        DecodeError::InvalidTimestamp(_)
    ));
    // Not one of the three sizes.
    assert!(matches!(
        rejects("d5 ff 0000"),
        DecodeError::InvalidTimestamp(_)
    ));
    assert!(matches!(
        rejects("c7 05 ff 0000000000"),
        DecodeError::InvalidTimestamp(_)
    ));
}

#[test]
fn durations_use_nanoseconds_when_they_fit() {
    golden(duration(0, 0), "d7 01 0000000000000000");
    golden(duration(1, 500_000_000), "d7 01 0000000059682f00");
    golden(duration(0, -1), "d7 01 ffffffffffffffff");
    golden(
        Value::Duration(SignedDuration::from_nanos(i64::MIN)),
        "d7 01 8000000000000000",
    );
    golden(
        Value::Duration(SignedDuration::from_nanos(i64::MAX)),
        "d7 01 7fffffffffffffff",
    );
}

#[test]
fn durations_beyond_i64_nanoseconds_use_seconds_and_nanoseconds() {
    golden(
        Value::Duration(SignedDuration::MAX),
        "c7 0c 01 7fffffffffffffff 3b9ac9ff",
    );
    golden(
        Value::Duration(SignedDuration::MIN),
        "c7 0c 01 8000000000000000 c4653601",
    );
    golden(
        duration(-10_000_000_000, -5),
        "c7 0c 01 fffffffdabf41c00 fffffffb",
    );
    golden_round_trip(duration(10_000_000_000, 7));
}

#[test]
fn durations_decode_from_both_forms() {
    assert_eq!(
        decode(&bytes("c7 0c 01 0000000000000001 00000000")).unwrap(),
        duration(1, 0)
    );
}

#[test]
fn invalid_durations_are_rejected() {
    // Nanoseconds of a second or more.
    assert!(matches!(
        rejects("c7 0c 01 0000000000000001 3b9aca00"),
        DecodeError::InvalidDuration(_)
    ));
    assert!(matches!(
        rejects("c7 0c 01 0000000000000001 c4653600"),
        DecodeError::InvalidDuration(_)
    ));
    // Seconds and nanoseconds with different signs.
    assert!(matches!(
        rejects("c7 0c 01 0000000000000001 ffffffff"),
        DecodeError::InvalidDuration(_)
    ));
    assert!(matches!(
        rejects("c7 0c 01 ffffffffffffffff 00000001"),
        DecodeError::InvalidDuration(_)
    ));
    // Not one of the two sizes.
    assert!(matches!(
        rejects("d6 01 00000000"),
        DecodeError::InvalidDuration(_)
    ));
}

#[test]
fn unknown_extension_types_and_the_reserved_marker_are_rejected() {
    assert_eq!(rejects("d4 02 00"), DecodeError::UnsupportedExtension(2));
    assert_eq!(rejects("d4 00 00"), DecodeError::UnsupportedExtension(0));
    assert_eq!(rejects("c7 00 7f"), DecodeError::UnsupportedExtension(127));
    assert_eq!(rejects("c1"), DecodeError::ReservedMarker);
}

#[test]
fn integers_above_i64_are_rejected() {
    assert_eq!(rejects("cf 8000000000000000"), DecodeError::IntegerOverflow);
    assert_eq!(rejects("cf ffffffffffffffff"), DecodeError::IntegerOverflow);
    assert_eq!(
        decode(&bytes("cf 7fffffffffffffff")).unwrap(),
        Value::Int(i64::MAX)
    );
}

#[test]
fn map_keys_must_be_unique_strings() {
    assert_eq!(rejects("81 01 02"), DecodeError::NonStringKey);
    assert_eq!(rejects("81 c4 01 61 02"), DecodeError::NonStringKey);
    assert_eq!(rejects("81 c0 02"), DecodeError::NonStringKey);
    assert_eq!(
        rejects("82 a1 61 01 a1 61 02"),
        DecodeError::DuplicateKey("a".into())
    );
}

#[test]
fn invalid_utf8_is_an_error_with_its_source() {
    let error = rejects("a2 fffe");
    assert!(matches!(error, DecodeError::InvalidUtf8(_)));
    assert!(std::error::Error::source(&error).is_some());
    assert!(matches!(
        rejects("81 a2 fffe 01"),
        DecodeError::InvalidUtf8(_)
    ));
}

#[test]
fn trailing_bytes_are_rejected() {
    assert_eq!(rejects("c0 c0"), DecodeError::TrailingBytes);
    assert_eq!(rejects("90 90"), DecodeError::TrailingBytes);
    assert_eq!(rejects("01 02"), DecodeError::TrailingBytes);

    let mut message = encode_messagepack(&Handshake::Hello {
        client: "x".parse().unwrap(),
    })
    .unwrap();
    assert!(decode_messagepack::<Handshake>(&message).is_ok());
    message.push(0xc0);
    assert!(matches!(
        decode_messagepack::<Handshake>(&message),
        Err(CodecError::MessagePackDecode(DecodeError::TrailingBytes))
    ));
}

#[test]
fn an_empty_input_is_an_error() {
    assert_eq!(rejects(""), DecodeError::UnexpectedEnd);
}

#[test]
fn a_message_of_the_wrong_shape_is_a_data_error() {
    let encoded = encode(&map([("hello", map([]))])).unwrap();
    let Err(CodecError::Data(error)) = decode_messagepack::<Handshake>(&encoded) else {
        panic!("expected a data error");
    };
    assert_eq!(error.to_string(), ".hello: missing field `client`");
    // Valid MessagePack but not a message at all.
    assert!(matches!(
        decode_messagepack::<Handshake>(&bytes("05")),
        Err(CodecError::Data(_))
    ));
}

#[test]
fn values_and_messages_round_trip() {
    golden_round_trip(sample_value());
    golden_round_trip(Value::Bytes(vec![9; 300]));
    golden_round_trip(Value::Bytes(vec![9; 70_000]));
    golden_round_trip(Value::String("x".repeat(31)));
    golden_round_trip(Value::String("x".repeat(40)));
    golden_round_trip(Value::String("x".repeat(300)));
    golden_round_trip(Value::String("x".repeat(70_000)));
    golden_round_trip(Value::List(vec![1.into(); 15]));
    golden_round_trip(Value::List(vec![1.into(); 20]));
    golden_round_trip(Value::List(vec![1.into(); 70_000]));
    for len in [15, 16, 70_000] {
        let entries = (0..len).map(|i| (format!("k{i}"), Value::Int(i)));
        golden_round_trip(Value::Map(entries.collect()));
    }

    let change = ServerMessage::Change {
        subscription: SubscriptionId(1),
        change: Change::Instance {
            key: InstanceKey {
                entity: "desk".parse().unwrap(),
                interface: "tanuki.clipboard".parse().unwrap(),
            },
            instance: Instance {
                properties: map([("content", Value::Bytes(vec![0x89, b'P', b'N', b'G']))]),
                updated_at: "2026-12-07T12:00:00.5Z".parse().unwrap(),
                provider: Provider::Online {
                    client: "desktop".parse().unwrap(),
                    session: SessionId(9),
                },
            },
        },
    };
    let encoded = encode_messagepack(&change).unwrap();
    assert_eq!(
        decode_messagepack::<ServerMessage>(&encoded).unwrap(),
        change
    );
}

#[test]
fn encoding_a_message_is_encoding_its_value() {
    let call = ClientMessage::Call {
        request: RequestId(1),
        key: InstanceKey {
            entity: "desk".parse().unwrap(),
            interface: "tanuki.on_off".parse().unwrap(),
        },
        method: "set".parse().unwrap(),
        args: sample_value(),
        timeout: Some(std::time::Duration::from_millis(1500)),
    };
    assert_eq!(
        encode_messagepack(&call).unwrap(),
        encode(&call.to_value()).unwrap()
    );
}

/// Every strict prefix of a valid message is an error and none panics.
#[test]
fn every_truncation_of_valid_messages_is_an_error() {
    let messages = [
        encode(&sample_value()).unwrap(),
        encode(&Value::String("x".repeat(300))).unwrap(),
        encode(&timestamp(-1, -500_000_000)).unwrap(),
        encode(&duration(10_000_000_000, 7)).unwrap(),
        encode(&Value::Int(70_000)).unwrap(),
    ];
    for message in &messages {
        for len in 0..message.len() {
            let prefix = &message[..len];
            assert!(decode(prefix).is_err(), "{len} of {}", message.len());
            assert!(decode_messagepack::<ServerMessage>(prefix).is_err());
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
    let _ = decode(bytes);
    let _ = decode_messagepack::<ServerMessage>(bytes);
    let _ = decode_messagepack::<ClientMessage>(bytes);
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
        encode(&sample_value()).unwrap(),
        encode_messagepack(&ClientMessage::Call {
            request: RequestId(1),
            key: InstanceKey {
                entity: "desk".parse().unwrap(),
                interface: "tanuki.on_off".parse().unwrap(),
            },
            method: "set".parse().unwrap(),
            args: sample_value(),
            timeout: Some(std::time::Duration::from_secs(1)),
        })
        .unwrap(),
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
fn a_length_prefix_larger_than_the_input_is_rejected_without_allocating() {
    let claims = [
        "dd ee6b2800",
        "dd ffffffff",
        "df ee6b2800",
        "df ffffffff",
        "db ee6b2800 61",
        "c6 ee6b2800 01",
        "c9 ee6b2800 01 00",
        "dd 00010000 c0",
        "de ffff c0",
        "dc ffff c0",
        "da ffff 61",
        "c5 ffff 01",
        "c8 ffff 01 00",
        "d9 05 6161",
        "a5 61",
    ];
    for claim in claims {
        assert_eq!(rejects(claim), DecodeError::UnexpectedEnd, "{claim}");
    }
}

fn nested_arrays(depth: usize) -> Vec<u8> {
    let mut bytes = vec![0x91; depth];
    bytes.push(0xc0);
    bytes
}

#[test]
fn nesting_is_limited_to_128_levels() {
    assert!(decode(&nested_arrays(128)).is_ok());
    assert_eq!(decode(&nested_arrays(129)), Err(DecodeError::DepthLimit));
    // Far deeper than the stack could take: an error, not an overflow.
    assert_eq!(
        decode(&nested_arrays(5_000_000)),
        Err(DecodeError::DepthLimit)
    );
    // The limit is per path: wide structures are not affected.
    let wide = Value::List(vec![Value::List(vec![Value::List(vec![1.into()]); 50]); 50]);
    golden_round_trip(wide);
}

#[test]
fn nesting_limit_covers_maps() {
    // {"a": {"a": ... nil}}
    let mut maps = Vec::new();
    for _ in 0..200 {
        maps.extend_from_slice(&bytes("81 a1 61"));
    }
    maps.push(0xc0);
    assert_eq!(decode(&maps), Err(DecodeError::DepthLimit));
    assert!(decode(&maps[maps.len() - 3 * 128 - 1..]).is_ok());
}
