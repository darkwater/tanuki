//! Errors carried in answers.

use alloc::string::String;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// Why a registry or subscription request (answered by `Done`) failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum OpError {
    #[error("this session is not the instance's online provider")]
    NotProvider,
    #[error("no such instance")]
    NotFound,
    #[error("the instance is provided by another online session")]
    ProvidedByOther,
    #[error("subscription ID already in use on this connection")]
    DuplicateSubscription,
    #[error("no such subscription")]
    UnknownSubscription,
}

/// Why a method call failed outside the method itself. Domain errors are part
/// of the method's return value instead.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum CallError {
    #[error("no such interface instance")]
    NotProvided,
    #[error("the provider is offline (since {since})")]
    ProviderOffline { since: Timestamp },
    #[error("the provider disconnected before answering")]
    ProviderGone,
    #[error("the call timed out")]
    Timeout,
    #[error("the provider doesn't know this method")]
    UnknownMethod,
    #[error("the provider couldn't decode the arguments: {0}")]
    InvalidArguments(String),
    #[error("the request or its result exceeds the frame size limit")]
    TooLarge,
    /// Produced only by the client library when its connection to the server
    /// ends; never sent over the wire.
    #[serde(skip)]
    #[error("the connection to the server was lost")]
    Disconnected,
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::to_value;

    #[test]
    fn disconnected_never_appears_on_the_wire() {
        assert!(to_value(&CallError::Disconnected).is_err());
        assert!(to_value(&CallError::Timeout).is_ok());
    }

    #[test]
    fn too_large_is_a_wire_variant() {
        let value = to_value(&CallError::TooLarge).unwrap();
        assert_eq!(value, crate::Value::from("too_large"));
        assert_eq!(
            crate::from_value::<CallError>(&value).unwrap(),
            CallError::TooLarge
        );
    }
}
