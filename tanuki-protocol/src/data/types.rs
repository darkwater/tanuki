//! Descriptions of [`Data`](super::Data) types: what a value of a type looks
//! like on the wire.

use alloc::{boxed::Box, string::String, vec::Vec};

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
