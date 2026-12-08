//! Built-in `Data` impls.
//!
//! - `u64`, `usize` and friends are deliberately missing (see the module docs).
//! - Numbers are loose, because JSON doesn't tell `4` from `4.0`: a float
//!   also decodes from an `Int`, and an integer type also from a `Float` that
//!   is whole and in the type's range (`80.0` is `80`). `80.5` and
//!   `300.0` for a `u8` are errors. The ID types stay strict (`Int` only).
//!   Otherwise decoding is strict: byte strings only from `Bytes`.
//! - `Vec<u8>` is `Bytes` through specialization; every other `Vec<T>` is a
//!   `List`.
//! - `Result<T, E>` follows the enum rule: `{"ok": ..}` / `{"err": ..}`.
//! - A negative `Value::Duration` is rejected when decoding a
//!   `core::time::Duration` (`DataErrorKind::Negative`); encoding one beyond
//!   `SignedDuration::MAX` saturates.

use alloc::{boxed::Box, collections::BTreeMap, string::String, sync::Arc, vec::Vec};
#[cfg(feature = "std")]
use core::hash::{BuildHasher, Hash};

use jiff::{SignedDuration, Timestamp};

use crate::{
    __private, Data, DataError, DataErrorKind, PathSegment, Payload, Type, Value, ValueKind,
};

impl Data for () {
    fn to_value(&self) -> Value {
        Value::Null
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        match value {
            Value::Null => Ok(()),
            other => Err(DataError::expected(ValueKind::Null, &other)),
        }
    }

    fn describe() -> Type {
        Type::Unit
    }
}

/// `!` has no values: it is the `Event` of an interface without events.
impl Data for ! {
    fn to_value(&self) -> Value {
        match *self {}
    }

    fn from_value(_: Value) -> Result<Self, DataError> {
        Err(DataError::new(DataErrorKind::Never))
    }

    /// An enum without variants. Never consulted: interface descriptions use
    /// `event: None` instead of describing `!`.
    fn describe() -> Type {
        __private::enum_type("!", [])
    }
}

impl Data for bool {
    fn to_value(&self) -> Value {
        Value::Bool(*self)
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        match value {
            Value::Bool(b) => Ok(b),
            other => Err(DataError::expected(ValueKind::Bool, &other)),
        }
    }

    fn describe() -> Type {
        Type::Bool
    }
}

macro_rules! int_impls {
    ($($ty:ident),*) => {$(
        impl Data for $ty {
            fn to_value(&self) -> Value {
                Value::Int(i64::from(*self))
            }

            fn from_value(value: Value) -> Result<Self, DataError> {
                match value {
                    Value::Int(found) => Self::try_from(found).map_err(|_| {
                        DataError::new(DataErrorKind::OutOfRange {
                            found,
                            ty: stringify!($ty),
                        })
                    }),
                    Value::Float(found) => float_to_int(found).and_then(|whole| {
                        Self::try_from(whole).map_err(|_| {
                            DataError::new(DataErrorKind::OutOfRange {
                                found: whole,
                                ty: stringify!($ty),
                            })
                        })
                    }),
                    other => Err(DataError::expected(ValueKind::Int, &other)),
                }
            }

            fn describe() -> Type {
                Type::Int
            }
        }
    )*};
}

/// The `i64` a float stands for, if it is finite, whole and fits. Anything
/// else is reported as not being an int.
fn float_to_int(float: f64) -> Result<i64, DataError> {
    // -2^63 is exactly representable; 2^63 is the first float above `i64::MAX`.
    const LOW: f64 = -9_223_372_036_854_775_808.0;
    const HIGH: f64 = 9_223_372_036_854_775_808.0;
    // `fract` isn't in `core`: in range, whole means the round trip is exact.
    if (LOW..HIGH).contains(&float) && (float as i64) as f64 == float {
        Ok(float as i64)
    } else {
        Err(DataError::expected(ValueKind::Int, &Value::Float(float)))
    }
}

int_impls!(i8, i16, i32, i64, u8, u16, u32);

impl Data for f64 {
    fn to_value(&self) -> Value {
        Value::Float(*self)
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        match value {
            Value::Float(f) => Ok(f),
            Value::Int(i) => Ok(i as f64),
            other => Err(DataError::expected(ValueKind::Float, &other)),
        }
    }

    fn describe() -> Type {
        Type::Float
    }
}

impl Data for f32 {
    fn to_value(&self) -> Value {
        Value::Float(f64::from(*self))
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        // Rounds to the nearest `f32`, which is what narrowing a float means.
        f64::from_value(value).map(|f| f as f32)
    }

    fn describe() -> Type {
        Type::Float
    }
}

impl Data for String {
    fn to_value(&self) -> Value {
        Value::String(self.clone())
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        match value {
            Value::String(s) => Ok(s),
            other => Err(DataError::expected(ValueKind::String, &other)),
        }
    }

    fn describe() -> Type {
        Type::String
    }
}

impl<T: Data> Data for Vec<T> {
    default fn to_value(&self) -> Value {
        Value::List(self.iter().map(T::to_value).collect())
    }

    default fn from_value(value: Value) -> Result<Self, DataError> {
        match value {
            Value::List(items) => items
                .into_iter()
                .enumerate()
                .map(|(index, item)| {
                    T::from_value(item).map_err(|e| e.at(PathSegment::Index(index)))
                })
                .collect(),
            other => Err(DataError::expected(ValueKind::List, &other)),
        }
    }

    default fn describe() -> Type {
        Type::List(Box::new(T::describe()))
    }
}

impl Data for Vec<u8> {
    fn to_value(&self) -> Value {
        Value::Bytes(self.clone())
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        match value {
            Value::Bytes(bytes) => Ok(bytes),
            other => Err(DataError::expected(ValueKind::Bytes, &other)),
        }
    }

    fn describe() -> Type {
        Type::Bytes
    }
}

impl<T: Data> Data for Option<T> {
    fn to_value(&self) -> Value {
        self.as_ref().map_or(Value::Null, T::to_value)
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        match value {
            Value::Null => Ok(None),
            other => T::from_value(other).map(Some),
        }
    }

    fn describe() -> Type {
        Type::Option(Box::new(T::describe()))
    }

    fn missing() -> Option<Self> {
        Some(None)
    }
}

impl<T: Data> Data for Box<T> {
    fn to_value(&self) -> Value {
        T::to_value(self)
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        T::from_value(value).map(Box::new)
    }

    fn describe() -> Type {
        T::describe()
    }

    fn missing() -> Option<Self> {
        T::missing().map(Box::new)
    }
}

impl<T: Data> Data for Arc<T> {
    fn to_value(&self) -> Value {
        T::to_value(self)
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        T::from_value(value).map(Arc::new)
    }

    fn describe() -> Type {
        T::describe()
    }

    fn missing() -> Option<Self> {
        T::missing().map(Arc::new)
    }
}

impl<T: Data, E: Data> Data for Result<T, E> {
    fn to_value(&self) -> Value {
        match self {
            Ok(value) => __private::variant("ok", value.to_value()),
            Err(error) => __private::variant("err", error.to_value()),
        }
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        match value {
            Value::String(name) => Err(__private::unknown_variant(name)),
            Value::Map(map) => {
                let (name, payload) = __private::single_entry(map)?;
                match name.as_str() {
                    "ok" => __private::in_variant("ok", || T::from_value(payload).map(Ok)),
                    "err" => __private::in_variant("err", || E::from_value(payload).map(Err)),
                    _ => Err(__private::unknown_variant(name)),
                }
            }
            other => Err(__private::expected_enum(&other)),
        }
    }

    fn describe() -> Type {
        __private::enum_type(
            "Result",
            [
                __private::variant_desc("ok", Payload::Newtype(T::describe())),
                __private::variant_desc("err", Payload::Newtype(E::describe())),
            ],
        )
    }
}

impl Data for Value {
    fn to_value(&self) -> Value {
        self.clone()
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        Ok(value)
    }

    fn describe() -> Type {
        Type::Value
    }
}

/// A map key: anything that is a string on the wire.
pub trait MapKey: Sized {
    fn to_key(&self) -> String;
    fn from_key(key: String) -> Result<Self, DataError>;
}

impl MapKey for String {
    fn to_key(&self) -> String {
        self.clone()
    }

    fn from_key(key: String) -> Result<Self, DataError> {
        Ok(key)
    }
}

/// Decodes the entries of a map value; an error is located at the entry's key.
fn decode_entries<K: MapKey, V: Data>(
    value: Value,
) -> Result<impl Iterator<Item = Result<(K, V), DataError>>, DataError> {
    match value {
        Value::Map(entries) => Ok(entries.into_iter().map(|(key, value)| {
            let key = K::from_key(key)?;
            match V::from_value(value) {
                Ok(value) => Ok((key, value)),
                Err(e) => Err(e.at(PathSegment::Key(key.to_key()))),
            }
        })),
        other => Err(DataError::expected(ValueKind::Map, &other)),
    }
}

impl<K: MapKey + Ord, V: Data> Data for BTreeMap<K, V> {
    fn to_value(&self) -> Value {
        Value::Map(
            self.iter()
                .map(|(k, v)| (k.to_key(), v.to_value()))
                .collect(),
        )
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        decode_entries(value)?.collect()
    }

    fn describe() -> Type {
        Type::Map(Box::new(V::describe()))
    }
}

#[cfg(feature = "std")]
impl<K: MapKey + Eq + Hash, V: Data, S: BuildHasher + Default> Data
    for std::collections::HashMap<K, V, S>
{
    fn to_value(&self) -> Value {
        Value::Map(
            self.iter()
                .map(|(k, v)| (k.to_key(), v.to_value()))
                .collect(),
        )
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        decode_entries(value)?.collect()
    }

    fn describe() -> Type {
        Type::Map(Box::new(V::describe()))
    }
}

impl Data for Timestamp {
    fn to_value(&self) -> Value {
        Value::Timestamp(*self)
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        match value {
            Value::Timestamp(t) => Ok(t),
            other => Err(DataError::expected(ValueKind::Timestamp, &other)),
        }
    }

    fn describe() -> Type {
        Type::Timestamp
    }
}

impl Data for SignedDuration {
    fn to_value(&self) -> Value {
        Value::Duration(*self)
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        match value {
            Value::Duration(d) => Ok(d),
            other => Err(DataError::expected(ValueKind::Duration, &other)),
        }
    }

    fn describe() -> Type {
        Type::Duration
    }
}

impl Data for core::time::Duration {
    fn to_value(&self) -> Value {
        Value::Duration(SignedDuration::try_from(*self).unwrap_or(SignedDuration::MAX))
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        let duration = SignedDuration::from_value(value)?;
        Self::try_from(duration).map_err(|_| DataError::new(DataErrorKind::Negative))
    }

    fn describe() -> Type {
        Type::Duration
    }
}

#[cfg(feature = "bytes")]
impl Data for bytes::Bytes {
    fn to_value(&self) -> Value {
        Value::Bytes(self.to_vec())
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        Vec::<u8>::from_value(value).map(Self::from)
    }

    fn describe() -> Type {
        Type::Bytes
    }
}
