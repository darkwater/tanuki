//! Sans-io core of the Tanuki client: handshake state, ID allocation,
//! matching answers to requests and the routing tables, without sockets,
//! tasks or timers.
//!
//! The caller hands in a route value with each request and gets it back with
//! the answer. The route types are chosen by the layer above ([`Routes`]).
//! Unusual situations are reported as [`ProtocolError`]s; the message that
//! caused one is ignored and the state is unchanged.
//!
//! `no_std` + `alloc`.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod error;
mod machine;

#[cfg(test)]
mod tests;

pub use machine::{ClientCore, Disconnected, Event, Routes};

pub use error::{ExpectedAnswer, ProtocolError};
