use tanuki_client_core::{FrameError, ProtocolError};
use tanuki_protocol::{CodecError, OpError};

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

/// Why a registry request (`provide_raw`) failed.
#[derive(Debug, thiserror::Error)]
pub enum RequestError {
    #[error("the connection to the server was lost")]
    Disconnected,
    #[error("the request exceeds the frame size limit")]
    TooLarge,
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
