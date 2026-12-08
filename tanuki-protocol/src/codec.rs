//! Encoding messages as MessagePack, the only wire format. Binary WebSocket
//! frames carry one message each. Needs `std` (`rmp-serde`).

use alloc::vec::Vec;

use serde::{Serialize, de::DeserializeOwned};

#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("MessagePack encoding: {0}")]
    MessagePackEncode(#[from] rmp_serde::encode::Error),
    #[error("MessagePack decoding: {0}")]
    MessagePackDecode(#[from] rmp_serde::decode::Error),
    #[error("MessagePack decoding: trailing bytes after the message")]
    MessagePackTrailingBytes,
}

/// Structs are encoded as maps with field names.
pub fn encode_messagepack<T: Serialize>(message: &T) -> Result<Vec<u8>, CodecError> {
    Ok(rmp_serde::to_vec_named(message)?)
}

/// Decodes exactly one message; trailing bytes are an error.
pub fn decode_messagepack<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, CodecError> {
    let mut decoder = rmp_serde::Deserializer::new(bytes);
    let message = T::deserialize(&mut decoder)?;
    if decoder.get_ref().is_empty() {
        Ok(message)
    } else {
        Err(CodecError::MessagePackTrailingBytes)
    }
}
