//! Encoding messages as JSON (WebSocket text frames) and MessagePack (binary
//! frames).

use alloc::string::String;
#[cfg(feature = "std")]
use alloc::vec::Vec;

use serde::{Serialize, de::DeserializeOwned};

#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[cfg(feature = "std")]
    #[error("MessagePack encoding: {0}")]
    MessagePackEncode(#[from] rmp_serde::encode::Error),
    #[cfg(feature = "std")]
    #[error("MessagePack decoding: {0}")]
    MessagePackDecode(#[from] rmp_serde::decode::Error),
    #[cfg(feature = "std")]
    #[error("MessagePack decoding: trailing bytes after the message")]
    MessagePackTrailingBytes,
}

pub fn encode_json<T: Serialize>(message: &T) -> Result<String, CodecError> {
    Ok(serde_json::to_string(message)?)
}

pub fn decode_json<T: DeserializeOwned>(text: &str) -> Result<T, CodecError> {
    Ok(serde_json::from_str(text)?)
}

/// Structs are encoded as maps with field names, like JSON.
#[cfg(feature = "std")]
pub fn encode_messagepack<T: Serialize>(message: &T) -> Result<Vec<u8>, CodecError> {
    Ok(rmp_serde::to_vec_named(message)?)
}

/// Decodes exactly one message; trailing bytes are an error, as in JSON.
#[cfg(feature = "std")]
pub fn decode_messagepack<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, CodecError> {
    let mut decoder = rmp_serde::Deserializer::new(bytes);
    let message = T::deserialize(&mut decoder)?;
    if decoder.get_ref().is_empty() {
        Ok(message)
    } else {
        Err(CodecError::MessagePackTrailingBytes)
    }
}
