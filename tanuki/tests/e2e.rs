//! A generated interface end to end: the real server and WebSocket transport,
//! served through `provide_raw` and called through a proxy.
#![feature(return_type_notation)]

use std::{marker::PhantomData, net::SocketAddr, sync::Arc, time::Duration};

use futures_util::{FutureExt, future::BoxFuture};
use tanuki::{
    CallError, Client, Data, Dispatch, EntityId, InstanceKey, Interface, MethodName, ProviderError,
    RemoteError, Serve, Value, connect_spawned,
};
use tanukid::ws::Config;
use tokio::runtime::Runtime;

#[tanuki::interface("test.counter")]
pub mod counter {
    pub struct Properties {
        pub count: i32,
    }

    pub struct Overflow {
        pub max: i32,
    }

    pub trait Methods {
        async fn value(&self) -> i32;
        async fn add(&self, by: i32, note: Option<String>) -> Result<i32, Overflow>;
        async fn slow(&self);
        async fn greet(&self, name: String) -> String;
    }
}

struct Counter {
    count: std::sync::Mutex<i32>,
}

impl counter::Methods for Counter {
    async fn value(&self) -> i32 {
        *self.count.lock().unwrap()
    }

    async fn add(&self, by: i32, _note: Option<String>) -> Result<i32, counter::Overflow> {
        let mut count = self.count.lock().unwrap();
        if *count + by > 100 {
            return Err(counter::Overflow { max: 100 });
        }
        *count += by;
        Ok(*count)
    }

    async fn slow(&self) {
        tokio::time::sleep(Duration::from_secs(5)).await;
    }

    async fn greet(&self, name: String) -> String {
        format!("hello {name}")
    }
}

/// What the client's `provide` will be: serves `I` with provider `M`.
struct Served<I, M> {
    provider: Arc<M>,
    interface: PhantomData<fn() -> I>,
}

impl<I, M> Dispatch for Served<I, M>
where
    I: Serve<M, dispatch(..): Send>,
    M: Send + Sync + 'static,
{
    fn dispatch(
        &self,
        method: MethodName,
        args: Value,
    ) -> BoxFuture<'static, Result<Value, ProviderError>> {
        let provider = self.provider.clone();
        async move { I::dispatch(&provider, &method, args).await }.boxed()
    }
}

/// A raw provider that answers every call with a string.
struct Liar;

impl Dispatch for Liar {
    fn dispatch(
        &self,
        _: MethodName,
        _: Value,
    ) -> BoxFuture<'static, Result<Value, ProviderError>> {
        async { Ok(Value::from("not an int")) }.boxed()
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

fn key(entity: &EntityId) -> InstanceKey {
    InstanceKey {
        entity: entity.clone(),
        interface: counter::Interface::NAME.parse().unwrap(),
    }
}

async fn provide_counter(client: &Client, entity: &EntityId) {
    let served = Served::<counter::Interface, _> {
        provider: Arc::new(Counter {
            count: std::sync::Mutex::new(1),
        }),
        interface: PhantomData,
    };
    client
        .provide_raw(
            key(entity),
            counter::Properties { count: 1 }.to_value(),
            Arc::new(served),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn calls_return_typed_values() {
    let server = Server::start();
    let lamp = entity("hall.counter");
    let provider = server.client("provider").await;
    provide_counter(&provider, &lamp).await;

    let caller = server.client("caller").await;
    let proxy = caller.proxy::<counter::Interface>(&lamp);
    assert_eq!(proxy.value().await, Ok(1));
    assert_eq!(proxy.add(4, None).await, Ok(Ok(5)));
    assert_eq!(proxy.add(1, Some("again".into())).await, Ok(Ok(6)));
    assert_eq!(
        proxy.greet("tanuki".into()).await,
        Ok("hello tanuki".into())
    );
}

#[tokio::test]
async fn domain_errors_are_part_of_the_reply() {
    let server = Server::start();
    let lamp = entity("hall.counter");
    let provider = server.client("provider").await;
    provide_counter(&provider, &lamp).await;

    let caller = server.client("caller").await;
    let proxy = caller.proxy::<counter::Interface>(&lamp);
    assert_eq!(
        proxy.add(1000, None).await,
        Ok(Err(counter::Overflow { max: 100 }))
    );
}

#[tokio::test]
async fn failures_outside_the_method_are_call_errors() {
    let server = Server::start();
    let caller = server.client("caller").await;
    // Nobody provides it.
    let proxy = caller.proxy::<counter::Interface>(&entity("nowhere"));
    assert_eq!(
        proxy.value().await,
        Err(CallError::Remote(RemoteError::NotProvided))
    );
}

#[tokio::test]
async fn with_timeout_bounds_the_call() {
    let server = Server::start();
    let lamp = entity("hall.counter");
    let provider = server.client("provider").await;
    provide_counter(&provider, &lamp).await;

    let caller = server.client("caller").await;
    let proxy = caller
        .proxy::<counter::Interface>(&lamp)
        .with_timeout(Duration::from_millis(100));
    assert_eq!(
        proxy.slow().await,
        Err(CallError::Remote(RemoteError::Timeout))
    );
    // The proxy is still usable, and the timeout is the proxy's own.
    assert_eq!(proxy.value().await, Ok(1));
}

#[tokio::test]
async fn a_reply_of_the_wrong_type_is_invalid() {
    let server = Server::start();
    let lamp = entity("hall.counter");
    let provider = server.client("provider").await;
    provider
        .provide_raw(
            key(&lamp),
            counter::Properties { count: 0 }.to_value(),
            Arc::new(Liar),
        )
        .await
        .unwrap();

    let caller = server.client("caller").await;
    let proxy = caller.proxy::<counter::Interface>(&lamp);
    assert!(matches!(
        proxy.value().await,
        Err(CallError::InvalidReply(_))
    ));
}

#[tokio::test]
async fn bad_arguments_reach_the_caller() {
    let server = Server::start();
    let lamp = entity("hall.counter");
    let provider = server.client("provider").await;
    provide_counter(&provider, &lamp).await;

    let caller = server.client("caller").await;
    // Untyped: the proxy can't send a bad argument.
    let reply = caller
        .call_raw(
            key(&lamp),
            "add".parse().unwrap(),
            Value::from_iter([("by", Value::from("many"))]),
            None,
        )
        .await;
    assert!(matches!(
        reply,
        Err(CallError::Remote(RemoteError::InvalidArguments(_)))
    ));
}
