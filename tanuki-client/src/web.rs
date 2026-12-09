//! The browser WebSocket transport and `connect_web`.
//!
//! The browser's socket is not `Send` (it holds JavaScript objects), but
//! [`Client::new`] wants a `Send` transport. Instead of asserting `Send` with
//! `unsafe` (the workspace forbids it), a task spawned on the browser's event
//! loop owns the socket and the transport is the `Send` pair of channels to
//! that task.

use std::{
    boxed::Box,
    pin::{Pin, pin},
    string::{String, ToString},
    task::{Context, Poll},
    vec::Vec,
};

use async_channel::{Receiver, Sender};

use futures_util::{
    Sink, SinkExt, Stream, StreamExt,
    future::{Either, select},
};
use gloo_net::websocket::{Message, futures::WebSocket};
use tanuki_client_core::FrameError;
use tanuki_protocol::ClientName;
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

/// What the socket task hands the transport: a frame, or why it ended.
type Received = Result<Vec<u8>, BrowserSocketError>;

/// Byte frames over a browser WebSocket, through the task that owns it.
pub struct BrowserTransport {
    incoming: Pin<Box<Receiver<Received>>>,
    outgoing: Sender<Vec<u8>>,
}

impl Stream for BrowserTransport {
    type Item = Result<Vec<u8>, BrowserSocketError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.incoming.as_mut().poll_next(cx)
    }
}

impl Sink<Vec<u8>> for BrowserTransport {
    type Error = BrowserSocketError;

    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn start_send(self: Pin<&mut Self>, frame: Vec<u8>) -> Result<(), Self::Error> {
        self.outgoing
            .try_send(frame)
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
async fn pump(mut socket: WebSocket, outgoing: Receiver<Vec<u8>>, incoming: Sender<Received>) {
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
            Either::Left(Ok(frame)) => {
                if let Err(error) = socket.send(Message::Bytes(frame)).await {
                    let _ =
                        incoming.try_send(Err(BrowserSocketError::WebSocket(error.to_string())));
                    return;
                }
                continue;
            }
            Either::Left(Err(_)) => {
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
        if incoming.try_send(item).is_err() || failed {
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
    let (outgoing_sender, outgoing) = async_channel::unbounded();
    let (incoming_sender, incoming) = async_channel::unbounded();
    let transport = BrowserTransport {
        incoming: Box::pin(incoming),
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
