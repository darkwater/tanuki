use std::sync::Arc;

use futures_util::future::BoxFuture;
use tanuki_client_core::Routes;
use tanuki_protocol::{CallError, InstanceKey, MethodName, OpError, Value};
use tokio::sync::{oneshot, watch};

use crate::ProvidedState;

/// Serves the calls to a provided instance. Calls are served concurrently:
/// the returned futures run side by side on the connection.
pub trait Dispatch: Send + Sync + 'static {
    fn dispatch(
        &self,
        method: MethodName,
        args: Value,
    ) -> BoxFuture<'static, Result<Value, CallError>>;
}

/// Where the answer to a request goes. A dropped sender means the connection
/// ended; the waiting side maps that to `Disconnected`.
pub(crate) enum Request {
    Done(oneshot::Sender<Result<(), OpError>>),
    Reply(oneshot::Sender<Result<Value, CallError>>),
    /// Fire and forget (handle methods): an error answer is logged.
    Log {
        key: InstanceKey,
        operation: &'static str,
    },
}

/// What the connection needs to serve one provided instance.
pub(crate) struct ProvidedRoute {
    pub(crate) dispatch: Arc<dyn Dispatch>,
    pub(crate) state: Arc<watch::Sender<ProvidedState>>,
}

/// Placeholder for the watch step: where a subscription's updates will go.
#[allow(dead_code, reason = "watches are the next step")]
pub(crate) struct Subscription(());

pub(crate) struct AsyncRoutes;

impl Routes for AsyncRoutes {
    type Request = Request;
    type Subscription = Subscription;
    type Provided = ProvidedRoute;
}
