//! The WebSocket client over Tokio's TCP (the socket code is generic over
//! `embedded-io-async`), against a scripted server and against the real one.
//! embassy-net itself (DNS, TCP) is left to hardware checks.

use alloc::{boxed::Box, collections::BTreeMap, string::String, sync::Arc, vec::Vec};
use core::{pin::pin, time::Duration as StdDuration};
use std::{format, net::SocketAddr};

use async_channel::{Receiver, Sender};
use edge_http::ws;
use edge_ws::{FrameHeader, FrameType};
use embassy_time::Duration;
use embedded_io_adapters::tokio_1::FromTokio;
use embedded_io_async::{Read, Write};
use futures_channel::oneshot;
use futures_util::{
    FutureExt,
    future::{BoxFuture, Either, select},
};
use tanuki_protocol::{InstanceKey, MethodName, ProviderError, Value};
use tokio::{
    io::{ReadHalf, WriteHalf, split},
    net::{TcpListener, TcpStream},
    time::timeout,
};

use super::{
    EmbassyConnectError, HandshakeError, SocketError,
    socket::{Channels, Limits, Out, Received, Rng, serve},
    start,
    url::Target,
};
use crate::{Client, Dispatch, connect_spawned};

const WAIT: StdDuration = StdDuration::from_secs(5);

fn limits() -> Limits {
    Limits {
        max_message: 1024,
        silence: Duration::from_secs(60),
    }
}

/// The server's side of one connection.
struct Peer {
    reader: FromTokio<ReadHalf<TcpStream>>,
    writer: FromTokio<WriteHalf<TcpStream>>,
    /// The client's upgrade request.
    request: String,
}

impl Peer {
    async fn send(&mut self, frame_type: FrameType, payload: &[u8]) {
        edge_ws::io::send(&mut self.writer, frame_type, None, payload)
            .await
            .unwrap();
    }

    /// The next frame, unmasked, with whether it was masked.
    async fn receive(&mut self) -> (FrameType, bool, Vec<u8>) {
        let header = FrameHeader::recv(&mut self.reader).await.unwrap();
        let mut payload = alloc::vec![0; header.payload_len as usize];
        header
            .recv_payload(&mut self.reader, &mut payload)
            .await
            .unwrap();
        (header.frame_type, header.mask_key.is_some(), payload)
    }
}

/// Accepts one connection and answers its upgrade request with what
/// `answer` makes of the request's key.
async fn accept(listener: &TcpListener, answer: impl FnOnce(&str) -> String) -> Peer {
    let (stream, _) = listener.accept().await.unwrap();
    let (reader, writer) = split(stream);
    let (mut reader, mut writer) = (FromTokio::new(reader), FromTokio::new(writer));
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        reader.read_exact(&mut byte).await.unwrap();
        request.push(byte[0]);
    }
    let request = String::from_utf8(request).unwrap();
    let key = request
        .lines()
        .find_map(|line| line.strip_prefix("Sec-WebSocket-Key: "))
        .unwrap();
    writer.write_all(answer(key).as_bytes()).await.unwrap();
    Peer {
        reader,
        writer,
        request,
    }
}

fn switching(key: &str) -> String {
    let mut buf = [0; ws::MAX_BASE64_KEY_RESPONSE_LEN];
    let accept = ws::sec_key_response(key, &mut buf);
    format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    )
}

async fn listen() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    (listener, address)
}

/// Runs `serve` over a TCP connection to `address`.
async fn pump_to(
    address: SocketAddr,
    limits: Limits,
    ready: oneshot::Sender<Result<(), EmbassyConnectError>>,
    channels: Channels,
) {
    let stream = TcpStream::connect(address).await.unwrap();
    let (reader, writer) = split(stream);
    let target = Target::parse(&format!("ws://{address}/ws")).unwrap();
    serve(
        FromTokio::new(reader),
        FromTokio::new(writer),
        &target,
        Rng::new(7),
        limits,
        ready,
        channels,
    )
    .await;
}

/// The client's side of the socket, without a `Client` on top.
struct Socket {
    ready: oneshot::Receiver<Result<(), EmbassyConnectError>>,
    outgoing: Sender<Out>,
    incoming: Receiver<Received>,
}

fn socket(address: SocketAddr, limits: Limits) -> Socket {
    let (outgoing, outgoing_receiver) = async_channel::unbounded();
    let (incoming_sender, incoming) = async_channel::unbounded();
    let (ready_sender, ready) = oneshot::channel();
    let channels = Channels {
        outgoing_sender: outgoing.clone(),
        outgoing: outgoing_receiver,
        incoming: incoming_sender,
    };
    tokio::spawn(pump_to(address, limits, ready_sender, channels));
    Socket {
        ready,
        outgoing,
        incoming,
    }
}

/// A socket whose handshake succeeded, and the server's side of it.
async fn connected(limits: Limits) -> (Socket, Peer) {
    let (listener, address) = listen().await;
    let mut socket = socket(address, limits);
    let peer = accept(&listener, switching).await;
    timeout(WAIT, &mut socket.ready)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    (socket, peer)
}

async fn next(incoming: &Receiver<Received>) -> Option<Received> {
    timeout(WAIT, incoming.recv()).await.unwrap().ok()
}

#[tokio::test]
async fn the_upgrade_request_names_the_path_and_host() {
    let (_socket, peer) = connected(limits()).await;
    assert!(peer.request.starts_with("GET /ws HTTP/1.1\r\n"));
    assert!(peer.request.contains("\r\nHost: 127.0.0.1:"));
    assert!(peer.request.contains("\r\nUpgrade: websocket\r\n"));
    assert!(peer.request.contains("\r\nSec-WebSocket-Version: 13\r\n"));
}

#[tokio::test]
async fn a_refused_upgrade_fails_connecting() {
    let (listener, address) = listen().await;
    let socket = socket(address, limits());
    accept(&listener, |_| {
        "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n".into()
    })
    .await;
    let result = timeout(WAIT, socket.ready).await.unwrap().unwrap();
    assert!(matches!(
        result,
        Err(EmbassyConnectError::Handshake(HandshakeError::Rejected {
            status: 400
        }))
    ));
}

#[tokio::test]
async fn a_wrong_accept_key_fails_connecting() {
    let (listener, address) = listen().await;
    let socket = socket(address, limits());
    accept(&listener, |_| switching("not the key")).await;
    let result = timeout(WAIT, socket.ready).await.unwrap().unwrap();
    assert!(matches!(
        result,
        Err(EmbassyConnectError::Handshake(HandshakeError::NotAccepted))
    ));
}

#[tokio::test]
async fn frames_go_out_masked_and_come_in_whole() {
    let (socket, mut peer) = connected(limits()).await;
    socket
        .outgoing
        .try_send(Out::Frame(b"hello".into()))
        .unwrap();
    assert_eq!(
        peer.receive().await,
        (FrameType::Binary(false), true, b"hello".into())
    );

    peer.send(FrameType::Binary(false), b"world").await;
    assert_eq!(next(&socket.incoming).await.unwrap().unwrap(), b"world");
}

#[tokio::test]
async fn fragmented_messages_are_put_back_together() {
    let (socket, mut peer) = connected(limits()).await;
    peer.send(FrameType::Binary(true), b"wo").await;
    // A ping between fragments is answered and doesn't disturb the message.
    peer.send(FrameType::Ping, b"p").await;
    peer.send(FrameType::Continue(false), b"rl").await;
    peer.send(FrameType::Continue(true), b"d").await;
    assert_eq!(next(&socket.incoming).await.unwrap().unwrap(), b"world");
    assert_eq!(peer.receive().await, (FrameType::Pong, true, b"p".into()));
}

#[tokio::test]
async fn pings_are_answered_with_their_payload() {
    let (_socket, mut peer) = connected(limits()).await;
    peer.send(FrameType::Ping, b"are you there").await;
    assert_eq!(
        peer.receive().await,
        (FrameType::Pong, true, b"are you there".into())
    );
}

#[tokio::test]
async fn a_message_over_the_limit_ends_the_socket() {
    let limits = Limits {
        max_message: 4,
        ..limits()
    };
    let (socket, mut peer) = connected(limits).await;
    peer.send(FrameType::Binary(true), b"abc").await;
    peer.send(FrameType::Continue(true), b"de").await;
    assert!(matches!(
        next(&socket.incoming).await,
        Some(Err(SocketError::TooLarge { size: 5 }))
    ));
    assert!(next(&socket.incoming).await.is_none());
}

#[tokio::test]
async fn a_text_frame_ends_the_socket() {
    let (socket, mut peer) = connected(limits()).await;
    peer.send(FrameType::Text(false), b"{}").await;
    assert!(matches!(
        next(&socket.incoming).await,
        Some(Err(SocketError::TextFrame))
    ));
}

#[tokio::test]
async fn a_stray_continuation_ends_the_socket() {
    let (socket, mut peer) = connected(limits()).await;
    peer.send(FrameType::Continue(true), b"x").await;
    assert!(matches!(
        next(&socket.incoming).await,
        Some(Err(SocketError::Fragmentation))
    ));
}

#[tokio::test]
async fn a_close_ends_the_socket_without_an_error() {
    let (socket, mut peer) = connected(limits()).await;
    peer.send(FrameType::Close, &[0x03, 0xe9]).await;
    assert!(next(&socket.incoming).await.is_none());
}

#[tokio::test]
async fn a_silent_server_ends_the_socket() {
    let limits = Limits {
        silence: Duration::from_millis(100),
        ..limits()
    };
    let (socket, _peer) = connected(limits).await;
    assert!(matches!(
        next(&socket.incoming).await,
        Some(Err(SocketError::Silent(_)))
    ));
}

/// Answers every call with its arguments.
struct Echo;

impl Dispatch for Echo {
    fn dispatch(
        &self,
        _method: MethodName,
        args: Value,
    ) -> BoxFuture<'static, Result<Value, ProviderError>> {
        async move { Ok(args) }.boxed()
    }
}

/// The whole client over this transport, against the real server: provide
/// on one side, call from an ordinary Tokio client on the other.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_provides_and_serves_calls_through_the_real_server() {
    let (listener, address) = listen().await;
    tokio::spawn(async move {
        let _ = tanukid::serve(listener, StdDuration::from_secs(5), Default::default()).await;
    });

    let (client, connection): (Client, _) = timeout(
        WAIT,
        start("embassy test".parse().unwrap(), |ready, channels| {
            Box::pin(pump_to(address, limits(), ready, channels))
        }),
    )
    .await
    .unwrap()
    .unwrap();

    let key = InstanceKey {
        entity: "esp".parse().unwrap(),
        interface: "test.echo".parse().unwrap(),
    };
    let body = async {
        client
            .provide_raw(key.clone(), Value::Bool(true), Arc::new(Echo))
            .await
            .unwrap();
        let caller = connect_spawned(&format!("ws://{address}/ws"), "caller".parse().unwrap())
            .await
            .unwrap();
        let args = Value::Map(BTreeMap::from([("n".into(), Value::Int(5))]));
        let reply = caller
            .call_raw(key, "echo".parse().unwrap(), args.clone(), None)
            .await
            .unwrap();
        assert_eq!(reply, args);
    };
    let body = timeout(WAIT, body);
    match select(pin!(connection), pin!(body)).await {
        Either::Right((finished, _)) => finished.unwrap(),
        Either::Left((ended, _)) => panic!("the connection ended early: {ended:?}"),
    }
}
