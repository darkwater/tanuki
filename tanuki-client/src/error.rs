use tanuki_client_core::{FrameError, ProtocolError};
use tanuki_protocol::{CodecError, DataError, InterfaceName, OpError, RemoteError};

/// Why a [`Connection`](crate::Connection) ended. The cause comes out
/// exactly once, here; the [`Client`](crate::Client) stores none.
#[derive(Debug, thiserror::Error)]
pub enum ConnectionError<E> {
    #[error("transport error: {0}")]
    Transport(E),
    #[error("couldn't decode a server frame: {0}")]
    Decode(CodecError),
    #[error("protocol violation by the server: {0}")]
    Protocol(ProtocolError),
    #[error("the server ended the connection")]
    Closed,
}

/// What a method call returns when it fails outside the method itself. Domain
/// errors are part of the method's return value instead.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum CallError {
    #[error("the connection to the server was lost")]
    Disconnected,
    /// Our request exceeds the frame size limit; nothing was sent.
    #[error("the request exceeds the frame size limit")]
    TooLarge,
    /// The reply is not the type the typed layer expected.
    #[error("couldn't decode the reply: {0}")]
    InvalidReply(DataError),
    #[error(transparent)]
    Remote(RemoteError),
}

/// Why a registry request (`provide`, `watch`) failed.
#[derive(Debug, thiserror::Error)]
pub enum RequestError {
    #[error("the connection to the server was lost")]
    Disconnected,
    #[error("the request exceeds the frame size limit")]
    TooLarge,
    /// One `provide` call named an interface twice; nothing was sent and the
    /// implementation wasn't built.
    #[error("the interface {0} is provided twice in one call")]
    DuplicateInterface(InterfaceName),
    /// Not expected: providing always takes over from the current provider.
    #[error("the server rejected the request: {0}")]
    Rejected(OpError),
}

/// Why a request couldn't be queued.
#[derive(Debug)]
pub(crate) enum SendError {
    Disconnected,
    Frame(FrameError),
}
