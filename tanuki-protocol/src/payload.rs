//! Conversion between Serde types and [`Value`].
//!
//! The result is exactly what `rmp_serde` would encode: both directions report
//! themselves as *not* human-readable, and [`Value::Bytes`] comes only from
//! `serialize_bytes` (e.g. `serde_bytes`). Every sequence, `Vec<u8>` included,
//! is a list.
mod de;
mod ser;

use alloc::string::{String, ToString};
use core::fmt::Display;

use serde::{Serialize, de::DeserializeOwned};

use crate::{NonFiniteFloat, Value};

#[derive(Debug, thiserror::Error)]
pub enum PayloadError {
    /// A type did not match, a field was missing, or a Serde implementation
    /// reported its own error.
    #[error("{0}")]
    Message(String),
    #[error("integer exceeds the signed 64-bit runtime range")]
    IntegerOverflow,
    #[error(transparent)]
    Float(#[from] NonFiniteFloat),
    #[error("map keys must be strings")]
    MapKey,
}

impl serde::ser::Error for PayloadError {
    fn custom<T: Display>(message: T) -> Self {
        Self::Message(message.to_string())
    }
}

impl serde::de::Error for PayloadError {
    fn custom<T: Display>(message: T) -> Self {
        Self::Message(message.to_string())
    }
}

/// Converts any Serde type, including [`Value`] itself, into a [`Value`].
pub fn to_value<T: Serialize + ?Sized>(value: &T) -> Result<Value, PayloadError> {
    value.serialize(ser::ValueSerializer::root())
}

/// Converts a [`Value`] into any Serde type, including [`Value`] itself.
pub fn from_value<T: DeserializeOwned>(value: &Value) -> Result<T, PayloadError> {
    T::deserialize(de::ValueDeserializer(value))
}
