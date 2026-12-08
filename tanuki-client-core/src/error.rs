use tanuki_protocol::{CodecError, InstanceKey, RequestId, SubscriptionId};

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

/// `set_online` for an instance this client doesn't provide (never provided,
/// revoked or removed).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("instance not provided by this client: {0:?}")]
pub struct NotProvided(pub InstanceKey);

/// A request couldn't be turned into a frame. The core's state is unchanged.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("the frame ({size} bytes) exceeds the frame size limit")]
    TooLarge { size: usize },
    #[error("couldn't encode the message: {0}")]
    Encode(#[from] CodecError),
    #[error(transparent)]
    NotProvided(#[from] NotProvided),
}

/// A received frame was rejected. The state is unchanged.
#[derive(Debug, thiserror::Error)]
pub enum ReceiveError {
    #[error("couldn't decode the frame: {0}")]
    Decode(#[from] CodecError),
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
}
