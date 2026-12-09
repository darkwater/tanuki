//! The WebSocket transport and `connect`.

use std::{
    pin::Pin,
    task::{Context, Poll},
    vec::Vec,
};

use futures_util::{Sink, Stream, StreamExt};
use tanuki_client_core::FrameError;
use tanuki_protocol::ClientName;
use tokio::net::TcpStream;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{self, Message, protocol::WebSocketConfig},
};
use tracing::{info, warn};

use crate::{Client, Connection, ConnectionError};

#[derive(Debug, thiserror::Error)]
pub enum WebSocketError {
    #[error("WebSocket error: {0}")]
    WebSocket(#[from] tungstenite::Error),
    #[error("the server sent a text frame; only binary frames are used")]
    TextFrame,
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("couldn't open the WebSocket: {0}")]
    WebSocket(#[from] tungstenite::Error),
    #[error("couldn't build the handshake: {0}")]
    Hello(#[from] FrameError),
}

/// Byte frames over a WebSocket: binary messages are frames, pings and pongs
/// are skipped (the library answers pings while the stream is polled), a close
/// ends the stream and a text message is an error.
pub struct WebSocketTransport {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
}

impl Stream for WebSocketTransport {
    type Item = Result<Vec<u8>, WebSocketError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            return match self.socket.poll_next_unpin(cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(None | Some(Ok(Message::Close(_)))) => Poll::Ready(None),
                Poll::Ready(Some(Err(error))) => Poll::Ready(Some(Err(error.into()))),
                Poll::Ready(Some(Ok(Message::Binary(bytes)))) => {
                    Poll::Ready(Some(Ok(bytes.to_vec())))
                }
                Poll::Ready(Some(Ok(Message::Text(_)))) => {
                    Poll::Ready(Some(Err(WebSocketError::TextFrame)))
                }
                Poll::Ready(Some(Ok(_))) => continue,
            };
        }
    }
}

impl Sink<Vec<u8>> for WebSocketTransport {
    type Error = WebSocketError;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.socket)
            .poll_ready(cx)
            .map_err(Into::into)
    }

    fn start_send(mut self: Pin<&mut Self>, frame: Vec<u8>) -> Result<(), Self::Error> {
        Pin::new(&mut self.socket)
            .start_send(Message::Binary(frame.into()))
            .map_err(Into::into)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.socket)
            .poll_flush(cx)
            .map_err(Into::into)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.socket)
            .poll_close(cx)
            .map_err(Into::into)
    }
}

/// Connects to the server's WebSocket, e.g. `ws://127.0.0.1:5167/ws`. Frames
/// from the server aren't size-limited. `wss://` uses rustls with the webpki roots.
pub async fn connect(
    url: &str,
    name: ClientName,
) -> Result<(Client, Connection<WebSocketTransport>), ConnectError> {
    let config = WebSocketConfig::default()
        .max_message_size(None)
        .max_frame_size(None);
    let (socket, _) = connect_async_with_config(url, Some(config), false).await?;
    Ok(Client::new(name, WebSocketTransport { socket })?)
}

/// Like [`connect`], but spawns the connection on the current Tokio runtime
/// and logs why it ended.
pub async fn connect_spawned(url: &str, name: ClientName) -> Result<Client, ConnectError> {
    let (client, connection) = connect(url, name).await?;
    tokio::spawn(async move {
        match connection.await {
            Ok(()) => info!("connection ended"),
            Err(ConnectionError::Closed) => warn!("connection ended: the server closed it"),
            Err(error) => warn!(%error, "connection ended"),
        }
    });
    Ok(client)
}
