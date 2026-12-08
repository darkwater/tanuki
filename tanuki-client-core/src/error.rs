use tanuki_protocol::{InstanceKey, RequestId, SubscriptionId};

/// Which message kind answers a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpectedAnswer {
    Done,
    Reply,
}

/// The server sent something that doesn't fit the client's state. The message
/// is ignored; the driver decides whether to close the connection.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    #[error("server message before the welcome")]
    NotWelcomed,
    #[error("second welcome")]
    SecondWelcome,
    #[error("answer for unknown {0}")]
    UnknownRequest(RequestId),
    #[error("wrong kind of answer for {request}, expected {expected:?}")]
    UnexpectedAnswer {
        request: RequestId,
        expected: ExpectedAnswer,
    },
    #[error("message for unknown {0}")]
    UnknownSubscription(SubscriptionId),
    #[error("message for instance not provided by this client: {0:?}")]
    UnknownInstance(InstanceKey),
}
