//! Encoding [`Value`](crate::Value)s as MessagePack, the only wire format. Binary WebSocket
//! frames carry one message each.
//!
//! The codec is built on the `rmp` marker and integer primitives and works in
//! `no_std` + `alloc`, so the server and embedded clients share it. It maps
//! the [`Value`](crate::Value) data model to bytes and back, nothing else: messages and
//! interface types get there through [`Data`](crate::Data).
//!
//! | `Value` | MessagePack |
//! |---|---|
//! | `Null` | `nil` |
//! | `Bool` | `true` / `false` |
//! | `Int` | the smallest integer form |
//! | `Float` | `float 64` (`float 32` is also read) |
//! | `String` | `str` |
//! | `Bytes` | `bin` |
//! | `List` | `array` |
//! | `Map` | `map` with `str` keys (sorted) |
//! | `Timestamp` | extension type −1 |
//! | `Duration` | extension type 1 |
//!
//! Extension types:
//!
//! - **Timestamp (−1)** is the MessagePack timestamp: ts32 (`fixext 4`, `u32`
//!   seconds) when there are no nanoseconds and the seconds fit, ts64
//!   (`fixext 8`, 30 bits of nanoseconds above 34 bits of seconds) when the
//!   seconds fit 34 bits, else ts96 (`ext 8`, length 12: `u32` nanoseconds,
//!   `i64` seconds). Nanoseconds are always `0..1e9` with seconds rounded
//!   down, so instants before 1970 have seconds one lower than their whole
//!   seconds.
//! - **Duration (1)** is `fixext 8` with the whole duration in `i64`
//!   nanoseconds (about ±292 years), else `ext 8`, length 12: `i64` seconds and
//!   `i32` nanoseconds with the sign of the seconds. Both are read.
//!
//! Any other extension type, an integer above `i64::MAX`, a map key that is
//! not a string and duplicate map keys are decode errors. The decoder takes
//! untrusted frames: nesting is limited to 128 levels, every length prefix is
//! checked against the remaining input before anything is allocated, and
//! trailing bytes are rejected.
mod decoder;
mod encoder;

use alloc::vec::Vec;

pub use self::{decoder::DecodeError, decoder::decode, encoder::EncodeError, encoder::encode};
use crate::{Data, DataError};

/// The most bytes a client may send in one frame. Provisional.
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

/// Why a message could not become a frame or a frame a message.
#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("MessagePack encoding: {0}")]
    MessagePackEncode(#[from] EncodeError),
    #[error("MessagePack decoding: {0}")]
    MessagePackDecode(#[from] DecodeError),
    /// The frame is valid MessagePack but not a message of the expected type.
    #[error("not a valid message: {0}")]
    Data(#[from] DataError),
}

/// A message as a frame: `encode(&message.to_value())`.
pub fn encode_messagepack<T: Data>(message: &T) -> Result<Vec<u8>, CodecError> {
    Ok(encode(&message.to_value())?)
}

/// Decodes exactly one message: `T::from_value(decode(bytes)?)`.
pub fn decode_messagepack<T: Data>(bytes: &[u8]) -> Result<T, CodecError> {
    Ok(T::from_value(decode(bytes)?)?)
}
