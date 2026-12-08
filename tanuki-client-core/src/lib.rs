//! Sans-io core of the Tanuki client: handshake state, ID allocation,
//! matching answers to requests and the routing tables, without sockets,
//! tasks or timers.
//!
//! The caller hands in a route value with each request and gets it back with
//! the answer. The route types are chosen by the layer above ([`Routes`]).
//! Unusual situations are reported as [`ProtocolError`]s; the message that
//! caused one is ignored and the state is unchanged.
//!
//! Two layers: [`MessageCore`] works on protocol messages, [`ClientCore`]
//! wraps it with the MessagePack codec and the frame size limit and is what
//! drivers use.
//!
//! `no_std` + `alloc`.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod error;
mod frame;
mod machine;

#[cfg(test)]
mod frame_tests;
#[cfg(test)]
mod tests;

pub use frame::{ClientCore, Returned};
pub use machine::{Disconnected, Event, MessageCore, Routes};

pub use error::{ExpectedAnswer, FrameError, NotProvided, ProtocolError, ReceiveError};
