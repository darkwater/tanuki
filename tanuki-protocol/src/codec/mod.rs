//! Encoding messages as MessagePack, the only wire format. Binary WebSocket
//! frames carry one message each.
//!
//! The codec is built on the `rmp` marker and integer primitives and works in
//! `no_std` + `alloc`, so the server and embedded clients share it. It follows
//! the data model of [`to_value`](crate::to_value): not human-readable,
//! structs as maps with field names, bytes as `bin`, integers in their smallest
//! encoding, `None` and `()` as `nil`, unit variants as strings and other enum
//! variants as single-entry maps. Extension types are rejected.
mod de;
mod ser;

use alloc::vec::Vec;

use serde::{Serialize, de::DeserializeOwned};

pub use self::{de::DecodeError, ser::EncodeError};

/// The most bytes a client may send in one frame. Provisional.
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("MessagePack encoding: {0}")]
    MessagePackEncode(#[from] EncodeError),
    #[error("MessagePack decoding: {0}")]
    MessagePackDecode(#[from] DecodeError),
    #[error("MessagePack decoding: trailing bytes after the message")]
    MessagePackTrailingBytes,
}

/// Structs are encoded as maps with field names.
pub fn encode_messagepack<T: Serialize>(message: &T) -> Result<Vec<u8>, CodecError> {
    Ok(ser::to_vec(message)?)
}

/// Decodes exactly one message; trailing bytes are an error. Nesting deeper
/// than 128 levels and collection lengths the input cannot back are errors.
pub fn decode_messagepack<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, CodecError> {
    let mut deserializer = de::Deserializer::new(bytes);
    let message = T::deserialize(&mut deserializer)?;
    if deserializer.is_empty() {
        Ok(message)
    } else {
        Err(CodecError::MessagePackTrailingBytes)
    }
}
