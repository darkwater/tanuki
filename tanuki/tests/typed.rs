//! The typed client layer end to end: `provide` with several interfaces,
//! `Provided<I>` handles and typed watches, against the real server and
//! WebSocket transport.
#![feature(return_type_notation)]

use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures_util::{FutureExt, Stream, StreamExt, future::BoxFuture};
use tanuki::{
    Client, Data, Dispatch, EntityId, Instances, MAX_FRAME, MethodName, Provided, ProvidedState,
    Provider, ProviderError, RequestError, Selector, Update, Value, Watch, WatchEnded,
    connect_spawned,
};
use tanukid::ws::Config;
use tokio::{runtime::Runtime, time::timeout};

const WAIT: Duration = Duration::from_secs(5);

#[tanuki::interface("test.on_off")]
pub mod on_off {
    pub struct Properties {
        pub on: bool,
    }

    pub enum Event {
        Toggled,
    }

    pub trait Methods {
        async fn set(&self, on: bool);
    }
}

#[tanuki::interface("test.light")]
pub mod light {
    pub struct Properties {
        pub brightness: u8,
    }

    pub trait Methods {
        async fn dim(&self, to: u8) -> u8;
    }
}

/// Properties only; big enough to break the frame limit.
#[tanuki::interface("test.blob")]
pub mod blob {
    pub struct Properties {
        pub data: Vec<u8>,
    }
}

struct Lamp {
    on_off: Provided<on_off::Interface>,
    light: Provided<light::Interface>,
    calls: AtomicUsize,
}

impl on_off::Methods for Lamp {
    async fn set(&self, on: bool) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.on_off.set(on_off::Properties { on });
    }
}

impl light::Methods for Lamp {
    async fn dim(&self, to: u8) -> u8 {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.light.set(light::Properties { brightness: to });
        to
    }
}

fn lamp((on_off, light): (Provided<on_off::Interface>, Provided<light::Interface>)) -> Lamp {
    Lamp {
        on_off,
        light,
        calls: AtomicUsize::new(0),
    }
}

struct Server {
    runtime: Option<Runtime>,
    address: SocketAddr,
}

impl Server {
    fn start() -> Self {
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std_listener.set_nonblocking(true).unwrap();
        let address = std_listener.local_addr().unwrap();
        let runtime = Runtime::new().unwrap();
        runtime.spawn(async move {
            let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
            let _ = tanukid::serve(listener, Duration::from_secs(30), Config::default()).await;
        });
        Self {
            runtime: Some(runtime),
            address,
        }
    }

    async fn client(&self, name: &str) -> Client {
        connect_spawned(&format!("ws://{}/ws", self.address), name.parse().unwrap())
            .await
            .unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

fn entity(name: &str) -> EntityId {
    name.parse().unwrap()
}

async fn next<S: Stream + Unpin>(stream: &mut S) -> S::Item {
    timeout(WAIT, stream.next())
        .await
        .expect("timed out waiting for an update")
        .expect("the stream ended")
}

async fn update<I: tanuki::Interface>(watch: &mut Watch<I>) -> Update<I> {
    next(watch).await.expect("the watch ended with an error")
}

/// A watch of `I` on one entity, past its (empty) snapshot.
async fn watch_empty<I: tanuki::Interface>(client: &Client, entity: &EntityId) -> Watch<I> {
    let mut watch = client
        .watch::<I>(Selector::Equals(entity.clone()))
        .await
        .unwrap();
    let Update::Snapshot(snapshot) = update(&mut watch).await else {
        panic!("expected a snapshot");
    };
    assert!(snapshot.is_empty());
    watch
}

macro_rules! expect {
    ($pattern:pat = $value:expr) => {
        let $pattern = $value else {
            panic!("unexpected update");
        };
    };
}

struct Switch {
    on_off: Provided<on_off::Interface>,
}

impl on_off::Methods for Switch {
    async fn set(&self, on: bool) {
        self.on_off.set(on_off::Properties { on });
    }
}

#[tokio::test]
async fn one_interface_needs_no_tuple() {
    let server = Server::start();
    let id = entity("hall.switch");
    let provider = server.client("provider").await;
    let switch = provider
        .provide(&id, on_off::Properties { on: false }, |on_off| Switch {
            on_off,
        })
        .await
        .unwrap();
    assert_eq!(switch.on_off.state(), ProvidedState::Online);

    let caller = server.client("caller").await;
    let mut watch = caller
        .watch::<on_off::Interface>(Selector::Equals(id.clone()))
        .await
        .unwrap();
    expect!(Update::Snapshot(snapshot) = update(&mut watch).await);
    assert!(!snapshot.get(&id).unwrap().properties.on);

    caller
        .proxy::<on_off::Interface>(&id)
        .set(true)
        .await
        .unwrap();
    expect!(Update::Changed { new, .. } = update(&mut watch).await);
    assert!(new.properties.on);
}

#[tokio::test]
async fn two_interfaces_are_served_by_one_implementation() {
    let server = Server::start();
    let id = entity("hall.lamp");
    let provider = server.client("provider").await;
    // Also proves the `provide` future is `Send`.
    let task = tokio::spawn({
        let provider = provider.clone();
        let id = id.clone();
        async move {
            provider
                .provide(
                    &id,
                    (
                        on_off::Properties { on: false },
                        light::Properties { brightness: 10 },
                    ),
                    lamp,
                )
                .await
        }
    });
    let served: Arc<Lamp> = task.await.unwrap().unwrap();

    let caller = server.client("caller").await;
    caller
        .proxy::<on_off::Interface>(&id)
        .set(true)
        .await
        .unwrap();
    assert_eq!(caller.proxy::<light::Interface>(&id).dim(40).await, Ok(40));
    // The returned `Arc` is the one serving.
    assert_eq!(served.calls.load(Ordering::SeqCst), 2);

    let mut on_offs = caller
        .watch::<on_off::Interface>(Selector::Any)
        .await
        .unwrap()
        .states();
    let Ok(on_offs) = next(&mut on_offs).await else {
        panic!("watch ended");
    };
    assert_eq!(
        on_offs.get(&id).unwrap().properties,
        on_off::Properties { on: true }
    );
    let mut lights = caller
        .watch::<light::Interface>(Selector::Any)
        .await
        .unwrap()
        .states();
    let Ok(lights) = next(&mut lights).await else {
        panic!("watch ended");
    };
    assert_eq!(
        lights.get(&id).unwrap().properties,
        light::Properties { brightness: 40 }
    );
}

#[tokio::test]
async fn a_handle_set_inside_the_closure_arrives_after_the_initial_properties() {
    let server = Server::start();
    let id = entity("hall.lamp");
    let watcher = server.client("watcher").await;
    let mut watch = watch_empty::<on_off::Interface>(&watcher, &id).await;

    let provider = server.client("provider").await;
    let served = provider
        .provide(
            &id,
            (
                on_off::Properties { on: false },
                light::Properties { brightness: 1 },
            ),
            |(on_off, light)| {
                on_off.set(on_off::Properties { on: true });
                on_off.emit(on_off::Event::Toggled);
                lamp((on_off, light))
            },
        )
        .await
        .unwrap();

    expect!(Update::Changed { old: None, new, .. } = update(&mut watch).await);
    assert_eq!(new.properties, on_off::Properties { on: false });
    expect!(
        Update::Changed {
            old: Some(old),
            new,
            ..
        } = update(&mut watch).await
    );
    assert_eq!(old.properties, on_off::Properties { on: false });
    assert_eq!(new.properties, on_off::Properties { on: true });
    expect!(Update::Event { event, .. } = update(&mut watch).await);
    assert_eq!(event, on_off::Event::Toggled);
    assert_eq!(served.on_off.state(), ProvidedState::Online);
}

#[tokio::test]
async fn typed_handles_are_seen_by_a_typed_watch() {
    let server = Server::start();
    let id = entity("hall.lamp");
    let watcher = server.client("watcher").await;
    let mut watch = watch_empty::<on_off::Interface>(&watcher, &id).await;
    let mut states = watcher
        .watch::<on_off::Interface>(Selector::Any)
        .await
        .unwrap()
        .states();
    assert!(next(&mut states).await.unwrap().is_empty());

    let provider = server.client("provider").await;
    let served = provider
        .provide(
            &id,
            (
                on_off::Properties { on: false },
                light::Properties { brightness: 1 },
            ),
            lamp,
        )
        .await
        .unwrap();
    expect!(Update::Changed { old: None, new, .. } = update(&mut watch).await);
    assert!(matches!(new.provider, Provider::Online { .. }));
    let states_now: Instances<on_off::Properties> = next(&mut states).await.unwrap();
    assert_eq!(states_now.len(), 1);

    served.on_off.set(on_off::Properties { on: true });
    expect!(
        Update::Changed {
            key,
            old: Some(old),
            new
        } = update(&mut watch).await
    );
    assert_eq!(key, id);
    assert!(!old.properties.on);
    assert!(new.properties.on);

    served.on_off.emit(on_off::Event::Toggled);
    expect!(Update::Event { key, event } = update(&mut watch).await);
    assert_eq!((key, event), (id.clone(), on_off::Event::Toggled));

    served.on_off.set_offline();
    expect!(Update::Changed { new, .. } = update(&mut watch).await);
    assert!(matches!(new.provider, Provider::Offline { .. }));
    assert!(new.properties.on);
    assert_eq!(served.on_off.state(), ProvidedState::Offline);

    served.on_off.set_online(on_off::Properties { on: false });
    expect!(Update::Changed { new, .. } = update(&mut watch).await);
    assert!(matches!(new.provider, Provider::Online { .. }));
    assert!(!new.properties.on);
    // The dispatch route survived the round trip.
    let caller = server.client("caller").await;
    caller
        .proxy::<on_off::Interface>(&id)
        .set(true)
        .await
        .unwrap();
    expect!(Update::Changed { new, .. } = update(&mut watch).await);
    assert!(new.properties.on);

    // `.states()` followed all of it and ended on the latest.
    let mut last = None;
    while let Ok(Some(state)) = timeout(Duration::from_millis(200), states.next()).await {
        last = Some(state.unwrap());
    }
    assert!(last.unwrap().get(&id).unwrap().properties.on);

    served.on_off.remove();
    expect!(Update::Removed { key, old } = update(&mut watch).await);
    assert_eq!(key, id);
    assert!(old.properties.on);
    assert_eq!(served.on_off.state(), ProvidedState::Removed);
    // The other interface is untouched.
    assert_eq!(served.light.state(), ProvidedState::Online);
}

#[tokio::test]
async fn revoked_resolves_when_another_client_takes_over() {
    let server = Server::start();
    let id = entity("hall.lamp");
    let provider = server.client("provider").await;
    let served = provider
        .provide(
            &id,
            (
                on_off::Properties { on: false },
                light::Properties { brightness: 1 },
            ),
            lamp,
        )
        .await
        .unwrap();

    let usurper = server.client("usurper").await;
    usurper
        .provide_raw(
            tanuki::InstanceKey {
                entity: id.clone(),
                interface: "test.on_off".parse().unwrap(),
            },
            on_off::Properties { on: true }.to_value(),
            Arc::new(Silent),
        )
        .await
        .unwrap();
    let by = timeout(WAIT, served.on_off.revoked()).await.unwrap();
    assert_eq!(by.as_str(), "usurper");
    assert!(matches!(
        served.on_off.state(),
        ProvidedState::Revoked { .. }
    ));
}

struct Silent;

impl Dispatch for Silent {
    fn dispatch(
        &self,
        _: MethodName,
        _: Value,
    ) -> BoxFuture<'static, Result<Value, ProviderError>> {
        async { Ok(Value::Null) }.boxed()
    }
}

#[tokio::test]
async fn undecodable_values_are_dropped_by_a_typed_watch() {
    let server = Server::start();
    let id = entity("hall.lamp");
    let watcher = server.client("watcher").await;
    let mut watch = watch_empty::<on_off::Interface>(&watcher, &id).await;

    let raw = server.client("raw").await;
    let provided = raw
        .provide_raw(
            tanuki::InstanceKey {
                entity: id.clone(),
                interface: "test.on_off".parse().unwrap(),
            },
            Value::from_iter([("on", Value::from("yes"))]),
            Arc::new(Silent),
        )
        .await
        .unwrap();

    // A late watcher doesn't see it either.
    let mut states = watcher
        .watch::<on_off::Interface>(Selector::Any)
        .await
        .unwrap()
        .states();
    assert!(next(&mut states).await.unwrap().is_empty());

    // Bad events are dropped; the instance isn't there yet, so a good event
    // is the next thing the watch yields.
    provided.emit(Value::from("not-an-event"));
    provided.emit(on_off::Event::Toggled.to_value());
    expect!(Update::Event { event, .. } = update(&mut watch).await);
    assert_eq!(event, on_off::Event::Toggled);

    // A correct value makes it appear, as new.
    provided.set(on_off::Properties { on: true }.to_value());
    expect!(Update::Changed { old: None, new, .. } = update(&mut watch).await);
    assert!(new.properties.on);

    // And a bad one makes it vanish again.
    provided.set(Value::from_iter([("on", Value::Int(3))]));
    expect!(Update::Removed { old, .. } = update(&mut watch).await);
    assert!(old.properties.on);
}

#[tokio::test]
async fn a_too_large_value_in_a_later_interface_provides_nothing() {
    struct Big {
        dropped: Arc<AtomicBool>,
    }
    impl on_off::Methods for Big {
        async fn set(&self, _: bool) {}
    }
    impl Drop for Big {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    let server = Server::start();
    let id = entity("hall.big");
    let watcher = server.client("watcher").await;
    let mut watch = watcher
        .watch::<on_off::Interface>(Selector::Any)
        .await
        .unwrap();
    expect!(Update::Snapshot(_) = update(&mut watch).await);

    let provider = server.client("provider").await;
    let dropped = Arc::new(AtomicBool::new(false));
    let error = provider
        .provide(
            &id,
            (
                on_off::Properties { on: true },
                blob::Properties {
                    data: vec![0; MAX_FRAME],
                },
            ),
            |_handles| Big {
                dropped: dropped.clone(),
            },
        )
        .await
        .err();
    assert!(matches!(error, Some(RequestError::TooLarge)));
    assert!(
        dropped.load(Ordering::SeqCst),
        "the implementation is dropped"
    );

    // The first interface never appeared: the next thing the watcher sees is
    // a later, unrelated instance. The same client still works.
    let other = entity("hall.other");
    provider
        .provide(
            &other,
            (
                on_off::Properties { on: false },
                light::Properties { brightness: 0 },
            ),
            lamp,
        )
        .await
        .unwrap();
    expect!(Update::Changed { key, .. } = update(&mut watch).await);
    assert_eq!(key, other);
}

#[tokio::test]
async fn the_same_interface_twice_is_an_error() {
    let server = Server::start();
    let provider = server.client("provider").await;
    let built = Arc::new(AtomicBool::new(false));
    let error = provider
        .provide(
            &entity("hall.lamp"),
            (
                on_off::Properties { on: true },
                on_off::Properties { on: false },
            ),
            |_| {
                built.store(true, Ordering::SeqCst);
                Silent2
            },
        )
        .await
        .err();
    assert!(
        matches!(error, Some(RequestError::DuplicateInterface(name)) if name.as_str() == "test.on_off")
    );
    assert!(!built.load(Ordering::SeqCst));
}

struct Silent2;

impl on_off::Methods for Silent2 {
    async fn set(&self, _: bool) {}
}

#[tokio::test]
async fn watch_ends_with_disconnected_when_the_connection_drops() {
    let server = Server::start();
    let watcher = server.client("watcher").await;
    let mut watch = watcher
        .watch::<on_off::Interface>(Selector::Any)
        .await
        .unwrap();
    expect!(Update::Snapshot(_) = update(&mut watch).await);
    drop(server);
    assert_eq!(next(&mut watch).await.err(), Some(WatchEnded::Disconnected));
}

/// A minimal HTTP client for the push endpoint.
async fn http_push(address: SocketAddr, entity: &EntityId, body: &str) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let request = format!(
        "PUT /entities/{entity}/tanuki.battery HTTP/1.1\r\nhost: {address}\r\n\
         connection: close\r\ntanuki-client: phone cron\r\n\
         content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 204"), "{response}");
}

#[tokio::test]
async fn a_battery_pushed_over_http_is_seen_by_a_typed_watch() {
    use tanuki::interfaces::battery;

    let server = Server::start();
    let id = entity("phone");
    let watcher = server.client("widget").await;
    let mut watch = watcher
        .watch::<battery::Interface>(Selector::Any)
        .await
        .unwrap();
    expect!(Update::Snapshot(snapshot) = update(&mut watch).await);
    assert!(snapshot.is_empty());

    // An integer level and no `charging`.
    http_push(server.address, &id, r#"{"level": 80}"#).await;
    expect!(
        Update::Changed {
            key,
            old: None,
            new
        } = update(&mut watch).await
    );
    assert_eq!(key, id);
    assert_eq!(new.properties.level, 80);
    assert_eq!(new.properties.charging, None);
    assert!(matches!(new.provider, Provider::Pushed { .. }));

    // `80.0` is loose enough for a `u8`.
    http_push(server.address, &id, r#"{"level": 80.0, "charging": true}"#).await;
    expect!(
        Update::Changed {
            old: Some(old),
            new,
            ..
        } = update(&mut watch).await
    );
    assert_eq!(old.properties.charging, None);
    assert_eq!(new.properties.level, 80);
    assert_eq!(new.properties.charging, Some(true));
    assert!(matches!(new.provider, Provider::Pushed { .. }));
}
