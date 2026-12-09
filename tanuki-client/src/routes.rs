use alloc::sync::Arc;
use core::sync::atomic::AtomicBool;

use futures_channel::oneshot;
use futures_util::future::BoxFuture;
use tanuki_client_core::Routes;
use tanuki_protocol::{
    InstanceKey, MethodName, OpError, ProviderError, RemoteError, SubscriptionId, Value,
};

use crate::{
    ProvidedState,
    sync::{Latest, Mutex},
    watch::Incoming,
};

/// Serves the calls to a provided instance. Calls are served concurrently:
/// the returned futures run side by side on the connection.
pub trait Dispatch: Send + Sync + 'static {
    fn dispatch(
        &self,
        method: MethodName,
        args: Value,
    ) -> BoxFuture<'static, Result<Value, ProviderError>>;
}

/// Where the answer to a request goes. A dropped sender means the connection
/// ended; the waiting side maps that to `Disconnected`.
pub(crate) enum Request {
    Done(oneshot::Sender<Result<(), OpError>>),
    Reply(oneshot::Sender<Result<Value, RemoteError>>),
    /// Fire and forget (handle methods): an error answer is logged.
    Log {
        key: InstanceKey,
        operation: &'static str,
    },
    /// Fire and forget: the unsubscribe of a dropped or lagged watch.
    Unsubscribe(SubscriptionId),
}

/// What the connection needs to serve one provided instance.
pub(crate) struct ProvidedRoute {
    pub(crate) dispatch: Arc<dyn Dispatch>,
    pub(crate) state: Arc<Latest<ProvidedState>>,
}

/// Where a subscription's updates go. `Event` hands out `&Subscription`, so
/// closing the channel on lag needs interior mutability.
pub(crate) struct Subscription {
    /// `None` once the watch lagged: the channel is closed.
    pub(crate) sender: Mutex<Option<async_channel::Sender<Incoming>>>,
    /// Shared with the watch, which reports it when the channel closes.
    pub(crate) lagged: Arc<AtomicBool>,
}

pub(crate) struct AsyncRoutes;

impl Routes for AsyncRoutes {
    type Request = Request;
    type Subscription = Subscription;
    type Provided = ProvidedRoute;
}
