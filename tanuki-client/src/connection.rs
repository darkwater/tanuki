use alloc::{sync::Arc, vec::Vec};
use core::{
    future::{Future, poll_fn},
    pin::{Pin, pin},
    task::{Context, Poll},
};

use async_channel::Receiver;
use futures_util::{
    FutureExt, Sink, SinkExt, Stream, StreamExt, future::BoxFuture, stream::FuturesUnordered,
};
use tanuki_client_core::{ClientCore, Event, ReceiveError};
use tanuki_protocol::{CallId, ProviderError, Value};
use tracing::{debug, info, trace, warn};

use crate::{
    ConnectionError, ProvidedState,
    client::Inner,
    routes::{AsyncRoutes, Request},
    watch::{Incoming, Push},
};

type Running = FuturesUnordered<BoxFuture<'static, (CallId, Result<Value, ProviderError>)>>;

/// Drives one connection: a future to poll or spawn. Its output is why the
/// connection ended; it ends with `Ok(())` only when every clone of the
/// [`Client`](crate::Client) is gone. Dropping it ends the connection too.
pub struct Connection<T: Sink<Vec<u8>>> {
    future: BoxFuture<'static, Result<(), ConnectionError<T::Error>>>,
}

impl<T, E> Connection<T>
where
    T: Stream<Item = Result<Vec<u8>, E>> + Sink<Vec<u8>, Error = E> + Send + Unpin + 'static,
    E: Send + 'static,
{
    pub(crate) fn new(
        transport: T,
        hello: Vec<u8>,
        inner: Arc<Inner>,
        outgoing: Receiver<Vec<u8>>,
    ) -> Self {
        Self {
            future: run(transport, hello, inner, outgoing).boxed(),
        }
    }
}

impl<T: Sink<Vec<u8>>> Future for Connection<T> {
    type Output = Result<(), ConnectionError<T::Error>>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.future.as_mut().poll(cx)
    }
}

/// Tears the connection down even if the future is dropped before it ends.
struct Teardown(Arc<Inner>);

impl Drop for Teardown {
    fn drop(&mut self) {
        self.0.teardown();
    }
}

async fn run<T, E>(
    mut transport: T,
    hello: Vec<u8>,
    inner: Arc<Inner>,
    outgoing: Receiver<Vec<u8>>,
) -> Result<(), ConnectionError<E>>
where
    T: Stream<Item = Result<Vec<u8>, E>> + Sink<Vec<u8>, Error = E> + Unpin,
{
    let _teardown = Teardown(inner.clone());
    let outgoing = pin!(outgoing);
    let result = drive(&mut transport, hello, &inner, outgoing).await;
    // Fails pending requests and drops the running dispatches (`drive`'s
    // locals) before the sink is closed, which may take a while.
    inner.teardown();
    if transport.close().await.is_err() {
        debug!("couldn't close the transport politely");
    }
    result
}

enum Wake<E> {
    Incoming(Option<Result<Vec<u8>, E>>),
    Outgoing(Option<Vec<u8>>),
    Finished(CallId, Result<Value, ProviderError>),
}

async fn drive<T, E>(
    transport: &mut T,
    hello: Vec<u8>,
    inner: &Inner,
    mut outgoing: Pin<&mut Receiver<Vec<u8>>>,
) -> Result<(), ConnectionError<E>>
where
    T: Stream<Item = Result<Vec<u8>, E>> + Sink<Vec<u8>, Error = E> + Unpin,
{
    transport
        .send(hello)
        .await
        .map_err(ConnectionError::Transport)?;
    let mut running = Running::new();
    let mut first = 0;
    loop {
        // Selects over the three sources, all cancel-safe. The source polled
        // first rotates, so a flood on one can't starve the others.
        first = (first + 1) % 3;
        let wake = poll_fn(|cx| {
            for source in (0..3).map(|offset| (first + offset) % 3) {
                let ready = match source {
                    0 => transport.poll_next_unpin(cx).map(Wake::Incoming),
                    1 => outgoing.as_mut().poll_next(cx).map(Wake::Outgoing),
                    _ => match running.poll_next_unpin(cx) {
                        Poll::Ready(Some((call, result))) => {
                            Poll::Ready(Wake::Finished(call, result))
                        }
                        // Empty: nothing to wait for; a push wakes the loop
                        // through the source that caused it.
                        Poll::Ready(None) | Poll::Pending => Poll::Pending,
                    },
                };
                if ready.is_ready() {
                    return ready;
                }
            }
            Poll::Pending
        })
        .await;
        match wake {
            Wake::Incoming(None) => return Err(ConnectionError::Closed),
            Wake::Incoming(Some(Err(error))) => return Err(ConnectionError::Transport(error)),
            Wake::Incoming(Some(Ok(frame))) => {
                if let Some(invoke) = receive(inner, &frame)? {
                    let Invoke {
                        dispatch,
                        call,
                        method,
                        args,
                    } = invoke;
                    // Outside the lock: the implementation may use handles.
                    let served = dispatch.dispatch(method, args);
                    running.push(async move { (call, served.await) }.boxed());
                }
            }
            Wake::Outgoing(None) => {
                info!("every client handle is gone; ending the connection");
                return Ok(());
            }
            Wake::Outgoing(Some(frame)) => send(transport, frame).await?,
            Wake::Finished(call, result) => {
                let Some(returned) =
                    inner.with_core(|core| core.as_mut().map(|core| core.ret(call, result)))
                else {
                    return Err(ConnectionError::Closed);
                };
                if let Some(error) = returned.replaced {
                    warn!(%call, %error, "a call's result couldn't be sent; answered TooLarge instead");
                }
                send(transport, returned.frame).await?;
            }
        }
    }
}

async fn send<T, E>(transport: &mut T, frame: Vec<u8>) -> Result<(), ConnectionError<E>>
where
    T: Sink<Vec<u8>, Error = E> + Unpin,
{
    transport
        .send(frame)
        .await
        .map_err(ConnectionError::Transport)
}

struct Invoke {
    dispatch: Arc<dyn crate::Dispatch>,
    call: CallId,
    method: tanuki_protocol::MethodName,
    args: Value,
}

/// Processes one frame under the core's lock. A call to serve is returned so
/// the caller can start it with the lock released.
fn receive<E>(inner: &Inner, frame: &[u8]) -> Result<Option<Invoke>, ConnectionError<E>> {
    inner.with_core(|core| match core.as_mut() {
        None => Err(ConnectionError::Closed),
        Some(core) => receive_locked(inner, core, frame),
    })
}

fn receive_locked<E>(
    inner: &Inner,
    core: &mut ClientCore<AsyncRoutes>,
    frame: &[u8],
) -> Result<Option<Invoke>, ConnectionError<E>> {
    let mut lagged = None;
    let event = core.receive(frame).map_err(|error| match error {
        ReceiveError::Decode(error) => ConnectionError::Decode(error),
        ReceiveError::Protocol(error) => ConnectionError::Protocol(error),
    })?;
    match event {
        Event::Welcome { session } => info!(%session, "welcomed by the server"),
        Event::Done { route, result } => match route {
            Request::Done(answer) => {
                let _ = answer.send(result);
            }
            Request::Log { key, operation } => match result {
                Ok(()) => trace!(%key, operation, "the server accepted the operation"),
                Err(error) => {
                    warn!(%key, operation, %error, "the server rejected the operation");
                }
            },
            Request::Unsubscribe(id) => match result {
                Ok(()) => trace!(%id, "the server accepted the unsubscribe"),
                Err(error) => warn!(%id, %error, "the server rejected an unsubscribe"),
            },
            Request::Reply(_) => warn!("a Done answered a request waiting for a reply"),
        },
        Event::Reply { route, result } => match route {
            Request::Reply(answer) => {
                let _ = answer.send(result);
            }
            Request::Done(_) | Request::Log { .. } | Request::Unsubscribe(_) => {
                warn!("a Reply answered a request waiting for a Done");
            }
        },
        Event::Invoke {
            provided,
            call,
            method,
            args,
            ..
        } => {
            return Ok(Some(Invoke {
                dispatch: provided.dispatch.clone(),
                call,
                method,
                args,
            }));
        }
        Event::Revoked { provided, key, by } => {
            info!(%key, %by, "the instance was taken over");
            provided.state.set(ProvidedState::Revoked { by });
        }
        Event::Snapshot {
            subscription,
            id,
            instances,
        } => {
            if let Push::Lagged = subscription.push(id, Incoming::Snapshot(instances)) {
                lagged = Some(id);
            }
        }
        Event::Change {
            subscription,
            id,
            change,
        } => {
            if let Push::Lagged = subscription.push(id, Incoming::Change(change)) {
                lagged = Some(id);
            }
        }
    }
    // The event's borrow of the core has ended: end a lagged watch's
    // subscription, still under the lock so the frame keeps its place.
    if let Some(id) = lagged {
        match core.unsubscribe(id, Request::Unsubscribe(id)) {
            Ok(frame) => inner.queue(frame),
            Err(error) => warn!(%id, %error, "couldn't send an unsubscribe request"),
        }
    }
    Ok(None)
}
