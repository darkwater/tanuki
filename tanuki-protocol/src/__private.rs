//! Helpers for the code `#[derive(Data)]` generates. Not public API.

use alloc::{
    collections::BTreeMap,
    string::{String, ToString},
    vec::Vec,
};

use crate::{
    Data, DataError, DataErrorKind, Field, InterfaceDescription, InterfaceName, MethodDescription,
    MethodName, PathSegment, Payload, ProviderError, Type, Value, Variant,
};

/// `!`, for the `Event` of interfaces without events. Generated code names it through this
/// alias, so the crates declaring interfaces don't need the `never_type` feature on compilers
/// where `!` isn't stable yet.
pub type Never = !;

pub fn map<const N: usize>(entries: [(&'static str, Value); N]) -> Value {
    Value::Map(
        entries
            .into_iter()
            .map(|(key, value)| (String::from(key), value))
            .collect(),
    )
}

pub fn unit_variant(name: &'static str) -> Value {
    Value::String(name.into())
}

pub fn variant(name: &'static str, payload: Value) -> Value {
    map([(name, payload)])
}

pub fn into_map(value: Value) -> Result<BTreeMap<String, Value>, DataError> {
    match value {
        Value::Map(map) => Ok(map),
        other => Err(DataError::expected(crate::ValueKind::Map, &other)),
    }
}

pub fn expect_null(value: Value) -> Result<(), DataError> {
    match value {
        Value::Null => Ok(()),
        other => Err(DataError::expected(crate::ValueKind::Null, &other)),
    }
}

/// Takes a field out of the map: missing fields use [`Data::missing`].
pub fn field<T: Data>(
    map: &mut BTreeMap<String, Value>,
    name: &'static str,
) -> Result<T, DataError> {
    match map.remove(name) {
        Some(value) => T::from_value(value).map_err(|e| e.at(PathSegment::Field(name.into()))),
        None => {
            T::missing().ok_or_else(|| DataError::new(DataErrorKind::MissingField(name.into())))
        }
    }
}

/// Like [`field`], for `#[data(default)]`.
pub fn field_or_default<T: Data + Default>(
    map: &mut BTreeMap<String, Value>,
    name: &'static str,
) -> Result<T, DataError> {
    match map.remove(name) {
        Some(value) => T::from_value(value).map_err(|e| e.at(PathSegment::Field(name.into()))),
        None => Ok(T::default()),
    }
}

pub fn single_entry(map: BTreeMap<String, Value>) -> Result<(String, Value), DataError> {
    let len = map.len();
    let mut entries = map.into_iter();
    match (entries.next(), entries.next()) {
        (Some(entry), None) => Ok(entry),
        _ => Err(DataError::new(DataErrorKind::NotSingleEntry { len })),
    }
}

#[must_use]
pub fn unknown_variant(name: String) -> DataError {
    DataError::new(DataErrorKind::UnknownVariant(name))
}

#[must_use]
pub fn expected_enum(found: &Value) -> DataError {
    DataError::expected(crate::Expected::Enum, found)
}

/// Adds the variant to the path of an error from decoding its payload.
pub fn in_variant<T>(
    name: &'static str,
    decode: impl FnOnce() -> Result<T, DataError>,
) -> Result<T, DataError> {
    decode().map_err(|e| e.at(PathSegment::Variant(name.into())))
}

#[must_use]
pub fn field_desc<T: Data>(name: &'static str, default: bool) -> Field {
    Field {
        name: name.into(),
        ty: T::describe(),
        optional: default || T::missing().is_some(),
    }
}

pub fn fields<const N: usize>(fields: [Field; N]) -> Vec<Field> {
    fields.into()
}

#[must_use]
pub fn struct_type<const N: usize>(name: &str, fields: [Field; N]) -> Type {
    Type::Struct {
        name: name.into(),
        fields: fields.into(),
    }
}

#[must_use]
pub fn variant_desc(name: &'static str, payload: Payload) -> Variant {
    Variant {
        name: name.into(),
        payload,
    }
}

#[must_use]
pub fn enum_type<const N: usize>(name: &str, variants: [Variant; N]) -> Type {
    Type::Enum {
        name: name.into(),
        variants: variants.into(),
    }
}

// Arguments of method calls (`#[interface]`).

/// Opens the argument map of a call; arguments decode like struct fields.
pub fn arguments(args: Value) -> Result<BTreeMap<String, Value>, ProviderError> {
    into_map(args).map_err(|e| ProviderError::InvalidArguments(e.to_string()))
}

/// Takes one argument out of the map, with [`field`]'s leniency for `Option`.
pub fn argument<T: Data>(
    arguments: &mut BTreeMap<String, Value>,
    name: &'static str,
) -> Result<T, ProviderError> {
    field(arguments, name).map_err(|e| ProviderError::InvalidArguments(e.to_string()))
}

#[must_use]
pub fn method_desc(name: &'static str, params: Vec<Field>, returns: Type) -> MethodDescription {
    MethodDescription {
        name: MethodName::from_static(name),
        params,
        returns,
    }
}

#[must_use]
pub fn interface_desc<const N: usize>(
    name: &'static str,
    properties: Type,
    event: Option<Type>,
    methods: [MethodDescription; N],
) -> InterfaceDescription {
    InterfaceDescription {
        name: InterfaceName::from_static(name),
        properties,
        event,
        methods: methods.into(),
    }
}
