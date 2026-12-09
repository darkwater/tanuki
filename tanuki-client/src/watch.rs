//! Watches: a stream of changes (and, derived from it, of states) over one
//! subscription. One implementation serves both layers: a watch is generic
//! over a [`Decode`] marker, which is [`Raw`] for the untyped layer and the
//! interface marker itself (`on_off::Interface`) for the typed one, so
//! `Watch<on_off::Interface>` and `Update<on_off::Interface>` read as in the
//! spec.

use alloc::{boxed::Box, collections::BTreeMap, sync::Arc, vec::Vec};
use core::{
    fmt,
    marker::PhantomData,
    pin::Pin,
    sync::atomic::{AtomicBool, Ordering},
    task::{Context, Poll, ready},
};

use async_channel::{Receiver, Sender, TryRecvError};
use futures_channel::oneshot;
use futures_util::Stream;
use tanuki_protocol::{
    Change, Data, EntityId, Instance, InstanceEntry, InstanceKey, Interface, InterfaceName, Query,
    Selector, SubscriptionId, Value,
};
use tracing::{debug, error, warn};

use crate::{
    Client, RequestError,
    error::SendError,
    routes::{Request, Subscription},
    sync::Mutex,
};

/// How many updates a watch buffers before it lags. Provisional.
pub const WATCH_CAPACITY: usize = 1024;

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::Raw {}
    impl<I: super::Interface> Sealed for I {}
}

/// How a watch turns protocol values into its own types; stateless, so the
/// implementors are markers. Sealed: they are the untyped [`Raw`] and every
/// [`Interface`] (typed: keyed by entity, properties and events decoded
/// through `Data`).
pub trait Decode: sealed::Sealed + 'static {
    type Key: Ord + Clone + Send + Sync + 'static;
    type Properties: Send + Sync + 'static;
    type Event: Send + 'static;

    fn key(key: &InstanceKey) -> Self::Key;
    /// `None`: the properties are undecodable; the instance counts as absent.
    fn properties(key: &InstanceKey, value: Value) -> Option<Self::Properties>;
    /// `None`: the event is undecodable and dropped.
    fn event(key: &InstanceKey, value: Value) -> Option<Self::Event>;
}

/// The untyped decoding: keys and values as they are on the wire.
pub enum Raw {}

impl Decode for Raw {
    type Key = InstanceKey;
    type Properties = Value;
    type Event = Value;

    fn key(key: &InstanceKey) -> InstanceKey {
        key.clone()
    }

    fn properties(_key: &InstanceKey, value: Value) -> Option<Value> {
        Some(value)
    }

    fn event(_key: &InstanceKey, value: Value) -> Option<Value> {
        Some(value)
    }
}

/// The typed decoding. A value that doesn't decode is logged and dropped.
impl<I: Interface> Decode for I {
    type Key = EntityId;
    type Properties = I::Properties;
    type Event = I::Event;

    fn key(key: &InstanceKey) -> EntityId {
        key.entity.clone()
    }

    fn properties(key: &InstanceKey, value: Value) -> Option<I::Properties> {
        I::Properties::from_value(value)
            .inspect_err(
                |error| warn!(%key, %error, "properties don't decode as the watched interface's"),
            )
            .ok()
    }

    fn event(key: &InstanceKey, value: Value) -> Option<I::Event> {
        I::Event::from_value(value)
            .inspect_err(
                |error| warn!(%key, %error, "an event doesn't decode as the watched interface's"),
            )
            .ok()
    }
}

/// A set of instances. Cloning is O(1): clones share the map until one of
/// them changes, which copies it (the entries, not the instances) if another
/// clone, such as a state a consumer still holds, shares it.
pub struct Instances<P, K = EntityId> {
    map: Arc<BTreeMap<K, Arc<Instance<P>>>>,
}

impl<P, K: Ord + Clone> Instances<P, K> {
    pub(crate) fn new() -> Self {
        Self {
            map: Arc::new(BTreeMap::new()),
        }
    }

    pub(crate) fn insert(
        &mut self,
        key: K,
        instance: Arc<Instance<P>>,
    ) -> Option<Arc<Instance<P>>> {
        Arc::make_mut(&mut self.map).insert(key, instance)
    }

    pub(crate) fn remove(&mut self, key: &K) -> Option<Arc<Instance<P>>> {
        if !self.map.contains_key(key) {
            return None;
        }
        Arc::make_mut(&mut self.map).remove(key)
    }
}

impl<P, K: Ord> Instances<P, K> {
    #[must_use]
    pub fn get(&self, key: &K) -> Option<&Arc<Instance<P>>> {
        self.map.get(key)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&K, &Arc<Instance<P>>)> {
        self.map.iter()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

impl<P, K: Ord + Clone> FromIterator<(K, Arc<Instance<P>>)> for Instances<P, K> {
    fn from_iter<T: IntoIterator<Item = (K, Arc<Instance<P>>)>>(iter: T) -> Self {
        Self {
            map: Arc::new(iter.into_iter().collect()),
        }
    }
}

impl<P, K: Ord + Clone> Clone for Instances<P, K> {
    fn clone(&self) -> Self {
        Self {
            map: self.map.clone(),
        }
    }
}

impl<P, K: Ord + Clone> Default for Instances<P, K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P: fmt::Debug, K: fmt::Debug + Ord> fmt::Debug for Instances<P, K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

/// One step of a watch: `Update<on_off::Interface>` (keyed by entity) or
/// [`RawUpdate`] (keyed by instance).
pub enum Update<D: Decode> {
    /// The matching instances when the watch started.
    Snapshot(Instances<D::Properties, D::Key>),
    /// Added, changed, (re)provided, or gone online or offline. `old` is
    /// `None` if the instance wasn't there (or wasn't decodable).
    Changed {
        key: D::Key,
        old: Option<Arc<Instance<D::Properties>>>,
        new: Arc<Instance<D::Properties>>,
    },
    Removed {
        key: D::Key,
        old: Arc<Instance<D::Properties>>,
    },
    Event {
        key: D::Key,
        event: D::Event,
    },
}

impl<D: Decode> fmt::Debug for Update<D>
where
    D::Key: fmt::Debug,
    D::Properties: fmt::Debug,
    D::Event: fmt::Debug,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Snapshot(instances) => f.debug_tuple("Snapshot").field(instances).finish(),
            Self::Changed { key, old, new } => f
                .debug_struct("Changed")
                .field("key", key)
                .field("old", old)
                .field("new", new)
                .finish(),
            Self::Removed { key, old } => f
                .debug_struct("Removed")
                .field("key", key)
                .field("old", old)
                .finish(),
            Self::Event { key, event } => f
                .debug_struct("Event")
                .field("key", key)
                .field("event", event)
                .finish(),
        }
    }
}

/// Why a watch ended. The last item of a watch, followed by the end of the
/// stream.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum WatchEnded {
    #[error("the watch wasn't consumed fast enough and was dropped")]
    Lagged,
    #[error("the connection to the server was lost")]
    Disconnected,
}

pub type RawWatch = Watch<Raw>;
pub type RawUpdate = Update<Raw>;

/// What the connection queues for a watch.
pub(crate) enum Incoming {
    Snapshot(Vec<InstanceEntry>),
    Change(Change),
}

/// The outcome of [`Subscription::push`].
pub(crate) enum Push {
    Delivered,
    /// The message was dropped, nothing else to do.
    Ignored,
    /// The channel was full: it is closed and the subscription must now be
    /// unsubscribed.
    Lagged,
}

impl Subscription {
    pub(crate) fn new(sender: Sender<Incoming>, lagged: Arc<AtomicBool>) -> Self {
        Self {
            sender: Mutex::new(Some(sender)),
            lagged,
        }
    }

    /// Never waits. The connection calls this under the core's lock.
    pub(crate) fn push(&self, id: SubscriptionId, message: Incoming) -> Push {
        self.sender
            .with(|sender| self.push_locked(sender, id, message))
    }

    fn push_locked(
        &self,
        sender: &mut Option<Sender<Incoming>>,
        id: SubscriptionId,
        message: Incoming,
    ) -> Push {
        let Some(channel) = sender.as_ref() else {
            debug!(%id, "ignoring a message for a subscription that is ending");
            return Push::Ignored;
        };
        // The channel is unbounded (a bounded one allocates its whole capacity up front, too
        // much for embedded targets), so the capacity is enforced here.
        if channel.len() >= WATCH_CAPACITY && !channel.is_closed() {
            warn!(%id, capacity = WATCH_CAPACITY, "a watch isn't consumed fast enough; ending it");
            self.lagged.store(true, Ordering::SeqCst);
            // Closes the channel: the watch drains it, then ends.
            *sender = None;
            return Push::Lagged;
        }
        if channel.try_send(message).is_ok() {
            return Push::Delivered;
        }
        // Unbounded: sending only fails once the watch is dropped.
        debug!(%id, "ignoring a message for a dropped watch");
        *sender = None;
        Push::Ignored
    }
}

/// The current set plus the decoder: applies protocol messages. Pure, so it
/// is tested without a network.
pub(crate) struct Fold<D: Decode> {
    decoder: PhantomData<fn() -> D>,
    instances: Instances<D::Properties, D::Key>,
}

impl<D: Decode> Fold<D> {
    pub(crate) fn new() -> Self {
        Self {
            decoder: PhantomData,
            instances: Instances::new(),
        }
    }

    fn decode(key: &InstanceKey, instance: Instance) -> Option<Arc<Instance<D::Properties>>> {
        let Instance {
            properties,
            updated_at,
            provider,
        } = instance;
        let properties = D::properties(key, properties)?;
        Some(Arc::new(Instance {
            properties,
            updated_at,
            provider,
        }))
    }

    pub(crate) fn apply(&mut self, message: Incoming) -> Option<Update<D>> {
        match message {
            Incoming::Snapshot(entries) => {
                let mut instances = Instances::new();
                for InstanceEntry { key, instance } in entries {
                    match Self::decode(&key, instance) {
                        Some(instance) => {
                            instances.insert(D::key(&key), instance);
                        }
                        None => warn!(%key, "ignoring an instance with undecodable properties"),
                    }
                }
                self.instances = instances;
                Some(Update::Snapshot(self.instances.clone()))
            }
            Incoming::Change(Change::Instance { key, instance }) => {
                let decoded = Self::decode(&key, instance);
                let local = D::key(&key);
                match decoded {
                    Some(new) => {
                        let old = self.instances.insert(local.clone(), new.clone());
                        Some(Update::Changed {
                            key: local,
                            old,
                            new,
                        })
                    }
                    None => {
                        warn!(%key, "an instance changed to undecodable properties; treating it as removed");
                        self.instances
                            .remove(&local)
                            .map(|old| Update::Removed { key: local, old })
                    }
                }
            }
            Incoming::Change(Change::Removed { key }) => {
                let local = D::key(&key);
                self.instances
                    .remove(&local)
                    .map(|old| Update::Removed { key: local, old })
            }
            Incoming::Change(Change::Event { key, event }) => {
                if let Some(event) = D::event(&key, event) {
                    Some(Update::Event {
                        key: D::key(&key),
                        event,
                    })
                } else {
                    warn!(%key, "dropping an undecodable event");
                    None
                }
            }
        }
    }

    /// Like [`Self::apply`] for a consumer that only wants the state:
    /// events aren't even decoded. Returns whether the state changed.
    pub(crate) fn apply_state(&mut self, message: Incoming) -> bool {
        !matches!(message, Incoming::Change(Change::Event { .. })) && self.apply(message).is_some()
    }
}

/// A stream of updates to the instances matching a query. Dropping it
/// unsubscribes. The last item is an error saying why it ended.
pub struct Watch<D: Decode> {
    client: Client,
    id: SubscriptionId,
    lagged: Arc<AtomicBool>,
    receiver: Pin<Box<Receiver<Incoming>>>,
    fold: Fold<D>,
    /// Whether the server may still hold the subscription.
    subscribed: bool,
    ended: bool,
}

// Nothing is pinned.
impl<D: Decode> Unpin for Watch<D> {}

impl<D: Decode> Watch<D> {
    /// The full current set instead of the changes: latest only, so a slow
    /// consumer skips intermediate states. Events don't appear.
    #[must_use]
    pub fn states(self) -> States<D> {
        States {
            watch: self,
            pending_end: None,
        }
    }

    fn end_reason(&self) -> WatchEnded {
        if self.lagged.load(Ordering::SeqCst) {
            WatchEnded::Lagged
        } else {
            WatchEnded::Disconnected
        }
    }
}

impl<D: Decode> Stream for Watch<D> {
    type Item = Result<Update<D>, WatchEnded>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        while !this.ended {
            match ready!(this.receiver.as_mut().poll_next(cx)) {
                Some(message) => {
                    if let Some(update) = this.fold.apply(message) {
                        return Poll::Ready(Some(Ok(update)));
                    }
                }
                None => {
                    this.ended = true;
                    return Poll::Ready(Some(Err(this.end_reason())));
                }
            }
        }
        Poll::Ready(None)
    }
}

impl<D: Decode> Drop for Watch<D> {
    fn drop(&mut self) {
        if !self.subscribed {
            return;
        }
        let id = self.id;
        self.client.inner.with_core(|core| {
            let Some(core) = core.as_mut() else {
                return;
            };
            // Under the lock, like the connection's lag handling: if the
            // connection already unsubscribed this watch, don't do it twice.
            if self.lagged.load(Ordering::SeqCst) {
                return;
            }
            match core.unsubscribe(id, Request::Unsubscribe(id)) {
                Ok(frame) => {
                    if self.client.outgoing.try_send(frame).is_err() {
                        debug!(%id, "the connection is gone; not unsubscribing");
                    }
                }
                Err(error) => warn!(%id, %error, "couldn't send an unsubscribe request"),
            }
        });
    }
}

/// A stream of the full current set of instances matching a query, latest
/// only. See [`Watch::states`].
pub struct States<D: Decode> {
    watch: Watch<D>,
    /// The channel ended while draining: reported after the state built so far.
    pending_end: Option<WatchEnded>,
}

impl<D: Decode> Unpin for States<D> {}

impl<D: Decode> Stream for States<D> {
    type Item = Result<Instances<D::Properties, D::Key>, WatchEnded>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        let watch = &mut this.watch;
        if watch.ended {
            return Poll::Ready(None);
        }
        if let Some(end) = this.pending_end.take() {
            watch.ended = true;
            return Poll::Ready(Some(Err(end)));
        }
        // Applies everything queued and yields only if the state changed, so
        // events and no-op changes don't repeat a state.
        let mut changed = false;
        loop {
            match watch.receiver.try_recv() {
                Ok(message) => {
                    changed |= watch.fold.apply_state(message);
                    continue;
                }
                Err(TryRecvError::Closed) if changed => {
                    this.pending_end = Some(watch.end_reason());
                    break;
                }
                Err(TryRecvError::Closed) => {
                    watch.ended = true;
                    return Poll::Ready(Some(Err(watch.end_reason())));
                }
                Err(TryRecvError::Empty) if changed => break,
                Err(TryRecvError::Empty) => {}
            }
            // Nothing changed yet: wait for the next message.
            match ready!(watch.receiver.as_mut().poll_next(cx)) {
                Some(message) => changed |= watch.fold.apply_state(message),
                None => {
                    watch.ended = true;
                    return Poll::Ready(Some(Err(watch.end_reason())));
                }
            }
        }
        Poll::Ready(Some(Ok(watch.fold.instances.clone())))
    }
}

impl Client {
    /// Watches the instances matching `query`, untyped. The first item is
    /// the snapshot.
    pub async fn watch_raw(&self, query: Query) -> Result<RawWatch, RequestError> {
        self.watch_with(query).await
    }

    /// Watches interface `I` on the entities `entity` selects. The first
    /// item is the snapshot. Instances whose properties don't decode as
    /// `I::Properties` count as absent (and are logged).
    ///
    /// ```ignore
    /// let mut motion = client.watch::<motion::Interface>(Selector::Equals(hallway)).await?;
    /// let mut lamps = client.watch::<on_off::Interface>(Selector::Any).await?.states();
    /// ```
    pub async fn watch<I: Interface>(
        &self,
        entity: Selector<EntityId>,
    ) -> Result<Watch<I>, RequestError> {
        self.watch_with(Query {
            entity,
            interface: Selector::Equals(InterfaceName::from_static(I::NAME)),
        })
        .await
    }

    async fn watch_with<D: Decode>(&self, query: Query) -> Result<Watch<D>, RequestError> {
        let (sender, receiver) = async_channel::unbounded();
        let lagged = Arc::new(AtomicBool::new(false));
        let subscription = Subscription::new(sender, lagged.clone());
        let (route, answer) = oneshot::channel();
        let mut id = None;
        self.send(|core| {
            let (subscription_id, frame) =
                core.subscribe(query, Request::Done(route), subscription)?;
            id = Some(subscription_id);
            Ok(frame)
        })
        .map_err(|error| match error {
            SendError::Disconnected => RequestError::Disconnected,
            SendError::Frame(error) => {
                warn!(%error, "couldn't send a subscribe request");
                RequestError::TooLarge
            }
        })?;
        let Some(id) = id else {
            error!("a subscribe request was queued without an ID");
            return Err(RequestError::Disconnected);
        };
        // Made before waiting, so that giving up on the request unsubscribes.
        let mut watch = Watch {
            client: self.clone(),
            id,
            lagged,
            receiver: Box::pin(receiver),
            fold: Fold::new(),
            subscribed: true,
            ended: false,
        };
        match answer.await {
            Ok(Ok(())) => Ok(watch),
            Ok(Err(rejected)) => {
                error!(%id, error = %rejected, "the server rejected a subscribe request");
                // The core already dropped the subscription.
                watch.subscribed = false;
                Err(RequestError::Rejected(rejected))
            }
            Err(_) => Err(RequestError::Disconnected),
        }
    }
}

#[cfg(test)]
mod tests;
