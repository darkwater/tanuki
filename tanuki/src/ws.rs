//! WebSocket connections: handshake, codec selection, and the pumps between a
//! socket and the core's task.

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
    ClientMessage, ClientName, CodecError, Handshake, ServerMessage, SessionId, decode_json,
    decode_messagepack, encode_json, encode_messagepack,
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
/// Close code: a frame's payload couldn't be decoded.
const INVALID_PAYLOAD: u16 = 1007;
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
    socket.on_upgrade(move |socket| connection(socket, state))
}

/// What the handshake frame's type chose for everything the server sends.
#[derive(Clone, Copy, Debug)]
enum Codec {
    Json,
    MessagePack,
}

impl Codec {
    fn encode(self, message: &ServerMessage) -> Result<Message, CodecError> {
        Ok(match self {
            Self::Json => Message::Text(encode_json(message)?.into()),
            Self::MessagePack => Message::Binary(encode_messagepack(message)?.into()),
        })
    }
}

#[derive(Debug, thiserror::Error)]
enum HandshakeError {
    #[error("no handshake within the time limit")]
    Timeout,
    #[error("connection ended before the handshake")]
    Closed,
    #[error("the handshake must be a text or binary frame")]
    NotData,
    #[error("bad handshake: {0}")]
    Decode(#[from] CodecError),
}

impl HandshakeError {
    fn close_code(&self) -> u16 {
        match self {
            Self::Decode(_) => INVALID_PAYLOAD,
            Self::Timeout | Self::Closed | Self::NotData => POLICY_VIOLATION,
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

async fn handshake(
    socket: &mut WebSocket,
    limit: Duration,
) -> Result<(ClientName, Codec), HandshakeError> {
    let first = timeout(limit, async {
        loop {
            match socket.recv().await {
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(message)) => return Ok(message),
                Some(Err(_)) | None => return Err(HandshakeError::Closed),
            }
        }
    })
    .await
    .map_err(|_| HandshakeError::Timeout)??;
    let (handshake, codec) = match first {
        Message::Text(text) => (decode_json::<Handshake>(&text)?, Codec::Json),
        Message::Binary(bytes) => (decode_messagepack::<Handshake>(&bytes)?, Codec::MessagePack),
        Message::Close(_) => return Err(HandshakeError::Closed),
        Message::Ping(_) | Message::Pong(_) => return Err(HandshakeError::NotData),
    };
    let Handshake::Hello { client } = handshake;
    Ok((client, codec))
}

async fn connection(mut socket: WebSocket, state: AppState) {
    let AppState { core, config } = state;
    let (client, codec) = match handshake(&mut socket, config.handshake_timeout).await {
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
    info!(%session, %client, ?codec, "connection opened");

    let (sink, mut stream) = socket.split();
    let (close_request, close_requested) = oneshot::channel();
    let writer = tokio::spawn(write_loop(
        sink,
        inbox,
        codec,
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
                debug!(%session, %error, "socket error");
                return None;
            }
            Ok(Some(Ok(frame))) => frame,
        };
        let decoded = match frame {
            Message::Text(text) => decode_json::<ClientMessage>(&text),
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

async fn write_loop(
    mut sink: SplitSink<WebSocket, Message>,
    mut outbox: mpsc::Receiver<ServerMessage>,
    codec: Codec,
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
                Some(message) => match codec.encode(&message) {
                    Ok(frame) => frame,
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
