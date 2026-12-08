//! End-to-end: the real server in-process, real WebSocket transport.
#![cfg(feature = "tokio")]

use std::{
    io,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::{FutureExt, SinkExt, StreamExt, future::BoxFuture};
use tanuki::ws::Config;
use tanuki_client::{
    Client, ConnectionError, Dispatch, ProvidedState, RequestError, connect, connect_spawned,
};
use tanuki_protocol::{
    CallError, Change, ClientMessage, Handshake, InstanceKey, MAX_FRAME, MethodName, Query,
    RequestId, ServerMessage, SubscriptionId, Value, decode_messagepack, encode_messagepack,
};
use tokio::{net::TcpStream, runtime::Runtime, time::timeout};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

const WAIT: Duration = Duration::from_secs(5);

/// A server on its own runtime, so that `stop` really ends its connections.
struct Server {
    runtime: Option<Runtime>,
    address: SocketAddr,
}

impl Server {
    fn start() -> Self {
        Self::start_with(Config::default())
    }

    fn start_with(config: Config) -> Self {
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std_listener.set_nonblocking(true).unwrap();
        let address = std_listener.local_addr().unwrap();
        let runtime = Runtime::new().unwrap();
        runtime.spawn(async move {
            let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
            let _ = tanuki::serve(listener, Duration::from_secs(30), config).await;
        });
        Self {
            runtime: Some(runtime),
            address,
        }
    }

    fn url(&self) -> String {
        format!("ws://{}/ws", self.address)
    }

    async fn client(&self, name: &str) -> Client {
        connect_spawned(&self.url(), name.parse().unwrap())
            .await
            .unwrap()
    }

    fn stop(self) {}
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

fn key(entity: &str) -> InstanceKey {
    InstanceKey {
        entity: entity.parse().unwrap(),
        interface: "tanuki.on_off".parse().unwrap(),
    }
}

fn method(name: &str) -> MethodName {
    name.parse().unwrap()
}

fn props(on: bool) -> Value {
    Value::from_iter([("on", Value::Bool(on))])
}

/// Serves `echo`, `add` (a list of ints), `slow`, `fast` and `hang`.
struct TestDispatch;

impl Dispatch for TestDispatch {
    fn dispatch(
        &self,
        method: MethodName,
        args: Value,
    ) -> BoxFuture<'static, Result<Value, CallError>> {
        async move {
            match method.as_str() {
                "echo" => Ok(args),
                "add" => match args {
                    Value::List(items) => Ok(Value::Int(
                        items
                            .iter()
                            .map(|item| if let Value::Int(n) = item { *n } else { 0 })
                            .sum(),
                    )),
                    _ => Err(CallError::InvalidArguments("expected a list".into())),
                },
                "slow" => {
                    tokio::time::sleep(Duration::from_millis(800)).await;
                    Ok(Value::from("slow"))
                }
                "fast" => Ok(Value::from("fast")),
                "hang" => std::future::pending().await,
                _ => Err(CallError::UnknownMethod),
            }
        }
        .boxed()
    }
}

async fn provide(client: &Client, entity: &str) -> tanuki_client::RawProvided {
    client
        .provide_raw(key(entity), props(false), Arc::new(TestDispatch))
        .await
        .unwrap()
}

// A raw protocol client, to observe what the server publishes.
struct Observer {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
}

impl Observer {
    async fn connect(server: &Server) -> Self {
        let (mut socket, _) = connect_async(server.url()).await.unwrap();
        let hello = Handshake::Hello {
            client: "observer".parse().unwrap(),
        };
        socket
            .send(Message::Binary(encode_messagepack(&hello).unwrap().into()))
            .await
            .unwrap();
        let mut observer = Self { socket };
        assert!(matches!(
            observer.recv().await,
            ServerMessage::Welcome { .. }
        ));
        observer
    }

    async fn recv(&mut self) -> ServerMessage {
        loop {
            let frame = timeout(WAIT, self.socket.next())
                .await
                .expect("timed out")
                .expect("connection ended")
                .expect("socket error");
            match frame {
                Message::Binary(bytes) => return decode_messagepack(&bytes).unwrap(),
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("unexpected frame {other:?}"),
            }
        }
    }

    /// Subscribes to everything; returns the snapshot's instances.
    async fn watch(&mut self) -> Vec<tanuki_protocol::InstanceEntry> {
        let message = ClientMessage::Subscribe {
            request: RequestId(1),
            subscription: SubscriptionId(1),
            query: Query::ALL,
        };
        self.socket
            .send(Message::Binary(
                encode_messagepack(&message).unwrap().into(),
            ))
            .await
            .unwrap();
        let ServerMessage::Snapshot { instances, .. } = self.recv().await else {
            panic!("expected a Snapshot");
        };
        assert!(matches!(
            self.recv().await,
            ServerMessage::Done { result: Ok(()), .. }
        ));
        instances
    }

    async fn change(&mut self) -> Change {
        let ServerMessage::Change { change, .. } = self.recv().await else {
            panic!("expected a Change");
        };
        change
    }
}

#[derive(Clone, Default)]
struct LogCapture(Arc<Mutex<Vec<u8>>>);

impl io::Write for LogCapture {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogCapture {
    type Writer = Self;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

impl LogCapture {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// Runs `f` with this thread's tracing output captured.
fn capture_logs(f: impl FnOnce()) -> String {
    let capture = LogCapture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(capture.clone())
        .with_ansi(false)
        .finish();
    tracing::subscriber::with_default(subscriber, f);
    capture.text()
}

// ---- connection ----

#[tokio::test]
async fn connect_gets_welcomed_and_serves_calls() {
    let server = Server::start();
    let client = server.client("a").await;
    // A round trip proves the handshake went through.
    assert_eq!(
        client
            .call_raw(key("nothing"), method("echo"), Value::Null, None)
            .await,
        Err(CallError::NotProvided)
    );
    assert!(client.closed().now_or_never().is_none());
}

#[tokio::test]
async fn server_shutdown_ends_everything() {
    let server = Server::start();
    let (client, connection) = connect(&server.url(), "a".parse().unwrap()).await.unwrap();
    let connection = tokio::spawn(connection);
    let other = server.client("b").await;
    provide(&other, "lamp").await;

    let pending = tokio::spawn({
        let client = client.clone();
        async move {
            client
                .call_raw(key("lamp"), method("hang"), Value::Null, None)
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    server.stop();

    timeout(WAIT, client.closed()).await.unwrap();
    assert_eq!(
        timeout(WAIT, pending).await.unwrap().unwrap(),
        Err(CallError::Disconnected)
    );
    let ended = timeout(WAIT, connection).await.unwrap().unwrap();
    assert!(
        matches!(
            ended,
            Err(ConnectionError::Closed | ConnectionError::Transport(_))
        ),
        "{ended:?}"
    );
    // Later requests fail at once, and closed() returns at once.
    assert_eq!(
        client
            .call_raw(key("lamp"), method("echo"), Value::Null, None)
            .await,
        Err(CallError::Disconnected)
    );
    client.closed().await;
}

#[tokio::test]
async fn dropping_every_client_ends_the_connection() {
    let server = Server::start();
    let (client, connection) = connect(&server.url(), "a".parse().unwrap()).await.unwrap();
    let connection = tokio::spawn(connection);
    client
        .call_raw(key("x"), method("echo"), Value::Null, None)
        .await
        .unwrap_err();
    drop(client);
    assert!(timeout(WAIT, connection).await.unwrap().unwrap().is_ok());
}

// ---- calls ----

#[tokio::test]
async fn call_round_trip_between_two_clients() {
    let server = Server::start();
    let provider = server.client("provider").await;
    let caller = server.client("caller").await;
    provide(&provider, "lamp").await;

    let echoed = Value::from_iter([("a", Value::Int(1))]);
    assert_eq!(
        caller
            .call_raw(key("lamp"), method("echo"), echoed.clone(), None)
            .await,
        Ok(echoed)
    );
    let sum = Value::List(vec![Value::Int(2), Value::Int(3), Value::Int(4)]);
    assert_eq!(
        caller.call_raw(key("lamp"), method("add"), sum, None).await,
        Ok(Value::Int(9))
    );
}

#[tokio::test]
async fn concurrent_calls_are_served_concurrently() {
    let server = Server::start();
    let provider = server.client("provider").await;
    let caller = server.client("caller").await;
    provide(&provider, "lamp").await;

    let slow = tokio::spawn({
        let caller = caller.clone();
        async move {
            caller
                .call_raw(key("lamp"), method("slow"), Value::Null, None)
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    // The slow call (800 ms) is in flight; fast ones must not wait for it.
    for _ in 0..3 {
        let fast = timeout(
            Duration::from_millis(400),
            caller.call_raw(key("lamp"), method("fast"), Value::Null, None),
        )
        .await
        .expect("a fast call was blocked by a slow one");
        assert_eq!(fast, Ok(Value::from("fast")));
    }
    assert!(!slow.is_finished());
    assert_eq!(slow.await.unwrap(), Ok(Value::from("slow")));

    let calls = (0..20).map(|n| {
        let caller = caller.clone();
        async move {
            caller
                .call_raw(key("lamp"), method("echo"), Value::Int(n), None)
                .await
        }
    });
    let results = futures_util::future::join_all(calls).await;
    for (n, result) in results.into_iter().enumerate() {
        assert_eq!(result, Ok(Value::Int(n as i64)));
    }
}

#[tokio::test]
async fn call_errors() {
    let server = Server::start();
    let provider = server.client("provider").await;
    let caller = server.client("caller").await;
    provide(&provider, "lamp").await;

    assert_eq!(
        caller
            .call_raw(key("other"), method("echo"), Value::Null, None)
            .await,
        Err(CallError::NotProvided)
    );
    assert_eq!(
        caller
            .call_raw(key("lamp"), method("nope"), Value::Null, None)
            .await,
        Err(CallError::UnknownMethod)
    );
    assert_eq!(
        caller
            .call_raw(
                key("lamp"),
                method("hang"),
                Value::Null,
                Some(Duration::from_millis(100))
            )
            .await,
        Err(CallError::Timeout)
    );
    // Too large: refused locally, and the connection stays usable.
    let huge = Value::Bytes(vec![0; MAX_FRAME + 1]);
    assert_eq!(
        caller
            .call_raw(key("lamp"), method("echo"), huge, None)
            .await,
        Err(CallError::TooLarge)
    );
    assert_eq!(
        caller
            .call_raw(key("lamp"), method("echo"), Value::Int(1), None)
            .await,
        Ok(Value::Int(1))
    );
    assert!(caller.closed().now_or_never().is_none());
}

// ---- provided instances ----

#[tokio::test]
async fn set_and_emit_reach_a_watcher() {
    let server = Server::start();
    let provider = server.client("provider").await;
    let mut observer = Observer::connect(&server).await;
    let lamp = provide(&provider, "lamp").await;
    assert_eq!(lamp.key(), &key("lamp"));

    let snapshot = observer.watch().await;
    assert_eq!(snapshot.len(), 1);
    assert_eq!(snapshot[0].instance.properties, props(false));

    lamp.set(props(true));
    let Change::Instance { instance, .. } = observer.change().await else {
        panic!("expected an instance change");
    };
    assert_eq!(instance.properties, props(true));

    lamp.emit(Value::from("blink"));
    assert_eq!(
        observer.change().await,
        Change::Event {
            key: key("lamp"),
            event: Value::from("blink")
        }
    );
}

#[tokio::test]
async fn offline_online_and_remove() {
    let server = Server::start();
    let provider = server.client("provider").await;
    let caller = server.client("caller").await;
    let lamp = provide(&provider, "lamp").await;
    let call = |name: &'static str| {
        let caller = caller.clone();
        async move {
            caller
                .call_raw(key("lamp"), method(name), Value::Int(7), None)
                .await
        }
    };

    // The handle's operations reach the server over another connection than
    // the caller's, so poll until they have taken effect.
    let eventually = |expected: fn(&Result<Value, CallError>) -> bool| {
        let call = &call;
        async move {
            for _ in 0..100 {
                if expected(&call("echo").await) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("the operation never took effect");
        }
    };

    lamp.set_offline();
    assert_eq!(lamp.state(), ProvidedState::Offline);
    eventually(|r| matches!(r, Err(CallError::ProviderOffline { .. }))).await;

    lamp.set_online(props(true));
    assert_eq!(lamp.state(), ProvidedState::Online);
    // Same dispatch as before.
    eventually(|r| *r == Ok(Value::Int(7))).await;

    lamp.remove();
    assert_eq!(lamp.state(), ProvidedState::Removed);
    eventually(|r| *r == Err(CallError::NotProvided)).await;

    // Dropped with a warning, not sent.
    let logs = capture_logs(|| lamp.set(props(true)));
    assert!(logs.contains("WARN"), "{logs}");
    assert!(logs.contains("lamp tanuki.on_off"), "{logs}");
    assert!(logs.contains("Removed"), "{logs}");
}

#[tokio::test]
async fn takeover_revokes_the_old_provider() {
    let server = Server::start();
    let first = server.client("first").await;
    let second = server.client("second").await;
    let old = provide(&first, "lamp").await;
    let mut observer = Observer::connect(&server).await;

    let revoked = tokio::spawn({
        let old = old.clone();
        async move { old.revoked().await }
    });
    second
        .provide_raw(key("lamp"), props(true), Arc::new(TestDispatch))
        .await
        .unwrap();
    let by = timeout(WAIT, revoked).await.unwrap().unwrap();
    assert_eq!(by.as_str(), "second");
    assert_eq!(old.state(), ProvidedState::Revoked { by });

    let logs = capture_logs(|| old.set(props(false)));
    assert!(logs.contains("WARN"), "{logs}");
    assert!(logs.contains("Revoked"), "{logs}");

    // The server keeps the new provider's properties.
    let snapshot = observer.watch().await;
    assert_eq!(snapshot[0].instance.properties, props(true));
    assert_eq!(snapshot[0].instance.provider.client().as_str(), "second");
}

#[tokio::test]
async fn disconnect_marks_handles_disconnected() {
    let server = Server::start();
    let provider = server.client("provider").await;
    let lamp = provide(&provider, "lamp").await;
    server.stop();
    timeout(WAIT, provider.closed()).await.unwrap();
    assert_eq!(lamp.state(), ProvidedState::Disconnected);
    assert!(lamp.revoked().now_or_never().is_none());
    let logs = capture_logs(|| lamp.set(props(true)));
    assert!(logs.contains("connection has ended"), "{logs}");
    assert!(matches!(
        provider
            .provide_raw(key("x"), props(true), Arc::new(TestDispatch))
            .await,
        Err(RequestError::Disconnected)
    ));
}

// ---- keepalive ----

fn quick_pings() -> Config {
    Config {
        ping_interval: Duration::from_millis(50),
        peer_silence: Duration::from_millis(300),
        ..Config::default()
    }
}

#[tokio::test]
async fn an_idle_client_answers_pings_and_survives() {
    let server = Server::start_with(quick_pings());
    let client = server.client("idle").await;
    // Several times the server's silence limit, with nothing sent by us.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        timeout(Duration::from_millis(10), client.closed())
            .await
            .is_err(),
        "the server dropped an idle client"
    );
    assert_eq!(
        client
            .call_raw(key("x"), method("echo"), Value::Null, None)
            .await,
        Err(CallError::NotProvided)
    );
}

/// Control for the test above: a peer that never reads (so never pongs) is
/// dropped within the silence limit.
#[tokio::test]
async fn a_silent_peer_is_dropped_with_these_settings() {
    let server = Server::start_with(quick_pings());
    let (mut socket, _) = connect_async(server.url()).await.unwrap();
    let hello = Handshake::Hello {
        client: "mute".parse().unwrap(),
    };
    socket
        .send(Message::Binary(encode_messagepack(&hello).unwrap().into()))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let mut ended = false;
    while let Ok(Some(frame)) = timeout(WAIT, socket.next()).await {
        if frame.is_err() || matches!(frame, Ok(Message::Close(_))) {
            ended = true;
            break;
        }
    }
    assert!(ended || socket.next().await.is_none());
}
