//! The typed provide layer: `Provided<I>` over `RawProvided`, and `provide`
//! over `provide_prepared`, inferring the interfaces from a tuple of initial
//! properties.

use alloc::{sync::Arc, vec::Vec};
use core::marker::PhantomData;

use futures_util::{FutureExt, future::BoxFuture};
use tanuki_protocol::{
    Data, EntityId, InstanceKey, Interface, MethodName, PerInterface, PropertiesSet, ProviderError,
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

/// The [`PerInterface`] family of [`Client::provide`]: maps each interface
/// to its [`Provided`] handle and remembers how to serve it with `M`. Only
/// named in `provide`'s bounds; not constructed outside this crate.
pub struct Handles<M> {
    raws: Vec<RawProvided>,
    /// One per interface, in order; called once the implementation exists.
    served: Vec<ServeWith<M>>,
}

/// Builds the dispatch route of one interface from the implementation.
type ServeWith<M> = fn(&Arc<M>) -> Arc<dyn Dispatch>;

impl<I, M> PerInterface<I> for Handles<M>
where
    I: Serve<M, dispatch(..): Send>,
    M: Send + Sync + 'static,
{
    type Item = Provided<I>;

    fn item(&mut self, index: usize) -> Provided<I> {
        self.served.push(served::<I, M>);
        Provided::new(self.raws[index].clone())
    }
}

fn served<I, M>(provider: &Arc<M>) -> Arc<dyn Dispatch>
where
    I: Serve<M, dispatch(..): Send>,
    M: Send + Sync + 'static,
{
    Arc::new(Served::<I, M> {
        provider: provider.clone(),
        interface: PhantomData,
    })
}

impl Client {
    /// Provides interfaces on `entity`, all served by one implementation.
    ///
    /// The interfaces are those of the initial properties (one `Properties`
    /// struct, or a tuple of up to four); `build`
    /// gets the matching handle (or tuple of handles) and returns the implementation,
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
        P: PropertiesSet<Handles<M>>,
        F: FnOnce(P::Items) -> M,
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
        let mut handles = Handles {
            raws,
            served: Vec::new(),
        };
        let provider = Arc::new(build(P::items(&mut handles)));
        let items = handles
            .raws
            .into_iter()
            .zip(properties.values())
            .zip(handles.served)
            .map(|((raw, value), served)| (raw, value, served(&provider)))
            .collect();
        self.provide_prepared(items, &hold).await?;
        Ok(provider)
    }
}
