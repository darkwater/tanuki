//! [`Data`]: the mapping between Rust types and [`Value`], and the
//! description of a type's shape.
//!
//! Types get it with `#[derive(Data)]`, or through the built-in impls in
//! `impls.rs`. Not implemented: `u64`, `usize`, `isize` (don't fit `i64` or
//! depend on the platform), `i128`, `u128`, `char` and tuples; wrap them in a
//! newtype with a manual impl.

mod error;
mod impls;
mod types;

use crate::Value;
pub use error::*;
pub use impls::MapKey;
pub use types::*;

pub trait Data: Sized {
    fn to_value(&self) -> Value;

    /// Errors carry the path to the failing part of `value`.
    fn from_value(value: Value) -> Result<Self, DataError>;

    /// The shape of the type, written out inline. Recursive types are
    /// unsupported: this would not terminate.
    fn describe() -> Type;

    /// What a missing struct field decodes to; `None` means a missing field
    /// is an error. Only `Option<T>` overrides it (to `Some(None)`).
    #[doc(hidden)]
    #[must_use]
    fn missing() -> Option<Self> {
        None
    }
}
