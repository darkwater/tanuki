//! Async Tanuki client over the sans-io `tanuki-client-core`.
//!
//! [`Client::new`] takes any byte-frame transport and returns the shared
//! [`Client`] plus the [`Connection`] future that drives it. Only the
//! `tokio` feature (on by default: [`connect`], [`connect_spawned`], the
//! WebSocket transport) needs a Tokio runtime; the `web` feature is its
//! counterpart for browsers (`connect_web`, wasm32), and the `embassy`
//! feature for embedded targets (`connect_embassy`, over embassy-net).
//!
//! Without the `std` feature it is `no_std` + `alloc` and takes its locks
//! from the `critical-section` crate (feature `critical-section`), for
//! embedded targets.
//!
//! It also re-exports the protocol ([`tanuki_protocol`]) and the macros at its
//! root, because the code `#[interface]` generates names everything through
//! one crate called `tanuki`: the facade normally, and this crate in crates
//! the facade itself depends on (`tanuki-interfaces` writes
//! `extern crate tanuki_client as tanuki;`).
#![no_std]
#![feature(return_type_notation)]

extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

mod callable;
mod client;
mod connection;
#[cfg(feature = "embassy")]
mod embassy;
mod error;
mod provide;
mod provided;
mod routes;
mod sync;
mod watch;
#[cfg(feature = "web")]
mod web;
#[cfg(feature = "tokio")]
mod ws;

pub use callable::{__private_client, Callable};
pub use client::Client;
pub use connection::Connection;
#[cfg(feature = "embassy")]
pub use embassy::{
    EmbassyConfig, EmbassyConnectError, EmbassyConnection, EmbassyTransport, HandshakeError,
    SocketError, connect_embassy,
};
pub use error::{CallError, ConnectionError, RequestError};
pub use provide::{Handles, Provided};
pub use provided::{ProvidedState, RawProvided};
pub use routes::Dispatch;
pub use tanuki_macros::interface;
pub use tanuki_protocol::*;
pub use watch::{
    Decode, Instances, Raw, RawUpdate, RawWatch, States, Update, WATCH_CAPACITY, Watch, WatchEnded,
};
#[cfg(feature = "web")]
pub use web::{BrowserSocketError, BrowserTransport, WebConnectError, connect_web};
#[cfg(feature = "tokio")]
pub use ws::{ConnectError, WebSocketError, WebSocketTransport, connect, connect_spawned};
