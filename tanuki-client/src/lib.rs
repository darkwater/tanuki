//! Async Tanuki client over the sans-io `tanuki-client-core`.
//!
//! [`Client::new`] takes any byte-frame transport and returns the shared
//! [`Client`] plus the [`Connection`] future that drives it. Only the
//! `tokio` feature (on by default: [`connect`], [`connect_spawned`], the
//! WebSocket transport) needs a Tokio runtime.
#![feature(return_type_notation)]

mod callable;
mod client;
mod connection;
mod error;
mod provide;
mod provided;
mod routes;
mod watch;
#[cfg(feature = "tokio")]
mod ws;

pub use callable::{__private_client, Callable};
pub use client::Client;
pub use connection::Connection;
pub use error::{CallError, ConnectionError, RequestError};
pub use provide::{PropertiesSet, Provided};
pub use provided::{ProvidedState, RawProvided};
pub use routes::Dispatch;
pub use watch::{
    Decode, Instances, Raw, RawUpdate, RawWatch, States, Update, WATCH_CAPACITY, Watch, WatchEnded,
};
#[cfg(feature = "tokio")]
pub use ws::{ConnectError, WebSocketError, WebSocketTransport, connect, connect_spawned};
