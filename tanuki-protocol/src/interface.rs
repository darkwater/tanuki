//! The traits behind `#[interface]` and the descriptions it generates.
//!
//! An interface is declared with the macro; these traits are what its output
//! implements, so that generic code can work with any interface. The
//! client-side half (`Callable`, proxies) lives in `tanuki-client`.

use alloc::vec::Vec;
use core::{fmt::Debug, future::Future};

use crate::{Data, Field, InterfaceName, MethodName, ProviderError, Type, Value};

/// An interface, as a marker type (`on_off::Interface`).
pub trait Interface: 'static {
    /// Checked by the macro at compile time.
    const NAME: &'static str;
    type Properties: Properties<Interface = Self>;
    /// `!` when the interface has no events.
    type Event: Data + Clone + Debug + PartialEq + Send + Sync + 'static;

    fn describe() -> InterfaceDescription;
}

/// The properties struct of an interface.
pub trait Properties: Data + Clone + Debug + PartialEq + Send + Sync + 'static {
    type Interface: Interface<Properties = Self>;
}

/// Serving an interface's methods with a provider `M`. On the marker because
/// of the orphan rule. No `Send` and no boxing: the async client asks for
/// `dispatch(..): Send` where it spawns, and a single-threaded executor can
/// call this directly.
pub trait Serve<M>: Interface {
    /// Decodes the arguments, calls the method named `method` on `provider`
    /// and encodes its return value.
    fn dispatch(
        provider: &M,
        method: &MethodName,
        args: Value,
    ) -> impl Future<Output = Result<Value, ProviderError>>;
}

/// What an interface looks like: informational for now (the inspector uses
/// it); the server doesn't enforce it.
///
/// Where a `Type` appears, its own `describe()` is `Type::Value`, so describing
/// this struct says "anything" there.
#[derive(Clone, Debug, PartialEq, Eq, Data)]
pub struct InterfaceDescription {
    pub name: InterfaceName,
    pub properties: Type,
    /// `None` for `!`.
    pub event: Option<Type>,
    pub methods: Vec<MethodDescription>,
}

#[derive(Clone, Debug, PartialEq, Eq, Data)]
pub struct MethodDescription {
    pub name: MethodName,
    pub params: Vec<Field>,
    pub returns: Type,
}
