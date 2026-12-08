//! Descriptions of [`Data`](super::Data) types: what a value of a type looks
//! like on the wire.

use alloc::{boxed::Box, string::String, vec::Vec};

use crate::{__private, Data, DataError, Value};

/// The shape of a type, written out inline. `name`s are for display only: the
/// Rust type name as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Type {
    Unit,
    Bool,
    /// Carries no range.
    Int,
    Float,
    String,
    Bytes,
    Timestamp,
    Duration,
    Option(Box<Type>),
    List(Box<Type>),
    /// String keys, values of the given type.
    Map(Box<Type>),
    Struct {
        name: String,
        fields: Vec<Field>,
    },
    Enum {
        name: String,
        variants: Vec<Variant>,
    },
    /// Anything.
    Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub ty: Type,
    /// May be left out when encoding: the field is `#[data(default)]` or its
    /// type decodes a missing field (`Option`).
    pub optional: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variant {
    /// The wire name (kebab-case).
    pub name: String,
    pub payload: Payload,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Payload {
    Unit,
    Newtype(Type),
    Struct(Vec<Field>),
}

// `Type` is recursive, so a derived `describe()` would never terminate. These
// impls follow the derive's mapping (see the spec's derive table) by hand, and
// `describe()` returns `Type::Value`: the shape is only a description, not
// something worth describing in turn.

impl Data for Type {
    fn to_value(&self) -> Value {
        match self {
            Self::Unit => __private::unit_variant("unit"),
            Self::Bool => __private::unit_variant("bool"),
            Self::Int => __private::unit_variant("int"),
            Self::Float => __private::unit_variant("float"),
            Self::String => __private::unit_variant("string"),
            Self::Bytes => __private::unit_variant("bytes"),
            Self::Timestamp => __private::unit_variant("timestamp"),
            Self::Duration => __private::unit_variant("duration"),
            Self::Option(inner) => __private::variant("option", inner.to_value()),
            Self::List(inner) => __private::variant("list", inner.to_value()),
            Self::Map(inner) => __private::variant("map", inner.to_value()),
            Self::Struct { name, fields } => __private::variant(
                "struct",
                __private::map([("name", name.to_value()), ("fields", fields.to_value())]),
            ),
            Self::Enum { name, variants } => __private::variant(
                "enum",
                __private::map([("name", name.to_value()), ("variants", variants.to_value())]),
            ),
            Self::Value => __private::unit_variant("value"),
        }
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        match value {
            Value::String(name) => match name.as_str() {
                "unit" => Ok(Self::Unit),
                "bool" => Ok(Self::Bool),
                "int" => Ok(Self::Int),
                "float" => Ok(Self::Float),
                "string" => Ok(Self::String),
                "bytes" => Ok(Self::Bytes),
                "timestamp" => Ok(Self::Timestamp),
                "duration" => Ok(Self::Duration),
                "value" => Ok(Self::Value),
                _ => Err(__private::unknown_variant(name)),
            },
            Value::Map(map) => {
                let (name, payload) = __private::single_entry(map)?;
                match name.as_str() {
                    "option" => __private::in_variant("option", || {
                        Ok(Self::Option(Data::from_value(payload)?))
                    }),
                    "list" => {
                        __private::in_variant("list", || Ok(Self::List(Data::from_value(payload)?)))
                    }
                    "map" => {
                        __private::in_variant("map", || Ok(Self::Map(Data::from_value(payload)?)))
                    }
                    "struct" => __private::in_variant("struct", || {
                        let mut map = __private::into_map(payload)?;
                        Ok(Self::Struct {
                            name: __private::field(&mut map, "name")?,
                            fields: __private::field(&mut map, "fields")?,
                        })
                    }),
                    "enum" => __private::in_variant("enum", || {
                        let mut map = __private::into_map(payload)?;
                        Ok(Self::Enum {
                            name: __private::field(&mut map, "name")?,
                            variants: __private::field(&mut map, "variants")?,
                        })
                    }),
                    _ => Err(__private::unknown_variant(name)),
                }
            }
            other => Err(__private::expected_enum(&other)),
        }
    }

    /// `Type::Value`: see above.
    fn describe() -> Type {
        Type::Value
    }
}

impl Data for Field {
    fn to_value(&self) -> Value {
        __private::map([
            ("name", self.name.to_value()),
            ("ty", self.ty.to_value()),
            ("optional", self.optional.to_value()),
        ])
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        let mut map = __private::into_map(value)?;
        Ok(Self {
            name: __private::field(&mut map, "name")?,
            ty: __private::field(&mut map, "ty")?,
            optional: __private::field(&mut map, "optional")?,
        })
    }

    /// `Type::Value`: see above.
    fn describe() -> Type {
        Type::Value
    }
}

impl Data for Variant {
    fn to_value(&self) -> Value {
        __private::map([
            ("name", self.name.to_value()),
            ("payload", self.payload.to_value()),
        ])
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        let mut map = __private::into_map(value)?;
        Ok(Self {
            name: __private::field(&mut map, "name")?,
            payload: __private::field(&mut map, "payload")?,
        })
    }

    /// `Type::Value`: see above.
    fn describe() -> Type {
        Type::Value
    }
}

impl Data for Payload {
    fn to_value(&self) -> Value {
        match self {
            Self::Unit => __private::unit_variant("unit"),
            Self::Newtype(ty) => __private::variant("newtype", ty.to_value()),
            Self::Struct(fields) => __private::variant("struct", fields.to_value()),
        }
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        match value {
            Value::String(name) => match name.as_str() {
                "unit" => Ok(Self::Unit),
                _ => Err(__private::unknown_variant(name)),
            },
            Value::Map(map) => {
                let (name, payload) = __private::single_entry(map)?;
                match name.as_str() {
                    "newtype" => __private::in_variant("newtype", || {
                        Ok(Self::Newtype(Data::from_value(payload)?))
                    }),
                    "struct" => __private::in_variant("struct", || {
                        Ok(Self::Struct(Data::from_value(payload)?))
                    }),
                    _ => Err(__private::unknown_variant(name)),
                }
            }
            other => Err(__private::expected_enum(&other)),
        }
    }

    /// `Type::Value`: see above.
    fn describe() -> Type {
        Type::Value
    }
}
