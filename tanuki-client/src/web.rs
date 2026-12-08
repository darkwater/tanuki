//! The browser WebSocket transport and `connect_web`.
//!
//! The browser's socket is not `Send` (it holds JavaScript objects), but
//! [`Client::new`] wants a `Send` transport. Instead of asserting `Send` with
//! `unsafe` (the workspace forbids it), a task spawned on the browser's event
//! loop owns the socket and the transport is the `Send` pair of channels to
//! that task.

use std::{
    pin::{Pin, pin},
    task::{Context, Poll},
};

use futures_util::{
    Sink, SinkExt, Stream, StreamExt,
    future::{Either, select},
};
use gloo_net::websocket::{Message, futures::WebSocket};
use tanuki_client_core::FrameError;
use tanuki_protocol::ClientName;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::{Client, Connection, ConnectionError};

#[derive(Debug, thiserror::Error)]
pub enum BrowserSocketError {
    #[error("WebSocket error: {0}")]
    WebSocket(String),
    #[error("the server sent a text frame; only binary frames are used")]
    TextFrame,
}

#[derive(Debug, thiserror::Error)]
pub enum WebConnectError {
    #[error("couldn't open the WebSocket: {0}")]
    WebSocket(String),
    #[error("couldn't build the handshake: {0}")]
    Hello(#[from] FrameError),
}

/// Byte frames over a browser WebSocket, through the task that owns it.
pub struct BrowserTransport {
    incoming: mpsc::UnboundedReceiver<Result<Vec<u8>, BrowserSocketError>>,
    outgoing: mpsc::UnboundedSender<Vec<u8>>,
}

impl Stream for BrowserTransport {
    type Item = Result<Vec<u8>, BrowserSocketError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.incoming.poll_recv(cx)
    }
}

impl Sink<Vec<u8>> for BrowserTransport {
    type Error = BrowserSocketError;

    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn start_send(self: Pin<&mut Self>, frame: Vec<u8>) -> Result<(), Self::Error> {
        self.outgoing
            .send(frame)
            .map_err(|_| BrowserSocketError::WebSocket("the socket task has ended".into()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }
}

/// Owns the socket until it ends or the transport is dropped; dropping the
/// socket closes it. The error, if any, is the last thing the transport yields.
async fn pump(
    mut socket: WebSocket,
    mut outgoing: mpsc::UnboundedReceiver<Vec<u8>>,
    incoming: mpsc::UnboundedSender<Result<Vec<u8>, BrowserSocketError>>,
) {
    loop {
        let event = {
            let next_outgoing = pin!(outgoing.recv());
            let next_incoming = pin!(socket.next());
            match select(next_outgoing, next_incoming).await {
                Either::Left((frame, _)) => Either::Left(frame),
                Either::Right((received, _)) => Either::Right(received),
            }
        };
        let received = match event {
            Either::Left(Some(frame)) => {
                if let Err(error) = socket.send(Message::Bytes(frame)).await {
                    let _ = incoming.send(Err(BrowserSocketError::WebSocket(error.to_string())));
                    return;
                }
                continue;
            }
            Either::Left(None) => {
                debug!("the transport was dropped; closing the socket");
                return;
            }
            Either::Right(received) => received,
        };
        let item = match received {
            None => return,
            Some(Ok(Message::Bytes(bytes))) => Ok(bytes),
            Some(Ok(Message::Text(_))) => Err(BrowserSocketError::TextFrame),
            Some(Err(error)) => Err(BrowserSocketError::WebSocket(error.to_string())),
        };
        let failed = item.is_err();
        if incoming.send(item).is_err() || failed {
            return;
        }
    }
}

/// Connects to the server's WebSocket from a browser, e.g.
/// `wss://example.org/ws`, and spawns the connection on the browser's event
/// loop (logging why it ended), like [`connect_spawned`](crate::connect_spawned).
/// The socket opens in the background, so an unreachable server shows up as the
/// connection ending (and the client's requests failing with `Disconnected`),
/// not as an error here.
pub fn connect_web(url: &str, name: ClientName) -> Result<Client, WebConnectError> {
    let socket =
        WebSocket::open(url).map_err(|error| WebConnectError::WebSocket(error.to_string()))?;
    let (outgoing_sender, outgoing) = mpsc::unbounded_channel();
    let (incoming_sender, incoming) = mpsc::unbounded_channel();
    let transport = BrowserTransport {
        incoming,
        outgoing: outgoing_sender,
    };
    let (client, connection): (Client, Connection<BrowserTransport>) =
        Client::new(name, transport)?;
    wasm_bindgen_futures::spawn_local(pump(socket, outgoing, incoming_sender));
    wasm_bindgen_futures::spawn_local(async move {
        match connection.await {
            Ok(()) => info!("connection ended"),
            Err(ConnectionError::Closed) => warn!("connection ended: the server closed it"),
            Err(error) => warn!(%error, "connection ended"),
        }
    });
    Ok(client)
}
