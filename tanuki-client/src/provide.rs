//! The typed provide layer: `Provided<I>` over `RawProvided`, and `provide`
//! over `provide_prepared`, inferring the interfaces from a tuple of initial
//! properties.

use std::{marker::PhantomData, sync::Arc};

use futures_util::{FutureExt, future::BoxFuture};
use tanuki_protocol::{
    Data, EntityId, InstanceKey, Interface, InterfaceName, MethodName, Properties, ProviderError,
    Serve, Value,
};

use crate::{Client, Dispatch, ProvidedState, RawProvided, RequestError, provided::Hold};

/// A provided instance of interface `I`: the typed face of [`RawProvided`],
/// with the same synchronous semantics (see there). Cloneable; clones share
/// the state.
pub struct Provided<I: Interface> {
    raw: RawProvided,
    interface: PhantomData<fn() -> I>,
}

impl<I: Interface> Clone for Provided<I> {
    fn clone(&self) -> Self {
        Self {
            raw: self.raw.clone(),
            interface: PhantomData,
        }
    }
}

impl<I: Interface> Provided<I> {
    fn new(raw: RawProvided) -> Self {
        Self {
            raw,
            interface: PhantomData,
        }
    }

    /// The untyped handle underneath.
    #[must_use]
    pub fn raw(&self) -> &RawProvided {
        &self.raw
    }

    #[must_use]
    pub fn key(&self) -> &InstanceKey {
        self.raw.key()
    }

    #[must_use]
    pub fn state(&self) -> ProvidedState {
        self.raw.state()
    }

    /// Replaces the properties. Needs `Online`.
    pub fn set(&self, properties: I::Properties) {
        self.raw.set(properties.to_value());
    }

    /// Emits an event. Needs `Online`.
    pub fn emit(&self, event: I::Event) {
        self.raw.emit(event.to_value());
    }

    /// Keeps the instance and its properties but marks the provider offline.
    /// Needs `Online`.
    pub fn set_offline(&self) {
        self.raw.set_offline();
    }

    /// Brings the instance back, with new properties and the same dispatch.
    /// Needs `Online` or `Offline`. (Not inside the closure of `provide`: the
    /// instance isn't provided yet.)
    pub fn set_online(&self, properties: I::Properties) {
        self.raw.set_online(properties.to_value());
    }

    /// Removes the instance. Needs `Online` or `Offline`.
    pub fn remove(&self) {
        self.raw.remove();
    }

    /// Resolves when another client takes this instance over; stays pending
    /// otherwise.
    pub async fn revoked(&self) -> tanuki_protocol::ClientName {
        self.raw.revoked().await
    }
}

/// Serves interface `I` with the provider `M`.
struct Served<I, M> {
    provider: Arc<M>,
    interface: PhantomData<fn() -> I>,
}

impl<I, M> Dispatch for Served<I, M>
where
    I: Serve<M, dispatch(..): Send>,
    M: Send + Sync + 'static,
{
    fn dispatch(
        &self,
        method: MethodName,
        args: Value,
    ) -> BoxFuture<'static, Result<Value, ProviderError>> {
        let provider = self.provider.clone();
        async move { I::dispatch(&provider, &method, args).await }.boxed()
    }
}

/// The initial properties of the interfaces one [`Client::provide`] call
/// provides: a tuple of `Properties` structs, one per interface (a 1-tuple
/// `(p,)` for one). Implemented for tuples of up to four; the provider `M`
/// must serve each interface.
pub trait PropertiesSet<M>: Sized {
    /// The matching tuple of handles, which the closure receives.
    type Handles;

    #[doc(hidden)]
    fn interfaces() -> Vec<InterfaceName>;
    #[doc(hidden)]
    fn values(&self) -> Vec<Value>;
    /// `raws` are in the order of `interfaces()`.
    #[doc(hidden)]
    fn handles(raws: &[RawProvided]) -> Self::Handles;
    #[doc(hidden)]
    fn dispatches(provider: &Arc<M>) -> Vec<Arc<dyn Dispatch>>;
}

macro_rules! properties_set {
    ($($p:ident $index:tt),+) => {
        impl<M, $($p: Properties),+> PropertiesSet<M> for ($($p,)+)
        where
            M: Send + Sync + 'static,
            $($p::Interface: Serve<M, dispatch(..): Send>,)+
        {
            type Handles = ($(Provided<$p::Interface>,)+);

            fn interfaces() -> Vec<InterfaceName> {
                vec![$(InterfaceName::from_static(<$p::Interface as Interface>::NAME)),+]
            }

            fn values(&self) -> Vec<Value> {
                vec![$(self.$index.to_value()),+]
            }

            fn handles(raws: &[RawProvided]) -> Self::Handles {
                ($(Provided::new(raws[$index].clone()),)+)
            }

            fn dispatches(provider: &Arc<M>) -> Vec<Arc<dyn Dispatch>> {
                vec![$(Arc::new(Served::<$p::Interface, M> {
                    provider: provider.clone(),
                    interface: PhantomData,
                }) as Arc<dyn Dispatch>),+]
            }
        }
    };
}

properties_set!(P0 0);
properties_set!(P0 0, P1 1);
properties_set!(P0 0, P1 1, P2 2);
properties_set!(P0 0, P1 1, P2 2, P3 3);

impl Client {
    /// Provides interfaces on `entity`, all served by one implementation.
    ///
    /// The interfaces are those of the initial properties (a tuple); `build`
    /// gets the matching tuple of handles and returns the implementation,
    /// which is shared with the dispatch routes and returned. `build` runs
    /// before anything is sent, so a call arriving right after the server's
    /// answer always finds the implementation; handle methods it calls are
    /// sent right behind the `Provide` requests. If providing fails (the
    /// connection, or a properties value over the frame limit, which is
    /// checked for all of them before anything is sent) the implementation is
    /// dropped. If one interface fails after the others succeeded, those are
    /// removed again.
    ///
    /// ```ignore
    /// let lamp: Arc<HueLamp> = client
    ///     .provide(&lamp_id,
    ///              (on_off::Properties { on }, light::Properties { brightness, color }),
    ///              |(on_off, light)| HueLamp { hue, id, on_off, light })
    ///     .await?;
    /// ```
    pub async fn provide<M, P, F>(
        &self,
        entity: &EntityId,
        properties: P,
        build: F,
    ) -> Result<Arc<M>, RequestError>
    where
        P: PropertiesSet<M>,
        F: FnOnce(P::Handles) -> M,
        M: Send + Sync + 'static,
    {
        let interfaces = P::interfaces();
        for (index, interface) in interfaces.iter().enumerate() {
            if interfaces[..index].contains(interface) {
                return Err(RequestError::DuplicateInterface(interface.clone()));
            }
        }
        let hold = Hold::holding();
        let raws: Vec<RawProvided> = interfaces
            .into_iter()
            .map(|interface| {
                let key = InstanceKey {
                    entity: entity.clone(),
                    interface,
                };
                RawProvided::new(self.clone(), key, hold.clone())
            })
            .collect();
        let provider = Arc::new(build(P::handles(&raws)));
        let items = raws
            .into_iter()
            .zip(properties.values())
            .zip(P::dispatches(&provider))
            .map(|((raw, value), dispatch)| (raw, value, dispatch))
            .collect();
        self.provide_prepared(items, &hold).await?;
        Ok(provider)
    }
}
