//! The WebSocket client over any `embedded-io-async` byte stream: the
//! handshake, then a reader and a writer running side by side. Generic over
//! the stream, so tests run it over Tokio's TCP.

use alloc::{string::String, vec, vec::Vec};
use core::{fmt::Write as _, pin::pin};

use async_channel::{Receiver, Sender};
use edge_http::ws;
use edge_ws::{FrameHeader, FrameType};
use embassy_time::{Duration, with_timeout};
use embedded_io_async::{Error as _, ErrorKind, Read, Write};
use futures_channel::oneshot;
use futures_util::future::{Either, select};
use tracing::{debug, trace};

use super::{EmbassyConnectError, url::Target};

/// What the writer sends: the client's frames, and the reader's answers to
/// pings.
pub(crate) enum Out {
    Frame(Vec<u8>),
    Pong(Vec<u8>),
}

/// What the reader hands the transport: a message, or why the socket ended
/// (the last item).
pub(crate) type Received = Result<Vec<u8>, SocketError>;

/// The channel ends the socket side holds.
pub(crate) struct Channels {
    /// Also given to the reader, for pongs.
    pub(crate) outgoing_sender: Sender<Out>,
    pub(crate) outgoing: Receiver<Out>,
    pub(crate) incoming: Sender<Received>,
}

pub(crate) struct Limits {
    /// Largest message accepted from the server.
    pub(crate) max_message: usize,
    /// The socket ends if nothing at all arrives for this long. The server
    /// pings every 20 s.
    pub(crate) silence: Duration,
}

/// Why the socket ended. The last item the transport yields.
#[derive(Debug, thiserror::Error)]
pub enum SocketError {
    #[error("WebSocket error: {0:?}")]
    WebSocket(edge_ws::Error<ErrorKind>),
    #[error("the server sent a text frame; only binary frames are used")]
    TextFrame,
    #[error("a message from the server exceeds the limit: {size} bytes")]
    TooLarge { size: u64 },
    #[error("a continuation frame without a fragmented message, or the reverse")]
    Fragmentation,
    #[error("nothing received from the server for {} s", .0.as_secs())]
    Silent(Duration),
}

/// Why the WebSocket handshake failed.
#[derive(Debug, thiserror::Error)]
pub enum HandshakeError {
    #[error("I/O error: {0:?}")]
    Io(ErrorKind),
    #[error("the server closed the connection")]
    Closed,
    #[error("the response headers exceed {MAX_RESPONSE} bytes")]
    ResponseTooLong,
    #[error("the response isn't valid HTTP")]
    BadResponse,
    #[error("the server answered with status {status} instead of switching protocols")]
    Rejected { status: u16 },
    #[error("the server didn't confirm the upgrade (Sec-WebSocket-Accept)")]
    NotAccepted,
}

const MAX_RESPONSE: usize = 1024;
const MAX_RESPONSE_HEADERS: usize = 16;

/// xorshift64*, for the handshake nonce and the frame masks. Not
/// cryptographic: masks only guard proxies against cache poisoning.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        // Zero is xorshift's one fixed point.
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn mask(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    fn nonce(&mut self) -> [u8; ws::NONCE_LEN] {
        let mut nonce = [0; ws::NONCE_LEN];
        nonce[..8].copy_from_slice(&self.next_u64().to_le_bytes());
        nonce[8..].copy_from_slice(&self.next_u64().to_le_bytes());
        nonce
    }
}

/// Runs the socket on a connected byte stream: the handshake, whose outcome
/// goes to `ready`, then the frames until either side ends. Its error, if
/// any, is the last thing `incoming` gets.
pub(crate) async fn serve<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
    target: &Target,
    mut rng: Rng,
    limits: Limits,
    ready: oneshot::Sender<Result<(), EmbassyConnectError>>,
    channels: Channels,
) {
    if let Err(error) = handshake(&mut reader, &mut writer, target, &mut rng).await {
        let _ = ready.send(Err(error.into()));
        return;
    }
    if ready.send(Ok(())).is_err() {
        debug!("connecting was given up during the handshake");
        return;
    }
    let Channels {
        outgoing_sender,
        outgoing,
        incoming,
    } = channels;
    let read = pin!(read_frames(
        &mut reader,
        &incoming,
        &outgoing_sender,
        &limits
    ));
    let write = pin!(write_frames(&mut writer, &outgoing, &mut rng));
    let (Either::Left((result, _)) | Either::Right((result, _))) = select(read, write).await;
    match result {
        Ok(()) => debug!("the WebSocket closed"),
        Err(error) => {
            debug!(%error, "the WebSocket failed");
            let _ = incoming.try_send(Err(error));
        }
    }
}

fn io_error(error: impl embedded_io_async::Error) -> HandshakeError {
    HandshakeError::Io(error.kind())
}

/// Sends the upgrade request and checks the server's `101` answer. Reads the
/// response byte by byte, so nothing after its blank line is consumed.
pub(crate) async fn handshake<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    target: &Target,
    rng: &mut Rng,
) -> Result<(), HandshakeError> {
    let nonce = rng.nonce();
    let host = target.host_header();
    let mut key = [0; ws::MAX_BASE64_KEY_LEN];
    let mut request = String::new();
    let _ = write!(request, "GET {} HTTP/1.1\r\n", target.path);
    for (name, value) in ws::upgrade_request_headers(Some(&host), None, None, &nonce, &mut key) {
        // Headers left out (no origin) come back empty.
        if !name.is_empty() {
            let _ = write!(request, "{name}: {value}\r\n");
        }
    }
    request.push_str("\r\n");
    writer
        .write_all(request.as_bytes())
        .await
        .map_err(io_error)?;
    writer.flush().await.map_err(io_error)?;

    let mut response = Vec::new();
    while !response.ends_with(b"\r\n\r\n") {
        if response.len() == MAX_RESPONSE {
            return Err(HandshakeError::ResponseTooLong);
        }
        let mut byte = [0];
        if reader.read(&mut byte).await.map_err(io_error)? == 0 {
            return Err(HandshakeError::Closed);
        }
        response.push(byte[0]);
    }

    let mut headers = [httparse::EMPTY_HEADER; MAX_RESPONSE_HEADERS];
    let mut parsed = httparse::Response::new(&mut headers);
    let (Ok(httparse::Status::Complete(_)), Some(status)) = (parsed.parse(&response), parsed.code)
    else {
        return Err(HandshakeError::BadResponse);
    };
    if status != 101 {
        return Err(HandshakeError::Rejected { status });
    }
    let headers = parsed
        .headers
        .iter()
        .filter_map(|header| Some((header.name, core::str::from_utf8(header.value).ok()?)));
    let mut accept = [0; ws::MAX_BASE64_KEY_RESPONSE_LEN];
    if !ws::is_upgrade_accepted(status, headers, &nonce, &mut accept) {
        return Err(HandshakeError::NotAccepted);
    }
    trace!("WebSocket handshake done");
    Ok(())
}

fn ws_error<E: embedded_io_async::Error>(error: edge_ws::Error<E>) -> SocketError {
    SocketError::WebSocket(error.erase())
}

/// One frame, whole: `received` is what a fragmented message already holds,
/// so its total stays within the limit.
async fn read_frame<R: Read>(
    reader: &mut R,
    max_message: usize,
    received: usize,
) -> Result<(FrameType, Vec<u8>), SocketError> {
    let header = FrameHeader::recv(&mut *reader).await.map_err(ws_error)?;
    let size = received as u64 + header.payload_len;
    if size > max_message as u64 {
        return Err(SocketError::TooLarge { size });
    }
    let mut payload = vec![0; header.payload_len as usize];
    header
        .recv_payload(&mut *reader, &mut payload)
        .await
        .map_err(ws_error)?;
    Ok((header.frame_type, payload))
}

/// Hands binary messages to `incoming` and pings to the writer, until the
/// server closes (`Ok`) or something fails. Also ends quietly when the
/// transport is gone.
pub(crate) async fn read_frames<R: Read>(
    reader: &mut R,
    incoming: &Sender<Received>,
    outgoing: &Sender<Out>,
    limits: &Limits,
) -> Result<(), SocketError> {
    // A fragmented binary message being put back together.
    let mut partial: Option<Vec<u8>> = None;
    loop {
        let received = partial.as_ref().map_or(0, Vec::len);
        let read = read_frame(reader, limits.max_message, received);
        let (frame_type, payload) = with_timeout(limits.silence, read)
            .await
            .map_err(|_| SocketError::Silent(limits.silence))??;
        let message = match (frame_type, partial.as_mut()) {
            (FrameType::Binary(false), None) => payload,
            (FrameType::Binary(true), None) => {
                partial = Some(payload);
                continue;
            }
            (FrameType::Continue(last), Some(message)) => {
                message.extend_from_slice(&payload);
                if !last {
                    continue;
                }
                partial.take().unwrap_or_default()
            }
            (FrameType::Binary(_) | FrameType::Continue(_), _) => {
                return Err(SocketError::Fragmentation);
            }
            (FrameType::Text(_), _) => return Err(SocketError::TextFrame),
            (FrameType::Ping, _) => {
                if outgoing.try_send(Out::Pong(payload)).is_err() {
                    return Ok(());
                }
                continue;
            }
            (FrameType::Pong, _) => continue,
            (FrameType::Close, _) => return Ok(()),
        };
        if incoming.try_send(Ok(message)).is_err() {
            debug!("the transport is gone; stopping to read");
            return Ok(());
        }
    }
}

/// Sends the client's frames and the pongs, masked, until the channel
/// closes or a write fails.
pub(crate) async fn write_frames<W: Write>(
    writer: &mut W,
    outgoing: &Receiver<Out>,
    rng: &mut Rng,
) -> Result<(), SocketError> {
    while let Ok(out) = outgoing.recv().await {
        let (frame_type, payload) = match &out {
            Out::Frame(frame) => (FrameType::Binary(false), frame),
            Out::Pong(payload) => (FrameType::Pong, payload),
        };
        edge_ws::io::send(&mut *writer, frame_type, Some(rng.mask()), payload)
            .await
            .map_err(ws_error)?;
        writer
            .flush()
            .await
            .map_err(|error| SocketError::WebSocket(edge_ws::Error::Io(error.kind())))?;
    }
    Ok(())
}
