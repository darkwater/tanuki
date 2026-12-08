//! The traits behind `#[interface]` and the descriptions it generates.
//!
//! An interface is declared with the macro; these traits are what its output
//! implements, so that generic code can work with any interface. The
//! client-side half (`Callable`, proxies) lives in `tanuki-client`.

use alloc::{vec, vec::Vec};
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

/// Maps each interface of a [`PropertiesSet`] to an item: the client maps
/// them to its handles, an embedded provider can map them to its own.
pub trait PerInterface<I: Interface> {
    type Item;

    /// Called once per interface, in the order of
    /// [`PropertiesSet::interfaces`]; `index` is the position.
    fn item(&mut self, index: usize) -> Self::Item;
}

/// The initial properties of the interfaces provided together on one entity:
/// one `Properties` struct, or a tuple of up to four. `F` maps each interface
/// to an item ([`PerInterface`]); [`Self::Items`] has the same shape (an item
/// for a single struct, a tuple of items for a tuple).
///
/// Here rather than in the client because only the crate that owns
/// `Properties` may rely on no tuple implementing it, which is what lets a
/// single struct and the tuples have impls side by side.
pub trait PropertiesSet<F>: Sized {
    type Items;

    fn interfaces() -> Vec<InterfaceName>;
    /// The properties as values, in the order of [`Self::interfaces`].
    fn values(&self) -> Vec<Value>;
    fn items(family: &mut F) -> Self::Items;
}

impl<P: Properties, F: PerInterface<P::Interface>> PropertiesSet<F> for P {
    type Items = F::Item;

    fn interfaces() -> Vec<InterfaceName> {
        vec![InterfaceName::from_static(P::Interface::NAME)]
    }

    fn values(&self) -> Vec<Value> {
        vec![self.to_value()]
    }

    fn items(family: &mut F) -> Self::Items {
        family.item(0)
    }
}

macro_rules! properties_set {
    ($($p:ident $index:tt),+) => {
        impl<F, $($p: Properties),+> PropertiesSet<F> for ($($p,)+)
        where
            $(F: PerInterface<$p::Interface>,)+
        {
            type Items = ($(<F as PerInterface<$p::Interface>>::Item,)+);

            fn interfaces() -> Vec<InterfaceName> {
                vec![$(InterfaceName::from_static(<$p::Interface as Interface>::NAME)),+]
            }

            fn values(&self) -> Vec<Value> {
                vec![$(self.$index.to_value()),+]
            }

            fn items(family: &mut F) -> Self::Items {
                ($(<F as PerInterface<$p::Interface>>::item(family, $index),)+)
            }
        }
    };
}

properties_set!(P0 0, P1 1);
properties_set!(P0 0, P1 1, P2 2);
properties_set!(P0 0, P1 1, P2 2, P3 3);
