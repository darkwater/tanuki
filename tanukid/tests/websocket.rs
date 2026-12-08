//! End-to-end: the real server and WebSocket transport, simulated clients.

use std::{net::SocketAddr, time::Duration};

use futures_util::{SinkExt, StreamExt};
use tanuki_protocol::{
    CallId, Change, ClientMessage, Handshake, Instance, InstanceKey, MAX_FRAME, Provider, Query,
    RemoteError, RequestId, ServerMessage, SessionId, SubscriptionId, Value, decode_messagepack,
    encode_messagepack,
};
use tanukid::ws::Config;
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

const WAIT: Duration = Duration::from_secs(5);

async fn start(config: Config) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(tanukid::serve(listener, Duration::from_secs(30), config));
    address
}

struct TestClient {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    session: SessionId,
}

async fn open(address: SocketAddr) -> WebSocketStream<MaybeTlsStream<TcpStream>> {
    connect_async(format!("ws://{address}/ws")).await.unwrap().0
}

/// A connection that hasn't handshaken.
async fn raw_client(address: SocketAddr) -> TestClient {
    TestClient {
        socket: open(address).await,
        session: SessionId(0),
    }
}

impl TestClient {
    async fn connect(address: SocketAddr, name: &str) -> Self {
        let mut socket = open(address).await;
        let hello = Handshake::Hello {
            client: name.parse().unwrap(),
        };
        socket
            .send(Message::Binary(encode_messagepack(&hello).unwrap().into()))
            .await
            .unwrap();
        let mut client = Self {
            socket,
            session: SessionId(0),
        };
        let ServerMessage::Welcome { session } = client.recv().await else {
            panic!("expected Welcome");
        };
        client.session = session;
        client
    }

    async fn send(&mut self, message: ClientMessage) {
        let bytes = encode_messagepack(&message).unwrap();
        self.socket
            .send(Message::Binary(bytes.into()))
            .await
            .unwrap();
    }

    async fn recv(&mut self) -> ServerMessage {
        loop {
            let frame = timeout(WAIT, self.socket.next())
                .await
                .expect("timed out waiting for a message")
                .expect("connection ended")
                .expect("socket error");
            match frame {
                Message::Binary(bytes) => return decode_messagepack(&bytes).unwrap(),
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("unexpected frame {other:?}"),
            }
        }
    }

    async fn provide(&mut self, request: u64, key: &InstanceKey, properties: Value) {
        self.send(ClientMessage::Provide {
            request: RequestId(request),
            key: key.clone(),
            properties,
        })
        .await;
        assert!(matches!(
            self.recv().await,
            ServerMessage::Done { result: Ok(()), .. }
        ));
    }

    /// Subscribes to everything and consumes the Snapshot and Done.
    async fn watch(&mut self, subscription: u64) -> Vec<tanuki_protocol::InstanceEntry> {
        self.send(ClientMessage::Subscribe {
            request: RequestId(subscription),
            subscription: SubscriptionId(subscription),
            query: Query::ALL,
        })
        .await;
        let ServerMessage::Snapshot { instances, .. } = self.recv().await else {
            panic!("expected Snapshot");
        };
        assert!(matches!(
            self.recv().await,
            ServerMessage::Done { result: Ok(()), .. }
        ));
        instances
    }

    async fn expect_instance_change(&mut self) -> Instance {
        let ServerMessage::Change {
            change: Change::Instance { instance, .. },
            ..
        } = self.recv().await
        else {
            panic!("expected an instance change");
        };
        instance
    }

    /// Waits for the server to end the connection; returns the close code if
    /// a Close frame came.
    async fn expect_closed(&mut self) -> Option<u16> {
        loop {
            match timeout(WAIT, self.socket.next())
                .await
                .expect("timed out waiting for the connection to close")
            {
                Some(Ok(Message::Close(frame))) => return frame.map(|frame| u16::from(frame.code)),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(other)) => panic!("expected the connection to close, got {other:?}"),
                Some(Err(_)) | None => return None,
            }
        }
    }
}

fn lamp() -> InstanceKey {
    InstanceKey {
        entity: "living-room.ceiling-lamp".parse().unwrap(),
        interface: "tanuki.on_off".parse().unwrap(),
    }
}

fn on(value: bool) -> Value {
    [("on", Value::from(value))].into_iter().collect()
}

fn call(request: u64, timeout: Option<Duration>) -> ClientMessage {
    ClientMessage::Call {
        request: RequestId(request),
        key: lamp(),
        method: "set".parse().unwrap(),
        args: on(false),
        timeout,
    }
}

async fn expect_invoke(provider: &mut TestClient) -> CallId {
    let ServerMessage::Invoke { call, .. } = provider.recv().await else {
        panic!("expected Invoke");
    };
    call
}

#[tokio::test]
async fn a_watcher_sees_the_snapshot_and_then_the_providers_updates_() {
    let address = start(Config::default()).await;
    let mut provider = TestClient::connect(address, "provider").await;
    let mut watcher = TestClient::connect(address, "watcher").await;
    provider.provide(1, &lamp(), on(false)).await;

    let snapshot = watcher.watch(1).await;
    assert_eq!(snapshot.len(), 1);
    assert_eq!(snapshot[0].key, lamp());
    assert_eq!(snapshot[0].instance.properties, on(false));

    provider
        .send(ClientMessage::Update {
            request: RequestId(2),
            key: lamp(),
            properties: on(true),
        })
        .await;
    assert!(matches!(
        provider.recv().await,
        ServerMessage::Done {
            request: RequestId(2),
            result: Ok(())
        }
    ));
    assert_eq!(watcher.expect_instance_change().await.properties, on(true));
}

#[tokio::test]
async fn a_method_call_goes_to_the_provider_and_its_return_value_comes_back_to_the_caller() {
    let address = start(Config::default()).await;
    let mut provider = TestClient::connect(address, "provider").await;
    let mut caller = TestClient::connect(address, "caller").await;
    provider.provide(1, &lamp(), on(true)).await;

    caller.send(call(5, None)).await;
    let ServerMessage::Invoke {
        call,
        key,
        method,
        args,
        ..
    } = provider.recv().await
    else {
        panic!("expected Invoke");
    };
    assert_eq!(key, lamp());
    assert_eq!(method.as_str(), "set");
    assert_eq!(args, on(false));
    provider
        .send(ClientMessage::Return {
            call,
            result: Ok(Value::from("ok")),
        })
        .await;
    assert_eq!(
        caller.recv().await,
        ServerMessage::Reply {
            request: RequestId(5),
            result: Ok(Value::from("ok")),
        }
    );
}

#[tokio::test]
async fn when_a_provider_disconnects_its_instances_go_offline_and_pending_calls_fail() {
    let address = start(Config::default()).await;
    let mut provider = TestClient::connect(address, "provider").await;
    let mut watcher = TestClient::connect(address, "watcher").await;
    let mut caller = TestClient::connect(address, "caller").await;
    provider.provide(1, &lamp(), on(true)).await;
    watcher.watch(1).await;

    caller.send(call(9, None)).await;
    expect_invoke(&mut provider).await;
    provider.socket.close(None).await.unwrap();

    let instance = watcher.expect_instance_change().await;
    assert!(matches!(instance.provider, Provider::Offline { .. }));
    assert_eq!(
        caller.recv().await,
        ServerMessage::Reply {
            request: RequestId(9),
            result: Err(RemoteError::ProviderGone),
        }
    );
}

#[tokio::test]
async fn a_call_the_provider_ignores_times_out() {
    let address = start(Config::default()).await;
    let mut provider = TestClient::connect(address, "provider").await;
    let mut caller = TestClient::connect(address, "caller").await;
    provider.provide(1, &lamp(), on(true)).await;

    caller.send(call(3, Some(Duration::from_millis(100)))).await;
    expect_invoke(&mut provider).await;
    assert_eq!(
        caller.recv().await,
        ServerMessage::Reply {
            request: RequestId(3),
            result: Err(RemoteError::Timeout),
        }
    );
}

#[tokio::test]
async fn bytes_survive_from_provider_to_subscriber() {
    let address = start(Config::default()).await;
    let mut provider = TestClient::connect(address, "provider").await;
    let mut watcher = TestClient::connect(address, "watcher").await;
    watcher.watch(1).await;

    let properties: Value = [("blob", Value::Bytes(vec![0, 1, 2, 254, 255]))]
        .into_iter()
        .collect();
    provider.provide(1, &lamp(), properties.clone()).await;

    assert_eq!(
        watcher.expect_instance_change().await.properties,
        properties
    );
}

#[tokio::test]
async fn a_second_provider_of_the_same_instance_revokes_the_first() {
    let address = start(Config::default()).await;
    let mut first = TestClient::connect(address, "first").await;
    let mut second = TestClient::connect(address, "second").await;
    first.provide(1, &lamp(), on(false)).await;
    second.provide(1, &lamp(), on(true)).await;

    assert_eq!(
        first.recv().await,
        ServerMessage::Revoked {
            key: lamp(),
            by: "second".parse().unwrap(),
        }
    );
}

#[tokio::test]
async fn a_malformed_frame_closes_the_connection_and_takes_its_instances_offline() {
    let address = start(Config::default()).await;
    let mut provider = TestClient::connect(address, "provider").await;
    let mut watcher = TestClient::connect(address, "watcher").await;
    provider.provide(1, &lamp(), on(true)).await;
    watcher.watch(1).await;

    provider
        .socket
        .send(Message::Binary(vec![0xc1, 0xff].into()))
        .await
        .unwrap();
    let code = provider.expect_closed().await;
    assert!(
        code.is_none() || code == Some(1007),
        "close code was {code:?}"
    );

    let instance = watcher.expect_instance_change().await;
    assert!(matches!(instance.provider, Provider::Offline { .. }));
}

#[tokio::test]
async fn a_first_frame_that_is_not_a_hello_closes_the_connection_without_a_welcome() {
    let address = start(Config::default()).await;
    let unsubscribe = ClientMessage::Unsubscribe {
        request: RequestId(1),
        subscription: SubscriptionId(1),
    };
    for first in [
        Message::Binary(vec![0xc1, 0xff].into()),
        Message::Binary(encode_messagepack(&unsubscribe).unwrap().into()),
    ] {
        let mut client = raw_client(address).await;
        client.socket.send(first).await.unwrap();
        let code = client.expect_closed().await;
        assert!(
            code.is_none() || code == Some(1007),
            "close code was {code:?}"
        );
    }
}

#[tokio::test]
async fn a_text_handshake_is_closed_as_unsupported_data() {
    let address = start(Config::default()).await;
    let mut client = raw_client(address).await;
    client
        .socket
        .send(Message::Text(r#"{"hello": {"client": "x"}}"#.into()))
        .await
        .unwrap();
    assert_eq!(client.expect_closed().await, Some(1003));
}

#[tokio::test]
async fn a_text_frame_during_the_session_is_closed_as_unsupported_data() {
    let address = start(Config::default()).await;
    let mut provider = TestClient::connect(address, "provider").await;
    let mut watcher = TestClient::connect(address, "watcher").await;
    provider.provide(1, &lamp(), on(true)).await;
    watcher.watch(1).await;

    provider
        .socket
        .send(Message::Text("{}".into()))
        .await
        .unwrap();
    assert_eq!(provider.expect_closed().await, Some(1003));
    let instance = watcher.expect_instance_change().await;
    assert!(matches!(instance.provider, Provider::Offline { .. }));
}

#[tokio::test]
async fn a_peer_that_goes_silent_is_dropped_and_its_instances_go_offline() {
    let address = start(Config {
        handshake_timeout: Duration::from_secs(10),
        ping_interval: Duration::from_millis(100),
        peer_silence: Duration::from_millis(300),
    })
    .await;
    let mut watcher = TestClient::connect(address, "watcher").await;
    watcher.watch(1).await;
    let mut provider = TestClient::connect(address, "provider").await;
    provider.provide(1, &lamp(), on(true)).await;
    let online = watcher.expect_instance_change().await;
    assert!(matches!(online.provider, Provider::Online { .. }));

    // The provider keeps its socket open but never polls it, so it answers
    // no pings.
    let offline = watcher.expect_instance_change().await;
    assert!(matches!(offline.provider, Provider::Offline { .. }));
    drop(provider);
}

fn bytes(len: usize) -> Value {
    [("blob", Value::Bytes(vec![0xab; len]))]
        .into_iter()
        .collect()
}

#[tokio::test]
async fn a_frame_just_under_the_limit_is_accepted() {
    let address = start(Config::default()).await;
    let mut client = TestClient::connect(address, "big").await;
    // `provide` asserts the Done
    client.provide(1, &lamp(), bytes(MAX_FRAME - 1024)).await;
}

#[tokio::test]
async fn a_frame_over_the_limit_closes_the_connection_with_1009() {
    let address = start(Config::default()).await;
    let mut client = TestClient::connect(address, "too_big").await;
    // The server may close while the client is still writing, so the send
    // can fail with a reset.
    let _ = client
        .socket
        .send(Message::Binary(vec![0; MAX_FRAME + 1].into()))
        .await;
    assert_eq!(client.expect_closed().await, Some(1009));
}
