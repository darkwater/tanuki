//! WebSocket connections: handshake and the pumps between a socket and the
//! core's task. Everything is MessagePack in binary frames.

use std::{future::pending, time::Duration};

use axum::{
    Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{CloseFrame, Message, WebSocket},
    },
    response::Response,
    routing::get,
};
use futures_util::{SinkExt, StreamExt, stream::SplitSink};
use tanuki_protocol::{
    ClientMessage, ClientName, CodecError, Handshake, MAX_FRAME, ServerMessage, SessionId,
    decode_messagepack, encode_messagepack,
};
use tokio::{
    sync::{mpsc, oneshot},
    time::{Instant, MissedTickBehavior, interval_at, timeout},
};
use tracing::{debug, info, warn};

use crate::runtime::{CoreHandle, OUTBOX_CAPACITY};

/// The path the WebSocket is served at. Provisional.
pub const PATH: &str = "/ws";

/// Close code: the peer broke the protocol.
const POLICY_VIOLATION: u16 = 1008;
/// Close code: the peer sent a text frame; only binary frames are accepted.
const UNSUPPORTED_DATA: u16 = 1003;
/// Close code: a frame's payload couldn't be decoded.
const INVALID_PAYLOAD: u16 = 1007;
/// Close code: the peer sent a frame over [`MAX_FRAME`].
const MESSAGE_TOO_BIG: u16 = 1009;
/// Close code: the server is dropping the connection.
const GOING_AWAY: u16 = 1001;
/// A close reason must fit in a control frame together with the code.
const MAX_REASON_BYTES: usize = 123;
/// How long to wait for the writer to say goodbye once the reader is done.
const WRITER_GRACE: Duration = Duration::from_secs(5);

/// Timeouts of a connection. The defaults are provisional.
#[derive(Clone, Debug)]
pub struct Config {
    /// How long a new connection has to send its handshake.
    pub handshake_timeout: Duration,
    /// How often the server pings.
    pub ping_interval: Duration,
    /// A peer sending no frame at all for this long is considered dead.
    pub peer_silence: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            handshake_timeout: Duration::from_secs(10),
            ping_interval: Duration::from_secs(20),
            peer_silence: Duration::from_secs(60),
        }
    }
}

#[derive(Clone)]
struct AppState {
    core: CoreHandle,
    config: Config,
}

/// Serves the WebSocket at [`PATH`].
pub fn router(core: CoreHandle, config: Config) -> Router {
    Router::new()
        .route(PATH, get(upgrade))
        .with_state(AppState { core, config })
}

async fn upgrade(State(state): State<AppState>, socket: WebSocketUpgrade) -> Response {
    socket
        .max_message_size(MAX_FRAME)
        .max_frame_size(MAX_FRAME)
        .on_upgrade(move |socket| connection(socket, state))
}

#[derive(Debug, thiserror::Error)]
enum HandshakeError {
    #[error("no handshake within the time limit")]
    Timeout,
    #[error("connection ended before the handshake")]
    Closed,
    #[error("the handshake must be a binary frame")]
    TextFrame,
    #[error("bad handshake: {0}")]
    Decode(#[from] CodecError),
}

impl HandshakeError {
    fn close_code(&self) -> u16 {
        match self {
            Self::Decode(_) => INVALID_PAYLOAD,
            Self::TextFrame => UNSUPPORTED_DATA,
            Self::Timeout | Self::Closed => POLICY_VIOLATION,
        }
    }
}

/// Why the reader asks the writer to close the socket.
#[derive(Debug)]
struct CloseRequest {
    code: u16,
    reason: String,
}

fn close_message(code: u16, reason: &str) -> Message {
    let mut end = reason.len().min(MAX_REASON_BYTES);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    Message::Close(Some(CloseFrame {
        code,
        reason: reason[..end].into(),
    }))
}

async fn handshake(socket: &mut WebSocket, limit: Duration) -> Result<ClientName, HandshakeError> {
    let first = timeout(limit, async {
        loop {
            match socket.recv().await {
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Binary(bytes))) => return Ok(bytes),
                Some(Ok(Message::Text(_))) => return Err(HandshakeError::TextFrame),
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                    return Err(HandshakeError::Closed);
                }
            }
        }
    })
    .await
    .map_err(|_| HandshakeError::Timeout)??;
    let Handshake::Hello { client } = decode_messagepack::<Handshake>(&first)?;
    Ok(client)
}

async fn connection(mut socket: WebSocket, state: AppState) {
    let AppState { core, config } = state;
    let client = match handshake(&mut socket, config.handshake_timeout).await {
        Ok(accepted) => accepted,
        Err(error) => {
            warn!(%error, "handshake failed; closing the connection");
            let _ = socket
                .send(close_message(error.close_code(), &error.to_string()))
                .await;
            return;
        }
    };

    let (outbox, inbox) = mpsc::channel(OUTBOX_CAPACITY);
    let Some(session) = core.connect(client.clone(), outbox).await else {
        warn!(%client, "the server core has stopped; closing the connection");
        let _ = socket
            .send(close_message(GOING_AWAY, "server shutting down"))
            .await;
        return;
    };
    info!(%session, %client, "connection opened");

    let (sink, mut stream) = socket.split();
    let (close_request, close_requested) = oneshot::channel();
    let writer = tokio::spawn(write_loop(
        sink,
        inbox,
        config.ping_interval,
        close_requested,
    ));

    let closing = read_loop(&mut stream, &core, session, config.peer_silence).await;
    if let Some(request) = closing {
        warn!(%session, %client, code = request.code, reason = %request.reason, "protocol violation");
        // Before Disconnected, so that the writer prefers this close frame
        // over the one for a dropped outbox.
        let _ = close_request.send(request);
    } else {
        drop(close_request);
    }
    let _ = core.disconnected(session).await;

    let writer_abort = writer.abort_handle();
    if timeout(WRITER_GRACE, writer).await.is_err() {
        warn!(%session, "writer did not finish in time; aborting it");
        writer_abort.abort();
    }
    info!(%session, %client, "connection closed");
}

/// Forwards client frames to the core until the connection ends. Returns the
/// close frame to send if the peer broke the protocol.
async fn read_loop(
    stream: &mut futures_util::stream::SplitStream<WebSocket>,
    core: &CoreHandle,
    session: SessionId,
    peer_silence: Duration,
) -> Option<CloseRequest> {
    loop {
        let frame = match timeout(peer_silence, stream.next()).await {
            Err(_) => {
                warn!(%session, ?peer_silence, "peer sent nothing for too long; dropping it");
                return None;
            }
            Ok(None) => {
                debug!(%session, "stream ended");
                return None;
            }
            Ok(Some(Err(error))) => {
                if is_too_big(&error) {
                    return Some(CloseRequest {
                        code: MESSAGE_TOO_BIG,
                        reason: format!("frame exceeds the limit of {MAX_FRAME} bytes"),
                    });
                }
                debug!(%session, %error, "socket error");
                return None;
            }
            Ok(Some(Ok(frame))) => frame,
        };
        let decoded = match frame {
            Message::Text(_) => {
                return Some(CloseRequest {
                    code: UNSUPPORTED_DATA,
                    reason: "text frames are not supported; use binary MessagePack".into(),
                });
            }
            Message::Binary(bytes) => decode_messagepack::<ClientMessage>(&bytes),
            Message::Ping(_) | Message::Pong(_) => continue,
            Message::Close(_) => {
                debug!(%session, "peer closed the connection");
                return None;
            }
        };
        match decoded {
            Ok(message) => {
                if core.message(session, message).await.is_err() {
                    return None;
                }
            }
            Err(error) => {
                return Some(CloseRequest {
                    code: INVALID_PAYLOAD,
                    reason: error.to_string(),
                });
            }
        }
    }
}

/// Whether the socket failed because the peer exceeded the size limit.
fn is_too_big(error: &axum::Error) -> bool {
    std::error::Error::source(error)
        .and_then(|source| source.downcast_ref::<tungstenite::Error>())
        .is_some_and(|error| {
            matches!(
                error,
                tungstenite::Error::Capacity(
                    tungstenite::error::CapacityError::MessageTooLong { .. }
                )
            )
        })
}

async fn write_loop(
    mut sink: SplitSink<WebSocket, Message>,
    mut outbox: mpsc::Receiver<ServerMessage>,
    ping_interval: Duration,
    close_requested: oneshot::Receiver<CloseRequest>,
) {
    let mut close_requested = Some(close_requested);
    let mut pings = interval_at(Instant::now() + ping_interval, ping_interval);
    pings.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let frame = tokio::select! {
            biased;
            request = async {
                match close_requested.as_mut() {
                    Some(receiver) => receiver.await,
                    None => pending().await,
                }
            } => match request {
                Ok(request) => {
                    let _ = sink.send(close_message(request.code, &request.reason)).await;
                    return;
                }
                // The reader ended without a request; the outbox closing
                // will follow.
                Err(_) => {
                    close_requested = None;
                    continue;
                }
            },
            message = outbox.recv() => match message {
                Some(message) => match encode_messagepack(&message) {
                    Ok(bytes) => Message::Binary(bytes.into()),
                    Err(error) => {
                        warn!(%error, "couldn't encode a server message; dropping it");
                        continue;
                    }
                },
                None => {
                    let _ = sink.send(close_message(GOING_AWAY, "connection ended")).await;
                    return;
                }
            },
            _ = pings.tick() => Message::Ping(Vec::new().into()),
        };
        if sink.send(frame).await.is_err() {
            debug!("socket write failed; writer ends");
            return;
        }
    }
}
