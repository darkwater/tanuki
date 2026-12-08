//! Errors carried in answers.

use alloc::string::String;

use jiff::Timestamp;

use crate::Data;

/// Why a registry or subscription request (answered by `Done`) failed.
#[derive(Clone, Debug, PartialEq, Eq, Data, thiserror::Error)]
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

/// Why a provider could not answer an `Invoke`, as it sends it in `Return`.
/// Domain errors are part of the method's return value instead.
#[derive(Clone, Debug, PartialEq, Eq, Data, thiserror::Error)]
pub enum ProviderError {
    #[error("the provider doesn't know this method")]
    UnknownMethod,
    #[error("the provider couldn't decode the arguments: {0}")]
    InvalidArguments(String),
    #[error("the result exceeds the frame size limit")]
    TooLarge,
}

/// Why a method call failed outside the method itself, as the server answers
/// it in `Reply`: its own failures, and a provider's [`ProviderError`].
#[derive(Clone, Debug, PartialEq, Eq, Data, thiserror::Error)]
pub enum RemoteError {
    // From the server.
    #[error("no such interface instance")]
    NotProvided,
    #[error("the provider is offline (since {since})")]
    ProviderOffline { since: Timestamp },
    #[error("the instance was pushed without a session; nobody can answer")]
    ProviderPushed,
    #[error("the provider disconnected before answering")]
    ProviderGone,
    #[error("the call timed out")]
    Timeout,
    // From the provider.
    #[error("the provider doesn't know this method")]
    UnknownMethod,
    #[error("the provider couldn't decode the arguments: {0}")]
    InvalidArguments(String),
    #[error("the result exceeds the frame size limit")]
    TooLarge,
}

impl From<ProviderError> for RemoteError {
    fn from(error: ProviderError) -> Self {
        match error {
            ProviderError::UnknownMethod => Self::UnknownMethod,
            ProviderError::InvalidArguments(message) => Self::InvalidArguments(message),
            ProviderError::TooLarge => Self::TooLarge,
        }
    }
}
