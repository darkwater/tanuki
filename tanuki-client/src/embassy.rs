//! The Embassy transport and `connect_embassy` (feature `embassy`): a
//! WebSocket client over embassy-net's TCP, for embedded clients.
//!
//! Like the browser transport, a future owns the socket (the "pump": TCP,
//! the WebSocket handshake and framing) and the transport the client sees is
//! a pair of channels to it. [`EmbassyConnection`] runs the pump and the
//! client's [`Connection`] together.

mod socket;
mod url;

#[cfg(test)]
mod tests;

use alloc::{
    boxed::Box,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use core::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};

use embassy_net::{
    IpAddress, Stack,
    dns::{self, DnsQueryType},
    tcp::{self, TcpSocket},
};
use embassy_time::Duration;
use futures_channel::oneshot;
use futures_util::{
    Sink, Stream,
    future::{Either, select},
};
use tanuki_client_core::FrameError;
use tanuki_protocol::ClientName;

pub use self::socket::{HandshakeError, SocketError};
use self::{
    socket::{Channels, Limits, Out, Received, Rng},
    url::Target,
};
use crate::{Client, Connection, ConnectionError};

/// How `connect_embassy` sets up the socket.
#[derive(Clone, Debug)]
pub struct EmbassyConfig {
    /// For the WebSocket key and the frame masks; take it from the hardware
    /// RNG.
    pub seed: u64,
    /// The TCP receive buffer, allocated for the connection's lifetime.
    pub rx_buffer: usize,
    /// The TCP send buffer, allocated for the connection's lifetime.
    pub tx_buffer: usize,
    /// The largest message accepted from the server; a larger one ends the
    /// connection.
    pub max_message: usize,
}

impl EmbassyConfig {
    /// Provisional defaults: 4 KiB buffers, messages up to 16 KiB.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            rx_buffer: 4096,
            tx_buffer: 4096,
            max_message: 16 * 1024,
        }
    }
}

/// The socket ends if nothing arrives for this long; the server pings every
/// 20 s and drops a silent client after 60 s too.
const SILENCE: Duration = Duration::from_secs(60);

/// Why `connect_embassy` failed.
#[derive(Debug, thiserror::Error)]
pub enum EmbassyConnectError {
    #[error("unsupported URL {0:?}: only ws://host[:port]/path is supported")]
    UnsupportedUrl(String),
    #[error("couldn't resolve {host}: {error:?}")]
    Dns { host: String, error: dns::Error },
    #[error("{0} has no IPv4 address")]
    NoAddress(String),
    #[error("couldn't connect over TCP: {0:?}")]
    Tcp(tcp::ConnectError),
    #[error("the WebSocket handshake failed: {0}")]
    Handshake(#[from] HandshakeError),
    #[error("couldn't build the handshake: {0}")]
    Hello(#[from] FrameError),
}

/// Byte frames over the pump's channels.
pub struct EmbassyTransport {
    incoming: Pin<Box<async_channel::Receiver<Received>>>,
    outgoing: async_channel::Sender<Out>,
}

impl Stream for EmbassyTransport {
    type Item = Received;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Received>> {
        self.incoming.as_mut().poll_next(cx)
    }
}

impl Sink<Vec<u8>> for EmbassyTransport {
    type Error = SocketError;

    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), SocketError>> {
        Poll::Ready(Ok(()))
    }

    fn start_send(self: Pin<&mut Self>, frame: Vec<u8>) -> Result<(), SocketError> {
        // The pump is gone only once it ended, and then it has queued why.
        let _ = self.outgoing.try_send(Out::Frame(frame));
        Ok(())
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), SocketError>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), SocketError>> {
        Poll::Ready(Ok(()))
    }
}

/// The client's [`Connection`] and the socket, run together. Poll it, or
/// spawn it as a task. It ends like `Connection`: with `Ok(())` once every
/// clone of the client is dropped, otherwise with why the connection ended.
pub struct EmbassyConnection {
    connection: Connection<EmbassyTransport>,
    /// `None` once it ended; the connection then ends too, through the
    /// channel closing.
    pump: Option<Pin<Box<dyn Future<Output = ()>>>>,
}

impl Future for EmbassyConnection {
    type Output = Result<(), ConnectionError<SocketError>>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        if let Some(pump) = &mut this.pump
            && pump.as_mut().poll(cx).is_ready()
        {
            this.pump = None;
        }
        // Dropping `self` afterwards drops the pump, which closes the socket.
        Pin::new(&mut this.connection).poll(cx)
    }
}

/// Connects to the server's WebSocket at a `ws://` URL, e.g.
/// `ws://tanuki.local/ws`: resolves the host, connects over TCP and does the
/// handshake before returning. No TLS. Run the returned connection; the
/// client does nothing without it.
///
/// ```ignore
/// let (client, connection) =
///     tanuki::connect_embassy(stack, "ws://tanuki.local/ws", name, EmbassyConfig::new(seed)).await?;
/// let (ended, _) = join(connection, async { /* provide, call, watch */ }).await;
/// ```
pub async fn connect_embassy(
    stack: Stack<'static>,
    url: &str,
    name: ClientName,
    config: EmbassyConfig,
) -> Result<(Client, EmbassyConnection), EmbassyConnectError> {
    let target =
        Target::parse(url).ok_or_else(|| EmbassyConnectError::UnsupportedUrl(url.to_string()))?;
    start(name, |ready, channels| {
        Box::pin(pump(stack, target, config, ready, channels))
    })
    .await
}

type Ready = oneshot::Sender<Result<(), EmbassyConnectError>>;

/// Sets up the channels, drives the pump `make` builds until it reports the
/// handshake's outcome, then makes the client. Shared with the tests, which
/// pump over Tokio's TCP.
pub(crate) async fn start(
    name: ClientName,
    make: impl FnOnce(Ready, Channels) -> Pin<Box<dyn Future<Output = ()>>>,
) -> Result<(Client, EmbassyConnection), EmbassyConnectError> {
    let (outgoing_sender, outgoing) = async_channel::unbounded();
    let (incoming, incoming_receiver) = async_channel::unbounded();
    let (ready, is_ready) = oneshot::channel();
    let channels = Channels {
        outgoing_sender: outgoing_sender.clone(),
        outgoing,
        incoming,
    };
    let mut pump = make(ready, channels);
    match select(pump.as_mut(), is_ready).await {
        Either::Right((Ok(Ok(())), _)) => {}
        Either::Right((Ok(Err(error)), _)) => return Err(error),
        // The pump reports before it ends, so this means it couldn't.
        Either::Left(_) | Either::Right((Err(_), _)) => {
            return Err(HandshakeError::Closed.into());
        }
    }
    let transport = EmbassyTransport {
        incoming: Box::pin(incoming_receiver),
        outgoing: outgoing_sender,
    };
    let (client, connection) = Client::new(name, transport)?;
    Ok((
        client,
        EmbassyConnection {
            connection,
            pump: Some(pump),
        },
    ))
}

/// Owns the TCP buffers and socket: connects, then runs the WebSocket.
async fn pump(
    stack: Stack<'static>,
    target: Target,
    config: EmbassyConfig,
    ready: Ready,
    channels: Channels,
) {
    let mut rx_buffer = vec![0; config.rx_buffer];
    let mut tx_buffer = vec![0; config.tx_buffer];
    let mut socket = TcpSocket::new(stack, &mut rx_buffer, &mut tx_buffer);
    if let Err(error) = connect(stack, &mut socket, &target).await {
        let _ = ready.send(Err(error));
        return;
    }
    let limits = Limits {
        max_message: config.max_message,
        silence: SILENCE,
    };
    let (reader, writer) = socket.split();
    socket::serve(
        reader,
        writer,
        &target,
        Rng::new(config.seed),
        limits,
        ready,
        channels,
    )
    .await;
}

async fn connect(
    stack: Stack<'static>,
    socket: &mut TcpSocket<'_>,
    target: &Target,
) -> Result<(), EmbassyConnectError> {
    let addresses = stack
        .dns_query(&target.host, DnsQueryType::A)
        .await
        .map_err(|error| EmbassyConnectError::Dns {
            host: target.host.clone(),
            error,
        })?;
    let address: IpAddress = *addresses
        .first()
        .ok_or_else(|| EmbassyConnectError::NoAddress(target.host.clone()))?;
    tracing::debug!(host = %target.host, %address, port = target.port, "connecting");
    socket
        .connect((address, target.port))
        .await
        .map_err(EmbassyConnectError::Tcp)
}
