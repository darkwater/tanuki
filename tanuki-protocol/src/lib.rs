//! Tanuki's wire protocol: names, values, interface instances, queries and
//! messages, plus JSON and MessagePack codecs.
//!
//! `no_std` + `alloc` without the default `std` feature, for embedded clients.
//! MessagePack needs `std` for now.
#![no_std]

extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

mod codec;
mod error;
mod ids;
mod instance;
mod message;
mod names;
mod payload;
mod query;
mod value;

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
