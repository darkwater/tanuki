//! `#[derive(Data)]` and the built-in impls, end to end.
extern crate tanuki_protocol as tanuki;

use std::collections::{BTreeMap, HashMap};

use tanuki::{
    CallId, Data, DataErrorKind, EntityId, Expected, Field, PathSegment, Payload, Type, Value,
    ValueKind, Variant,
};

fn map<const N: usize>(entries: [(&str, Value); N]) -> Value {
    entries.into_iter().collect()
}

fn round_trip<T: Data + PartialEq + std::fmt::Debug>(x: T, expected: Value) {
    assert_eq!(x.to_value(), expected);
    assert_eq!(T::from_value(expected).unwrap(), x);
}

fn field(name: &str, ty: Type, optional: bool) -> Field {
    Field {
        name: name.into(),
        ty,
        optional,
    }
}

#[derive(Data, Debug, PartialEq)]
struct Rgb {
    r: u8,
    g: u8,
    b: u8,
}

#[derive(Data, Debug, PartialEq)]
struct Lamp {
    color: Rgb,
    label: Option<String>,
    #[data(default)]
    level: u16,
    r#type: String,
}

#[derive(Data, Debug, PartialEq)]
struct Percent(u8);

#[derive(Data, Debug, PartialEq)]
struct Marker;

#[derive(Data, Debug, PartialEq)]
struct Empty {}

#[derive(Data, Debug, PartialEq)]
struct HasUnit {
    unit: (),
}

#[derive(Data, Debug, PartialEq)]
struct Deep {
    a: Inner,
}

#[derive(Data, Debug, PartialEq)]
struct Inner {
    b: Vec<u8>,
    c: Vec<Percent>,
}

#[derive(Data, Debug, PartialEq)]
enum Button {
    Pressed,
    Level(u8),
    LongPress { millis: u32 },
    HTTPError { code: u16, text: Option<String> },
    Nothing {},
}

#[derive(Data, Debug, PartialEq)]
enum Never {}

#[test]
fn struct_is_a_map_with_all_fields_written() {
    let lamp = Lamp {
        color: Rgb { r: 1, g: 2, b: 3 },
        label: None,
        level: 5,
        r#type: "x".into(),
    };
    let value = map([
        (
            "color",
            map([("r", 1.into()), ("g", 2.into()), ("b", 3.into())]),
        ),
        ("label", Value::Null),
        ("level", 5.into()),
        ("type", "x".into()),
    ]);
    round_trip(lamp, value);
}

#[test]
fn newtype_is_transparent_and_unit_struct_is_null() {
    round_trip(Percent(50), Value::Int(50));
    assert_eq!(Percent::describe(), Type::Int);
    round_trip(Marker, Value::Null);
    assert_eq!(Marker::describe(), Type::Unit);
    assert!(Marker::from_value(Value::Int(1)).is_err());
    round_trip(Empty {}, Value::Map(Default::default()));
    assert_eq!(
        Empty::describe(),
        Type::Struct {
            name: "Empty".into(),
            fields: vec![]
        }
    );
}

#[test]
fn enum_variants_use_kebab_case_names() {
    round_trip(Button::Pressed, "pressed".into());
    round_trip(Button::Level(5), map([("level", 5.into())]));
    round_trip(
        Button::LongPress { millis: 800 },
        map([("long-press", map([("millis", 800.into())]))]),
    );
    round_trip(
        Button::HTTPError {
            code: 404,
            text: None,
        },
        map([(
            "http-error",
            map([("code", 404.into()), ("text", Value::Null)]),
        )]),
    );
    round_trip(
        Button::Nothing {},
        map([("nothing", Value::Map(Default::default()))]),
    );
}

#[test]
fn enum_decoding_is_strict_about_shape() {
    let err = Button::from_value("nope".into()).unwrap_err();
    assert_eq!(err.kind, DataErrorKind::UnknownVariant("nope".into()));
    // Payload variants are not strings, unit variants are not maps.
    assert!(Button::from_value("level".into()).is_err());
    assert!(Button::from_value(map([("pressed", Value::Null)])).is_err());
    let two = map([("level", 1.into()), ("pressed", Value::Null)]);
    assert_eq!(
        Button::from_value(two).unwrap_err().kind,
        DataErrorKind::NotSingleEntry { len: 2 }
    );
    let err = Button::from_value(Value::Int(1)).unwrap_err();
    assert_eq!(
        err.kind,
        DataErrorKind::Expected {
            expected: Expected::Enum,
            found: ValueKind::Int
        }
    );
    assert!(Never::from_value("x".into()).is_err());
}

#[test]
fn unknown_fields_are_ignored() {
    let value = map([
        ("r", 1.into()),
        ("g", 2.into()),
        ("b", 3.into()),
        ("extra", true.into()),
    ]);
    assert_eq!(Rgb::from_value(value).unwrap(), Rgb { r: 1, g: 2, b: 3 });
}

#[test]
fn missing_option_and_default_fields_are_lenient() {
    let value = map([
        (
            "color",
            map([("r", 1.into()), ("g", 2.into()), ("b", 3.into())]),
        ),
        ("type", "x".into()),
    ]);
    let lamp = Lamp::from_value(value).unwrap();
    assert_eq!(lamp.label, None);
    assert_eq!(lamp.level, 0);
}

#[test]
fn other_missing_fields_are_errors_including_unit() {
    let err = Rgb::from_value(map([("r", 1.into()), ("g", 2.into())])).unwrap_err();
    assert_eq!(err.kind, DataErrorKind::MissingField("b".into()));
    assert!(err.path.is_empty());

    let err = HasUnit::from_value(map([])).unwrap_err();
    assert_eq!(err.kind, DataErrorKind::MissingField("unit".into()));

    let nested = map([("a", map([("c", Value::List(vec![]))]))]);
    let err = Deep::from_value(nested).unwrap_err();
    assert_eq!(err.path, [PathSegment::Field("a".into())]);
    assert_eq!(err.to_string(), ".a: missing field `b`");
}

#[test]
fn errors_carry_paths() {
    let nested = map([(
        "a",
        map([
            ("b", Value::Bytes(vec![])),
            (
                "c",
                Value::List(vec![1.into(), 2.into(), Value::from("three")]),
            ),
        ]),
    )]);
    let err = Deep::from_value(nested).unwrap_err();
    assert_eq!(
        err.path,
        [
            PathSegment::Field("a".into()),
            PathSegment::Field("c".into()),
            PathSegment::Index(2)
        ]
    );
    assert_eq!(err.to_string(), ".a.c[2]: expected int, found string");

    let err = Button::from_value(map([("long-press", map([("millis", "x".into())]))])).unwrap_err();
    assert_eq!(
        err.to_string(),
        ".long-press.millis: expected int, found string"
    );
    let err = BTreeMap::<String, u8>::from_value(map([("k", 300.into())])).unwrap_err();
    assert_eq!(err.to_string(), "[\"k\"]: 300 is out of range for u8");
}

#[test]
fn describe_struct_with_optional_fields() {
    assert_eq!(
        Lamp::describe(),
        Type::Struct {
            name: "Lamp".into(),
            fields: vec![
                field("color", Rgb::describe(), false),
                field("label", Type::Option(Box::new(Type::String)), true),
                field("level", Type::Int, true),
                field("type", Type::String, false),
            ],
        }
    );
}

#[test]
fn describe_enum_with_all_payload_kinds() {
    let Type::Enum { name, variants } = Button::describe() else {
        panic!("not an enum");
    };
    assert_eq!(name, "Button");
    assert_eq!(
        variants,
        [
            Variant {
                name: "pressed".into(),
                payload: Payload::Unit
            },
            Variant {
                name: "level".into(),
                payload: Payload::Newtype(Type::Int)
            },
            Variant {
                name: "long-press".into(),
                payload: Payload::Struct(vec![field("millis", Type::Int, false)])
            },
            Variant {
                name: "http-error".into(),
                payload: Payload::Struct(vec![
                    field("code", Type::Int, false),
                    field("text", Type::Option(Box::new(Type::String)), true),
                ])
            },
            Variant {
                name: "nothing".into(),
                payload: Payload::Struct(vec![])
            },
        ]
    );
}

#[test]
fn vec_u8_is_bytes_and_other_vecs_are_lists() {
    round_trip(vec![1u8, 2], Value::Bytes(vec![1, 2]));
    assert_eq!(Vec::<u8>::describe(), Type::Bytes);
    round_trip(vec![1u16, 2], Value::List(vec![1.into(), 2.into()]));
    assert_eq!(Vec::<u16>::describe(), Type::List(Box::new(Type::Int)));
    assert!(Vec::<u8>::from_value(Value::List(vec![])).is_err());
    assert_eq!(
        Vec::<Vec<u8>>::describe(),
        Type::List(Box::new(Type::Bytes))
    );
}

#[test]
fn integers_are_range_checked() {
    assert_eq!(
        u8::from_value(Value::Int(256)).unwrap_err().kind,
        DataErrorKind::OutOfRange {
            found: 256,
            ty: "u8"
        }
    );
    assert!(u32::from_value(Value::Int(-1)).is_err());
    assert_eq!(i8::from_value(Value::Int(-128)).unwrap(), -128);
    assert_eq!(i64::from_value(Value::Int(i64::MIN)).unwrap(), i64::MIN);
}

#[test]
fn integers_accept_whole_floats_in_range() {
    assert_eq!(u8::from_value(Value::Float(80.0)).unwrap(), 80);
    assert_eq!(i8::from_value(Value::Float(-128.0)).unwrap(), -128);
    assert_eq!(i64::from_value(Value::Float(-0.0)).unwrap(), 0);
    assert_eq!(
        i64::from_value(Value::Float(-9_223_372_036_854_775_808.0)).unwrap(),
        i64::MIN
    );
    // Fractional, non-finite and beyond i64: not an int.
    for bad in [80.5, f64::NAN, f64::INFINITY, 9_223_372_036_854_775_808.0] {
        assert_eq!(
            u8::from_value(Value::Float(bad)).unwrap_err().to_string(),
            "expected int, found float",
            "{bad}"
        );
        assert!(i64::from_value(Value::Float(bad)).is_err(), "{bad}");
    }
    // Whole but outside the type's range.
    assert_eq!(
        u8::from_value(Value::Float(300.0)).unwrap_err().kind,
        DataErrorKind::OutOfRange {
            found: 300,
            ty: "u8"
        }
    );
    assert!(u32::from_value(Value::Float(-1.0)).is_err());
    // Other kinds stay errors, and IDs stay strict.
    assert!(u8::from_value(Value::from("1")).is_err());
    assert!(CallId::from_value(Value::Float(1.0)).is_err());
}

#[test]
fn floats_accept_ints_and_may_be_non_finite() {
    round_trip(0.5f64, Value::Float(0.5));
    round_trip(0.5f32, Value::Float(0.5));
    assert_eq!(f64::from_value(Value::Int(1)).unwrap(), 1.0);
    assert_eq!(f32::from_value(Value::Int(-7)).unwrap(), -7.0);
    assert!(f64::from_value(Value::from("1")).is_err());
    assert!(f64::from_value(Value::Float(f64::NAN)).unwrap().is_nan());
    assert_eq!(f64::INFINITY.to_value(), Value::Float(f64::INFINITY));
}

#[test]
fn option_box_arc_and_value() {
    round_trip(None::<u8>, Value::Null);
    round_trip(Some(3u8), Value::Int(3));
    round_trip(Box::new(3u8), Value::Int(3));
    round_trip(std::sync::Arc::new(3u8), Value::Int(3));
    round_trip(Value::from("any"), Value::from("any"));
    assert_eq!(Value::describe(), Type::Value);
    assert_eq!(Option::<u8>::describe(), Type::Option(Box::new(Type::Int)));
}

#[test]
fn maps_use_string_like_keys() {
    let id: EntityId = "lamp".parse().unwrap();
    round_trip(
        BTreeMap::from([(id.clone(), 1u8)]),
        map([("lamp", 1.into())]),
    );
    round_trip(
        HashMap::from([("a".to_owned(), true)]),
        map([("a", true.into())]),
    );
    assert_eq!(
        BTreeMap::<String, bool>::describe(),
        Type::Map(Box::new(Type::Bool))
    );
    let err = BTreeMap::<EntityId, u8>::from_value(map([("bad id", 1.into())])).unwrap_err();
    assert!(matches!(err.kind, DataErrorKind::Name(_)), "{err}");
}

#[test]
fn names_validate_when_decoding() {
    round_trip(
        "living-room.lamp".parse::<EntityId>().unwrap(),
        "living-room.lamp".into(),
    );
    let err = EntityId::from_value("bad id".into()).unwrap_err();
    assert!(err.to_string().contains("invalid character"), "{err}");
}

#[test]
fn timestamps_and_durations_round_trip() {
    let ts = jiff::Timestamp::from_second(1_700_000_000).unwrap();
    round_trip(ts, Value::Timestamp(ts));
    assert_eq!(jiff::Timestamp::describe(), Type::Timestamp);

    let signed = jiff::SignedDuration::from_millis(-1500);
    round_trip(signed, Value::Duration(signed));

    let std = std::time::Duration::from_millis(1500);
    round_trip(
        std,
        Value::Duration(jiff::SignedDuration::from_millis(1500)),
    );
    assert_eq!(std::time::Duration::describe(), Type::Duration);
    assert_eq!(
        std::time::Duration::from_value(Value::Duration(signed))
            .unwrap_err()
            .kind,
        DataErrorKind::Negative
    );
    assert_eq!(
        std::time::Duration::MAX.to_value(),
        Value::Duration(jiff::SignedDuration::MAX)
    );
}

#[test]
fn ids_round_trip_every_u64() {
    for raw in [0, 1, u64::MAX, i64::MAX as u64, i64::MIN as u64] {
        let id = CallId(raw);
        assert_eq!(CallId::from_value(id.to_value()).unwrap(), id);
    }
    assert_eq!(CallId(u64::MAX).to_value(), Value::Int(-1));
}

#[test]
fn compile_fail() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/compile-fail/*.rs");
}

#[test]
fn result_follows_the_enum_rule() {
    round_trip(Ok::<u8, String>(5), map([("ok", Value::Int(5))]));
    round_trip(
        Err::<u8, String>("bad".into()),
        map([("err", "bad".into())]),
    );
    round_trip(Ok::<(), ()>(()), map([("ok", Value::Null)]));

    // Strict about the shape, like derived enums.
    assert!(matches!(
        Result::<u8, u8>::from_value("ok".into()).unwrap_err().kind,
        DataErrorKind::UnknownVariant(name) if name == "ok"
    ));
    assert!(matches!(
        Result::<u8, u8>::from_value(map([("Ok", 1.into())]))
            .unwrap_err()
            .kind,
        DataErrorKind::UnknownVariant(_)
    ));
    assert!(matches!(
        Result::<u8, u8>::from_value(map([("ok", 1.into()), ("err", 2.into())]))
            .unwrap_err()
            .kind,
        DataErrorKind::NotSingleEntry { len: 2 }
    ));
    assert!(Result::<u8, u8>::from_value(Value::Int(1)).is_err());

    // The error carries the path through the variant.
    let error = Result::<u8, String>::from_value(map([("ok", "x".into())])).unwrap_err();
    assert_eq!(error.path, [PathSegment::Variant("ok".into())]);
    assert_eq!(error.to_string(), ".ok: expected int, found string");
}

#[test]
fn describe_result() {
    assert_eq!(
        Result::<u8, String>::describe(),
        Type::Enum {
            name: "Result".into(),
            variants: vec![
                Variant {
                    name: "ok".into(),
                    payload: Payload::Newtype(Type::Int)
                },
                Variant {
                    name: "err".into(),
                    payload: Payload::Newtype(Type::String)
                },
            ]
        }
    );
}

#[test]
fn type_descriptions_follow_the_derive_mapping() {
    let ty = Type::Struct {
        name: "S".into(),
        fields: vec![
            field("a", Type::Option(Box::new(Type::Int)), true),
            field(
                "b",
                Type::Enum {
                    name: "E".into(),
                    variants: vec![
                        Variant {
                            name: "plain".into(),
                            payload: Payload::Unit,
                        },
                        Variant {
                            name: "wrapped".into(),
                            payload: Payload::Newtype(Type::List(Box::new(Type::Bytes))),
                        },
                        Variant {
                            name: "braced".into(),
                            payload: Payload::Struct(vec![field("x", Type::Value, false)]),
                        },
                    ],
                },
                false,
            ),
        ],
    };
    assert_eq!(Type::from_value(ty.to_value()).unwrap(), ty);
    assert_eq!(Type::Int.to_value(), Value::from("int"));
    assert_eq!(
        Type::Map(Box::new(Type::Bool)).to_value(),
        map([("map", "bool".into())])
    );
    // Recursive, so it says "anything" about itself.
    assert_eq!(Type::describe(), Type::Value);
    assert_eq!(Field::describe(), Type::Value);
}

#[test]
fn never_has_no_values() {
    assert_eq!(
        <!>::from_value(Value::Null).unwrap_err().kind,
        DataErrorKind::Never
    );
    assert_eq!(
        <!>::describe(),
        Type::Enum {
            name: "!".into(),
            variants: vec![]
        }
    );
}
