//! `#[interface]` through the facade, without a server: descriptions, derives
//! and `Serve::dispatch` driven directly.

use std::{cell::Cell, rc::Rc};

use tanuki::{
    Data, DataErrorKind, Field, Interface, InterfaceDescription, MethodDescription, MethodName,
    Payload, ProviderError, Serve, Type, Value, Variant,
};

#[tanuki::interface("test.thermostat")]
pub mod thermostat {
    /// A helper type: it gets the derives like everything in the module.
    pub enum Unit {
        Celsius,
        Fahrenheit,
    }

    pub struct TooHot {
        pub limit: i32,
    }

    pub struct Properties {
        pub target: i32,
        pub unit: Unit,
    }

    pub enum Event {
        Overheated { degrees: i32 },
        Reset,
    }

    pub trait Methods {
        async fn reset(&self);
        async fn set(&self, target: i32, unit: Unit);
        async fn nudge(&self, delta: i32, note: Option<String>);
        async fn try_set(&self, target: i32) -> Result<i32, TooHot>;
    }
}

use thermostat::{Event, Properties, TooHot, Unit};

/// Not `Send`: `Serve` must not need it.
struct Local {
    target: Rc<Cell<i32>>,
    note: Rc<Cell<Option<String>>>,
}

impl Local {
    fn new() -> Self {
        Self {
            target: Rc::new(Cell::new(20)),
            note: Rc::new(Cell::new(None)),
        }
    }
}

impl thermostat::Methods for Local {
    async fn reset(&self) {
        self.target.set(20);
    }

    async fn set(&self, target: i32, unit: Unit) {
        self.target.set(match unit {
            Unit::Celsius => target,
            Unit::Fahrenheit => (target - 32) * 5 / 9,
        });
    }

    async fn nudge(&self, delta: i32, note: Option<String>) {
        self.target.set(self.target.get() + delta);
        self.note.set(note);
    }

    async fn try_set(&self, target: i32) -> Result<i32, TooHot> {
        if target > 30 {
            return Err(TooHot { limit: 30 });
        }
        self.target.set(target);
        Ok(target)
    }
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

fn dispatch(provider: &Local, method: &str, args: Value) -> Result<Value, ProviderError> {
    let method: MethodName = method.parse().unwrap();
    block_on(<thermostat::Interface as Serve<Local>>::dispatch(
        provider, &method, args,
    ))
}

fn map<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::from_iter(entries)
}

fn field(name: &str, ty: Type, optional: bool) -> Field {
    Field {
        name: name.into(),
        ty,
        optional,
    }
}

fn method(name: &str, params: Vec<Field>, returns: Type) -> MethodDescription {
    MethodDescription {
        name: name.parse().unwrap(),
        params,
        returns,
    }
}

fn variant(name: &str, payload: Payload) -> Variant {
    Variant {
        name: name.into(),
        payload,
    }
}

fn unit_type() -> Type {
    Type::Enum {
        name: "Unit".into(),
        variants: vec![
            variant("celsius", Payload::Unit),
            variant("fahrenheit", Payload::Unit),
        ],
    }
}

fn too_hot_type() -> Type {
    Type::Struct {
        name: "TooHot".into(),
        fields: vec![field("limit", Type::Int, false)],
    }
}

#[test]
fn describes_the_interface() {
    let expected = InterfaceDescription {
        name: "test.thermostat".parse().unwrap(),
        properties: Type::Struct {
            name: "Properties".into(),
            fields: vec![
                field("target", Type::Int, false),
                field("unit", unit_type(), false),
            ],
        },
        event: Some(Type::Enum {
            name: "Event".into(),
            variants: vec![
                variant(
                    "overheated",
                    Payload::Struct(vec![field("degrees", Type::Int, false)]),
                ),
                variant("reset", Payload::Unit),
            ],
        }),
        methods: vec![
            method("reset", vec![], Type::Unit),
            method(
                "set",
                vec![
                    field("target", Type::Int, false),
                    field("unit", unit_type(), false),
                ],
                Type::Unit,
            ),
            method(
                "nudge",
                vec![
                    field("delta", Type::Int, false),
                    field("note", Type::Option(Box::new(Type::String)), true),
                ],
                Type::Unit,
            ),
            method(
                "try_set",
                vec![field("target", Type::Int, false)],
                Type::Enum {
                    name: "Result".into(),
                    variants: vec![
                        variant("ok", Payload::Newtype(Type::Int)),
                        variant("err", Payload::Newtype(too_hot_type())),
                    ],
                },
            ),
        ],
    };
    assert_eq!(thermostat::Interface::describe(), expected);
    assert_eq!(thermostat::Interface::NAME, "test.thermostat");
}

#[test]
fn descriptions_are_data() {
    let description = thermostat::Interface::describe();
    let value = description.to_value();
    assert_eq!(
        InterfaceDescription::from_value(value).unwrap(),
        description
    );
    // `Type` is recursive, so it describes itself as "anything".
    let Type::Struct { name, fields } = InterfaceDescription::describe() else {
        panic!("a struct");
    };
    assert_eq!(name, "InterfaceDescription");
    assert_eq!(fields[1].name, "properties");
    assert_eq!(fields[1].ty, Type::Value);
}

#[test]
fn the_module_items_have_the_derives() {
    let properties = Properties {
        target: 21,
        unit: Unit::Celsius,
    };
    assert_eq!(properties.clone(), properties);
    assert_ne!(
        properties,
        Properties {
            target: 22,
            ..properties.clone()
        }
    );
    assert_eq!(
        format!("{:?}", Event::Overheated { degrees: 40 }),
        "Overheated { degrees: 40 }"
    );
    assert_eq!(
        properties.to_value(),
        map([("target", Value::Int(21)), ("unit", "celsius".into())])
    );
    assert_eq!(
        Properties::from_value(properties.to_value()).unwrap(),
        properties
    );
}

#[test]
fn dispatch_decodes_arguments_by_name() {
    let local = Local::new();
    let reply = dispatch(
        &local,
        "set",
        map([("unit", "fahrenheit".into()), ("target", Value::Int(212))]),
    );
    assert_eq!(reply, Ok(Value::Null));
    assert_eq!(local.target.get(), 100);
}

#[test]
fn dispatch_without_parameters_takes_an_empty_map() {
    let local = Local::new();
    local.target.set(5);
    assert_eq!(dispatch(&local, "reset", map([])), Ok(Value::Null));
    assert_eq!(local.target.get(), 20);
}

#[test]
fn an_omitted_option_argument_is_none() {
    let local = Local::new();
    local.note.set(Some("old".into()));
    assert_eq!(
        dispatch(&local, "nudge", map([("delta", Value::Int(2))])),
        Ok(Value::Null)
    );
    assert_eq!(local.target.get(), 22);
    assert_eq!(local.note.take(), None);

    dispatch(
        &local,
        "nudge",
        map([("delta", Value::Int(1)), ("note", "warmer".into())]),
    )
    .unwrap();
    assert_eq!(local.note.take(), Some("warmer".into()));
}

#[test]
fn unknown_arguments_are_ignored() {
    let local = Local::new();
    let args = map([("delta", Value::Int(1)), ("extra", Value::Bool(true))]);
    assert_eq!(dispatch(&local, "nudge", args), Ok(Value::Null));
}

#[test]
fn a_missing_required_argument_is_invalid() {
    let local = Local::new();
    let Err(ProviderError::InvalidArguments(message)) =
        dispatch(&local, "set", map([("target", Value::Int(1))]))
    else {
        panic!("expected InvalidArguments");
    };
    assert!(message.contains("unit"), "{message}");
    assert_eq!(local.target.get(), 20);
}

#[test]
fn badly_typed_or_shaped_arguments_are_invalid() {
    let local = Local::new();
    let wrong_type = map([("target", "hot".into()), ("unit", "celsius".into())]);
    assert!(matches!(
        dispatch(&local, "set", wrong_type),
        Err(ProviderError::InvalidArguments(m)) if m.contains(".target")
    ));
    assert!(matches!(
        dispatch(&local, "set", Value::Int(1)),
        Err(ProviderError::InvalidArguments(_))
    ));
}

#[test]
fn an_unknown_method_is_reported() {
    let local = Local::new();
    assert_eq!(
        dispatch(&local, "explode", map([])),
        Err(ProviderError::UnknownMethod)
    );
}

#[test]
fn return_values_are_encoded() {
    let local = Local::new();
    assert_eq!(
        dispatch(&local, "try_set", map([("target", Value::Int(25))])),
        Ok(map([("ok", Value::Int(25))]))
    );
    assert_eq!(
        dispatch(&local, "try_set", map([("target", Value::Int(35))])),
        Ok(map([("err", map([("limit", Value::Int(30))]))]))
    );
}

#[tanuki::interface("test.flag")]
pub mod flag {
    pub struct Properties {
        pub raised: bool,
    }
}

struct Anything;

fn assert_methods<T: flag::Methods>() {}

#[test]
fn without_events_and_methods() {
    // `type Event = !`: this only compiles if it is.
    let _: fn(<flag::Interface as Interface>::Event) -> ! = |never| match never {};
    let description = flag::Interface::describe();
    assert_eq!(description.event, None);
    assert!(description.methods.is_empty());
    assert_eq!(description.name.as_str(), "test.flag");
    // The blanket impl: any type is a provider of it.
    assert_methods::<Anything>();
    assert_eq!(
        <flag::Interface as Interface>::Event::from_value(Value::Null)
            .unwrap_err()
            .kind,
        DataErrorKind::Never
    );
}

#[test]
fn serving_an_interface_without_methods_knows_none() {
    let method: MethodName = "set".parse().unwrap();
    let reply = block_on(<flag::Interface as Serve<Anything>>::dispatch(
        &Anything,
        &method,
        Value::Null,
    ));
    assert_eq!(reply, Err(ProviderError::UnknownMethod));
}
