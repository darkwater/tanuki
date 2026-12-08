//! Tanuki's wire protocol: names, values, interface instances, queries and
//! messages, plus the MessagePack codec.
//!
//! `no_std` + `alloc` without the default `std` feature, for embedded clients.
//! The codec needs `std` for now (`rmp-serde`), so the `no_std` build has none.
#![no_std]

extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

#[cfg(feature = "std")]
mod codec;
mod error;
mod ids;
mod instance;
mod message;
mod names;
mod payload;
mod query;
mod value;

#[cfg(feature = "std")]
pub use codec::*;
pub use error::*;
pub use ids::*;
pub use instance::*;
pub use jiff::Timestamp;
pub use message::*;
pub use names::*;
pub use payload::{PayloadError, from_value, to_value};
pub use query::*;
pub use value::*;
