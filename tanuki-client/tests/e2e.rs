//! End-to-end: the real server in-process, real WebSocket transport.
#![cfg(feature = "tokio")]

use std::{
    io,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::{FutureExt, SinkExt, Stream, StreamExt, future::BoxFuture};
use tanuki_client::{
    CallError, Client, ConnectionError, Dispatch, Instances, ProvidedState, RawUpdate,
    RequestError, Update, WATCH_CAPACITY, WatchEnded, connect, connect_spawned,
};
use tanuki_protocol::{
    Handshake, InstanceKey, MAX_FRAME, MethodName, Provider, ProviderError, Query, RemoteError,
    Selector, Value, encode_messagepack,
};
use tanukid::ws::Config;
use tokio::{runtime::Runtime, time::timeout};
use tokio_tungstenite::{connect_async, tungstenite::Message};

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
            let _ = tanukid::serve(listener, Duration::from_secs(30), config).await;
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

/// Serves `echo`, `add` (a list of ints), `slow`, `fast`, `huge` and `hang`.
struct TestDispatch;

impl Dispatch for TestDispatch {
    fn dispatch(
        &self,
        method: MethodName,
        args: Value,
    ) -> BoxFuture<'static, Result<Value, ProviderError>> {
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
                    _ => Err(ProviderError::InvalidArguments("expected a list".into())),
                },
                "slow" => {
                    tokio::time::sleep(Duration::from_millis(800)).await;
                    Ok(Value::from("slow"))
                }
                "fast" => Ok(Value::from("fast")),
                "huge" => Ok(Value::Bytes(vec![0; MAX_FRAME + 1])),
                "hang" => std::future::pending().await,
                _ => Err(ProviderError::UnknownMethod),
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

/// The next item of a watch.
async fn next<S, T>(stream: &mut S) -> Result<T, WatchEnded>
where
    S: Stream<Item = Result<T, WatchEnded>> + Unpin,
{
    timeout(WAIT, stream.next())
        .await
        .expect("timed out waiting for the watch")
        .expect("the watch ended without an error")
}

async fn expect_end<S, T>(stream: &mut S, reason: WatchEnded)
where
    S: Stream<Item = Result<T, WatchEnded>> + Unpin,
    T: std::fmt::Debug,
{
    assert_eq!(next(stream).await.unwrap_err(), reason);
    assert!(
        timeout(WAIT, stream.next()).await.unwrap().is_none(),
        "the watch should have ended"
    );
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
        Err(CallError::Remote(RemoteError::NotProvided))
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
        Err(CallError::Remote(RemoteError::NotProvided))
    );
    assert_eq!(
        caller
            .call_raw(key("lamp"), method("nope"), Value::Null, None)
            .await,
        Err(CallError::Remote(RemoteError::UnknownMethod))
    );
    // What the provider returns as a `ProviderError` arrives as a remote error.
    assert_eq!(
        caller
            .call_raw(key("lamp"), method("add"), Value::Null, None)
            .await,
        Err(CallError::Remote(RemoteError::InvalidArguments(
            "expected a list".into()
        )))
    );
    // A result too large for the provider's frame limit is replaced by `TooLarge`.
    assert_eq!(
        caller
            .call_raw(key("lamp"), method("huge"), Value::Null, None)
            .await,
        Err(CallError::Remote(RemoteError::TooLarge))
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
        Err(CallError::Remote(RemoteError::Timeout))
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
    eventually(|r| {
        matches!(
            r,
            Err(CallError::Remote(RemoteError::ProviderOffline { .. }))
        )
    })
    .await;

    lamp.set_online(props(true));
    assert_eq!(lamp.state(), ProvidedState::Online);
    // Same dispatch as before.
    eventually(|r| *r == Ok(Value::Int(7))).await;

    lamp.remove();
    assert_eq!(lamp.state(), ProvidedState::Removed);
    eventually(|r| *r == Err(CallError::Remote(RemoteError::NotProvided))).await;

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
    let watcher = server.client("watcher").await;
    let mut watch = watcher.watch_raw(Query::ALL).await.unwrap();
    let RawUpdate::Snapshot(snapshot) = next(&mut watch).await.unwrap() else {
        panic!("expected a Snapshot");
    };
    let lamp = snapshot.get(&key("lamp")).unwrap();
    assert_eq!(lamp.properties, props(true));
    assert_eq!(lamp.provider.client().as_str(), "second");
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

// ---- watches ----

fn key_of(entity: &str, interface: &str) -> InstanceKey {
    InstanceKey {
        entity: entity.parse().unwrap(),
        interface: interface.parse().unwrap(),
    }
}

fn snapshot_of(update: RawUpdate) -> Instances<Value, InstanceKey> {
    match update {
        Update::Snapshot(instances) => instances,
        other => panic!("expected a Snapshot, got {other:?}"),
    }
}

#[tokio::test]
async fn a_watch_streams_snapshot_then_changes() {
    let server = Server::start();
    let provider = server.client("provider").await;
    let watcher = server.client("watcher").await;
    let lamp = provide(&provider, "lamp").await;

    let mut watch = watcher.watch_raw(Query::ALL).await.unwrap();
    let snapshot = snapshot_of(next(&mut watch).await.unwrap());
    assert_eq!(snapshot.len(), 1);
    assert_eq!(snapshot.get(&key("lamp")).unwrap().properties, props(false));

    lamp.set(props(true));
    let Update::Changed { key: k, old, new } = next(&mut watch).await.unwrap() else {
        panic!("expected Changed");
    };
    assert_eq!(k, key("lamp"));
    assert_eq!(old.unwrap().properties, props(false));
    assert_eq!(new.properties, props(true));

    // A new instance appears.
    let fan = provide(&provider, "fan").await;
    let Update::Changed { key: k, old, new } = next(&mut watch).await.unwrap() else {
        panic!("expected Changed");
    };
    assert_eq!(k, key("fan"));
    assert!(old.is_none());
    assert_eq!(new.properties, props(false));

    lamp.emit(Value::from("blink"));
    let Update::Event { key: k, event } = next(&mut watch).await.unwrap() else {
        panic!("expected an Event");
    };
    assert_eq!((k, event), (key("lamp"), Value::from("blink")));

    fan.remove();
    let Update::Removed { key: k, old } = next(&mut watch).await.unwrap() else {
        panic!("expected Removed");
    };
    assert_eq!(k, key("fan"));
    assert_eq!(old.properties, props(false));
}

#[tokio::test]
async fn going_offline_and_online_is_a_change_of_the_provider() {
    let server = Server::start();
    let provider = server.client("provider").await;
    let watcher = server.client("watcher").await;
    let lamp = provide(&provider, "lamp").await;
    let mut watch = watcher.watch_raw(Query::ALL).await.unwrap();
    next(&mut watch).await.unwrap();

    lamp.set_offline();
    let Update::Changed { old, new, .. } = next(&mut watch).await.unwrap() else {
        panic!("expected Changed");
    };
    let old = old.unwrap();
    assert!(matches!(old.provider, Provider::Online { .. }));
    assert!(matches!(new.provider, Provider::Offline { .. }));
    assert_eq!(new.properties, old.properties);

    lamp.set_online(props(true));
    let Update::Changed { old, new, .. } = next(&mut watch).await.unwrap() else {
        panic!("expected Changed");
    };
    assert!(matches!(old.unwrap().provider, Provider::Offline { .. }));
    assert!(matches!(new.provider, Provider::Online { .. }));
    assert_eq!(new.properties, props(true));
}

#[tokio::test]
async fn queries_filter_by_entity_and_interface() {
    let server = Server::start();
    let provider = server.client("provider").await;
    let watcher = server.client("watcher").await;
    let lamp = provide(&provider, "lamp").await;
    let fan = provide(&provider, "fan").await;
    let lamp_light = provider
        .provide_raw(
            key_of("lamp", "tanuki.light"),
            Value::Int(1),
            Arc::new(TestDispatch),
        )
        .await
        .unwrap();

    let mut by_entity = watcher
        .watch_raw(Query {
            entity: Selector::Equals("lamp".parse().unwrap()),
            interface: Selector::Any,
        })
        .await
        .unwrap();
    let snapshot = snapshot_of(next(&mut by_entity).await.unwrap());
    assert_eq!(snapshot.len(), 2);
    assert!(snapshot.get(&key("lamp")).is_some());
    assert!(snapshot.get(&key_of("lamp", "tanuki.light")).is_some());

    let mut by_interface = watcher
        .watch_raw(Query {
            entity: Selector::Any,
            interface: Selector::Equals("tanuki.on_off".parse().unwrap()),
        })
        .await
        .unwrap();
    let snapshot = snapshot_of(next(&mut by_interface).await.unwrap());
    assert_eq!(snapshot.len(), 2);
    assert!(snapshot.get(&key("lamp")).is_some());
    assert!(snapshot.get(&key("fan")).is_some());

    // Updates the queries don't match are skipped; the first one that does
    // match is the next item.
    fan.set(props(true));
    lamp_light.set(Value::Int(2));
    lamp.set(props(true));
    let Update::Changed { key: k, .. } = next(&mut by_entity).await.unwrap() else {
        panic!("expected Changed");
    };
    assert_eq!(k, key_of("lamp", "tanuki.light"));
    let Update::Changed { key: k, .. } = next(&mut by_interface).await.unwrap() else {
        panic!("expected Changed");
    };
    assert_eq!(k, key("fan"));
}

#[tokio::test]
async fn states_collapse_changes_made_before_the_first_poll() {
    let server = Server::start();
    let provider = server.client("provider").await;
    let watcher = server.client("watcher").await;
    let lamp = provide(&provider, "lamp").await;

    // `states` subscribes first: the server sends each change to the
    // subscriptions in order, so `states` gets it before `barrier`.
    let mut states = watcher.watch_raw(Query::ALL).await.unwrap().states();
    let mut barrier = watcher.watch_raw(Query::ALL).await.unwrap();
    next(&mut barrier).await.unwrap();

    for n in 1..=5 {
        lamp.set(Value::Int(n));
    }
    // Once `barrier` has seen the last change, `states` has it queued too.
    loop {
        let Update::Changed { new, .. } = next(&mut barrier).await.unwrap() else {
            panic!("expected Changed");
        };
        if new.properties == Value::Int(5) {
            break;
        }
    }

    let state = next(&mut states).await.unwrap();
    assert_eq!(state.get(&key("lamp")).unwrap().properties, Value::Int(5));
    assert!(
        timeout(Duration::from_millis(100), states.next())
            .await
            .is_err(),
        "the intermediate states should have been skipped"
    );

    lamp.set(Value::Int(6));
    let state = next(&mut states).await.unwrap();
    assert_eq!(state.get(&key("lamp")).unwrap().properties, Value::Int(6));
}

#[tokio::test]
async fn states_skip_events_that_change_nothing() {
    let server = Server::start();
    let provider = server.client("provider").await;
    let watcher = server.client("watcher").await;
    let lamp = provide(&provider, "lamp").await;

    let mut states = watcher.watch_raw(Query::ALL).await.unwrap().states();
    next(&mut states).await.unwrap();

    lamp.emit(Value::from("pressed"));
    assert!(
        timeout(Duration::from_millis(100), states.next())
            .await
            .is_err(),
        "an event alone should not produce a state"
    );
    lamp.set(Value::Int(1));
    let state = next(&mut states).await.unwrap();
    assert_eq!(state.get(&key("lamp")).unwrap().properties, Value::Int(1));
}

#[tokio::test]
async fn a_watch_that_is_not_read_lags_alone() {
    const CHANGES: i64 = WATCH_CAPACITY as i64 + 100;
    let server = Server::start();
    let provider = server.client("provider").await;
    let watcher = server.client("watcher").await;
    let lamp = provide(&provider, "lamp").await;

    let mut slow = watcher.watch_raw(Query::ALL).await.unwrap();
    let mut fast = watcher.watch_raw(Query::ALL).await.unwrap();
    let (forward, mut seen) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(Ok(update)) = fast.next().await {
            if forward.send(update).is_err() {
                break;
            }
        }
    });

    async fn wait_for_value(seen: &mut tokio::sync::mpsc::UnboundedReceiver<RawUpdate>, n: i64) {
        loop {
            let update = timeout(WAIT, seen.recv()).await.unwrap().unwrap();
            if let Update::Changed { new, .. } = update
                && new.properties == Value::Int(n)
            {
                return;
            }
        }
    }

    for n in 1..=CHANGES {
        lamp.set(Value::Int(n));
    }
    // The fast watch saw everything, so the slow one was offered it all.
    wait_for_value(&mut seen, CHANGES).await;

    // The slow watch still delivers what it buffered, then reports the lag.
    let mut buffered = 0;
    loop {
        match next(&mut slow).await {
            Ok(_) => buffered += 1,
            Err(reason) => {
                assert_eq!(reason, WatchEnded::Lagged);
                break;
            }
        }
    }
    assert!(
        buffered >= WATCH_CAPACITY,
        "only {buffered} updates buffered"
    );
    assert!(timeout(WAIT, slow.next()).await.unwrap().is_none());

    // Everything else carries on, without a protocol error.
    lamp.set(Value::Int(-1));
    wait_for_value(&mut seen, -1).await;
    assert!(watcher.closed().now_or_never().is_none());
    let mut again = watcher.watch_raw(Query::ALL).await.unwrap();
    let snapshot = snapshot_of(next(&mut again).await.unwrap());
    assert_eq!(
        snapshot.get(&key("lamp")).unwrap().properties,
        Value::Int(-1)
    );
}

#[tokio::test]
async fn server_shutdown_ends_watches_and_states() {
    let server = Server::start();
    let provider = server.client("provider").await;
    let watcher = server.client("watcher").await;
    provide(&provider, "lamp").await;
    let mut watch = watcher.watch_raw(Query::ALL).await.unwrap();
    let mut states = watcher.watch_raw(Query::ALL).await.unwrap().states();
    next(&mut watch).await.unwrap();
    next(&mut states).await.unwrap();

    server.stop();
    expect_end(&mut watch, WatchEnded::Disconnected).await;
    expect_end(&mut states, WatchEnded::Disconnected).await;
    assert!(matches!(
        watcher.watch_raw(Query::ALL).await,
        Err(RequestError::Disconnected)
    ));
}

#[tokio::test]
async fn dropping_a_watch_unsubscribes_it() {
    let server = Server::start();
    let provider = server.client("provider").await;
    let watcher = server.client("watcher").await;
    let lamp = provide(&provider, "lamp").await;
    let mut kept = watcher.watch_raw(Query::ALL).await.unwrap();
    next(&mut kept).await.unwrap();

    let dropped = watcher.watch_raw(Query::ALL).await.unwrap();
    let dropped_states = watcher.watch_raw(Query::ALL).await.unwrap().states();
    drop(dropped);
    drop(dropped_states);
    // Changes in flight while the unsubscribes are handled.
    for n in 1..=50 {
        lamp.set(Value::Int(n));
    }
    for n in 1..=50 {
        let Update::Changed { new, .. } = next(&mut kept).await.unwrap() else {
            panic!("expected Changed");
        };
        assert_eq!(new.properties, Value::Int(n));
    }
    assert!(watcher.closed().now_or_never().is_none());
    // The round trip also shows the connection handles requests.
    let mut again = watcher.watch_raw(Query::ALL).await.unwrap();
    snapshot_of(next(&mut again).await.unwrap());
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
        Err(CallError::Remote(RemoteError::NotProvided))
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
