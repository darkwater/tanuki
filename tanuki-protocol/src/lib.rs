//! Tanuki's wire protocol: names, values, interface instances, queries and
//! messages, plus the MessagePack codec.
//!
//! `no_std` + `alloc` without the default `std` feature, for embedded clients;
//! the codec is part of that build.
#![no_std]
// `Vec<u8>` encodes as bytes while other `Vec<T>` are lists; see docs/toolchain.md.
#![feature(min_specialization)]
// `!` is stable since Rust 1.100, but the esp (Xtensa) toolchain in use is older; see
// docs/toolchain.md.
#![feature(never_type)]
#![allow(
    stable_features,
    reason = "never_type is stable on the pinned nightly but not on the esp toolchain"
)]

extern crate alloc;
// The derive refers to this crate as `::tanuki`, like the facade crate re-exporting it.
extern crate self as tanuki;
#[cfg(feature = "std")]
extern crate std;

#[doc(hidden)]
pub mod __private;
mod codec;
mod data;
mod error;
mod ids;
mod instance;
mod interface;
mod message;
mod names;
mod query;
mod value;

pub use codec::*;
pub use data::*;
pub use error::*;
pub use ids::*;
pub use instance::*;
pub use interface::*;
pub use jiff::{SignedDuration, Timestamp};
pub use message::*;
pub use names::*;
pub use query::*;
pub use tanuki_macros::Data;
pub use value::*;
