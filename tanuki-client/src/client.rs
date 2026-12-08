use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use futures_util::{Sink, Stream};
use tanuki_client_core::{ClientCore, FrameError};
use tanuki_protocol::{ClientName, InstanceKey, MethodName, Value};
use tokio::sync::{mpsc, oneshot, watch};
use tracing::{debug, error, warn};

use crate::{
    CallError, Connection, Dispatch, ProvidedState, RawProvided, RequestError,
    error::SendError,
    routes::{AsyncRoutes, ProvidedRoute, Request},
};

/// State shared by the clones of a [`Client`] and the connection. The core
/// lives here, not in the connection task, so that a reconnect could keep it.
pub(crate) struct Inner {
    /// `None` once disconnected. Never locked across an `.await`.
    core: Mutex<Option<ClientCore<AsyncRoutes>>>,
    closed: watch::Sender<bool>,
    /// Weak, so that the connection still ends once every client is gone.
    outgoing: mpsc::WeakUnboundedSender<Vec<u8>>,
}

impl Inner {
    pub(crate) fn lock(&self) -> MutexGuard<'_, Option<ClientCore<AsyncRoutes>>> {
        self.core.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues a frame from the connection itself. Call it under the lock,
    /// like [`Client::send`], to keep the frames in order.
    pub(crate) fn queue(&self, frame: Vec<u8>) {
        match self.outgoing.upgrade() {
            Some(outgoing) if outgoing.send(frame).is_ok() => {}
            _ => debug!("every client handle is gone; dropping a frame"),
        }
    }

    /// The connection ended: fails everything still pending and wakes
    /// `closed()` waiters. Idempotent.
    pub(crate) fn teardown(&self) {
        let core = self.lock().take();
        if let Some(core) = core {
            let disconnected = core.disconnected();
            debug!(
                requests = disconnected.requests.len(),
                provided = disconnected.provided.len(),
                "connection ended; failing pending requests"
            );
            for provided in &disconnected.provided {
                provided.state.send_replace(ProvidedState::Disconnected);
            }
            // Dropping the routes tells the waiting requests.
            drop(disconnected);
        }
        self.closed.send_replace(true);
    }
}

/// A handle on one connection to the server. Cheap to clone; all clones
/// share the connection.
#[derive(Clone)]
pub struct Client {
    pub(crate) inner: Arc<Inner>,
    /// Frames to the connection. Unbounded, so handle methods can be
    /// synchronous; a stalled socket ends through the server's ping timeout.
    pub(crate) outgoing: mpsc::UnboundedSender<Vec<u8>>,
}

impl Client {
    /// The client and the connection that drives it. Poll or spawn the
    /// connection; the client does nothing without it. The connection ends
    /// with `Ok(())` once every clone of the client is dropped.
    pub fn new<T, E>(name: ClientName, transport: T) -> Result<(Self, Connection<T>), FrameError>
    where
        T: Stream<Item = Result<Vec<u8>, E>> + Sink<Vec<u8>, Error = E> + Send + Unpin + 'static,
        E: Send + 'static,
    {
        let (core, hello) = ClientCore::new(name)?;
        let (outgoing, receiver) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner {
            core: Mutex::new(Some(core)),
            closed: watch::channel(false).0,
            outgoing: outgoing.downgrade(),
        });
        let client = Self {
            inner: inner.clone(),
            outgoing,
        };
        Ok((client, Connection::new(transport, hello, inner, receiver)))
    }

    /// Builds a frame under the lock and queues it. Queueing under the lock
    /// (it never waits) keeps frames in the order the core numbered them.
    pub(crate) fn send(
        &self,
        build: impl FnOnce(&mut ClientCore<AsyncRoutes>) -> Result<Vec<u8>, FrameError>,
    ) -> Result<(), SendError> {
        let mut guard = self.inner.lock();
        let core = guard.as_mut().ok_or(SendError::Disconnected)?;
        let frame = build(core).map_err(SendError::Frame)?;
        if self.outgoing.send(frame).is_err() {
            debug!("the connection is gone; dropping a frame");
            return Err(SendError::Disconnected);
        }
        Ok(())
    }

    /// Calls a method on an instance. `timeout` is enforced by the server.
    pub async fn call_raw(
        &self,
        key: InstanceKey,
        method: MethodName,
        args: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, CallError> {
        let (route, answer) = oneshot::channel();
        self.send(|core| core.call(key, method, args, timeout, Request::Reply(route)))
            .map_err(|error| match error {
                SendError::Disconnected => CallError::Disconnected,
                SendError::Frame(error) => {
                    warn!(%error, "couldn't send a call");
                    CallError::TooLarge
                }
            })?;
        answer
            .await
            .map_err(|_| CallError::Disconnected)?
            .map_err(CallError::Remote)
    }

    /// Provides an instance, serving its calls with `dispatch`. Providing
    /// always takes over from the current provider. Awaits the server's
    /// answer.
    pub async fn provide_raw(
        &self,
        key: InstanceKey,
        properties: Value,
        dispatch: Arc<dyn Dispatch>,
    ) -> Result<RawProvided, RequestError> {
        let (route, answer) = oneshot::channel();
        let state = Arc::new(watch::channel(ProvidedState::Online).0);
        let provided = ProvidedRoute {
            dispatch,
            state: state.clone(),
        };
        self.send(|core| core.provide(key.clone(), properties, Request::Done(route), provided))
            .map_err(|error| match error {
                SendError::Disconnected => RequestError::Disconnected,
                SendError::Frame(error) => {
                    warn!(%key, %error, "couldn't send a provide request");
                    RequestError::TooLarge
                }
            })?;
        match answer.await {
            Ok(Ok(())) => Ok(RawProvided::new(self.clone(), key, state)),
            Ok(Err(rejected)) => {
                error!(%key, error = %rejected, "the server rejected a provide request, which should always take over");
                Err(RequestError::Rejected(rejected))
            }
            Err(_) => Err(RequestError::Disconnected),
        }
    }

    /// Returns once the connection has ended, or at once if it already has.
    pub async fn closed(&self) {
        let mut closed = self.inner.closed.subscribe();
        // The sender lives in `inner`, which this client keeps alive.
        let _ = closed.wait_for(|closed| *closed).await;
    }
}
