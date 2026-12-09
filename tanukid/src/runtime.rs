//! The task that owns the [`Core`] and performs its effects.
//!
//! Connection tasks forward everything into one input channel; this task
//! handles the inputs one at a time, which gives ordering and gap-free
//! snapshots. Messages go back out through each session's bounded outbox. A
//! full outbox means the client is too slow and ends its session.

use std::{
    collections::{HashMap, VecDeque},
    time::Duration,
};

use tanuki_protocol::{
    CallId, ClientMessage, ClientName, InstanceEntry, InstanceKey, MethodName, Query, RemoteError,
    ServerMessage, SessionId, Timestamp, Value,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
use tracing::{debug, warn};

use crate::core::{Core, Effect, SessionlessCall, Ticket};

/// Capacity of the input channel. Provisional.
pub const INPUT_CAPACITY: usize = 1024;

/// Capacity of each session's outbox; the connection layer creates the
/// channel with this. Provisional.
pub const OUTBOX_CAPACITY: usize = 1024;

#[derive(Debug)]
pub enum Input {
    Connected {
        client: ClientName,
        outbox: mpsc::Sender<ServerMessage>,
        reply: oneshot::Sender<SessionId>,
    },
    Message {
        session: SessionId,
        message: ClientMessage,
    },
    Disconnected {
        session: SessionId,
    },
    /// A provide without a session, e.g. from the HTTP endpoint.
    Push {
        key: InstanceKey,
        client: ClientName,
        properties: Value,
    },
    /// A snapshot without a session, e.g. for the HTTP endpoint.
    Read {
        query: Query,
        reply: oneshot::Sender<Vec<InstanceEntry>>,
    },
    /// A call without a session, e.g. from the HTTP endpoint. A requester
    /// that goes away isn't noticed until the answer is due (a return, the
    /// provider leaving or the timeout); the answer is then dropped.
    Call {
        client: ClientName,
        key: InstanceKey,
        method: MethodName,
        args: Value,
        timeout: Option<Duration>,
        reply: oneshot::Sender<Result<Value, RemoteError>>,
    },
    CallTimedOut {
        call: CallId,
    },
}

/// The core's task has stopped.
#[derive(Debug, thiserror::Error)]
#[error("the server core has stopped")]
pub struct CoreStopped;

/// Sends inputs to the core's task. The task ends when every handle is
/// dropped.
#[derive(Clone, Debug)]
pub struct CoreHandle {
    inputs: mpsc::Sender<Input>,
}

impl CoreHandle {
    /// Starts a session. `None` if the core has stopped.
    pub async fn connect(
        &self,
        client: ClientName,
        outbox: mpsc::Sender<ServerMessage>,
    ) -> Option<SessionId> {
        let (reply, answer) = oneshot::channel();
        self.inputs
            .send(Input::Connected {
                client,
                outbox,
                reply,
            })
            .await
            .ok()?;
        answer.await.ok()
    }

    pub async fn message(
        &self,
        session: SessionId,
        message: ClientMessage,
    ) -> Result<(), CoreStopped> {
        self.inputs
            .send(Input::Message { session, message })
            .await
            .map_err(|_| CoreStopped)
    }

    pub async fn push(
        &self,
        key: InstanceKey,
        client: ClientName,
        properties: Value,
    ) -> Result<(), CoreStopped> {
        self.inputs
            .send(Input::Push {
                key,
                client,
                properties,
            })
            .await
            .map_err(|_| CoreStopped)
    }

    /// The instances matching `query`, as a subscription would start with.
    pub async fn read(&self, query: Query) -> Result<Vec<InstanceEntry>, CoreStopped> {
        let (reply, answer) = oneshot::channel();
        self.inputs
            .send(Input::Read { query, reply })
            .await
            .map_err(|_| CoreStopped)?;
        answer.await.map_err(|_| CoreStopped)
    }

    /// Calls a method without a session; the answer is what a session's
    /// `Reply` would carry.
    pub async fn call(
        &self,
        client: ClientName,
        key: InstanceKey,
        method: MethodName,
        args: Value,
        timeout: Option<Duration>,
    ) -> Result<Result<Value, RemoteError>, CoreStopped> {
        let (reply, answer) = oneshot::channel();
        self.inputs
            .send(Input::Call {
                client,
                key,
                method,
                args,
                timeout,
                reply,
            })
            .await
            .map_err(|_| CoreStopped)?;
        answer.await.map_err(|_| CoreStopped)
    }

    pub async fn disconnected(&self, session: SessionId) -> Result<(), CoreStopped> {
        self.inputs
            .send(Input::Disconnected { session })
            .await
            .map_err(|_| CoreStopped)
    }
}

/// Runs `core` on its own task.
#[must_use]
pub fn spawn(core: Core) -> (CoreHandle, JoinHandle<()>) {
    let (inputs, receiver) = mpsc::channel(INPUT_CAPACITY);
    let runtime = Runtime {
        core,
        outboxes: HashMap::new(),
        answers: HashMap::new(),
        next_ticket: 0,
        timers: inputs.downgrade(),
    };
    let task = tokio::spawn(runtime.run(receiver));
    (CoreHandle { inputs }, task)
}

struct Runtime {
    core: Core,
    outboxes: HashMap<SessionId, mpsc::Sender<ServerMessage>>,
    /// Requesters waiting for the answer to a sessionless call.
    answers: HashMap<Ticket, oneshot::Sender<Result<Value, RemoteError>>>,
    next_ticket: u64,
    /// Weak, so that timers don't keep the run loop alive.
    timers: mpsc::WeakSender<Input>,
}

impl Runtime {
    async fn run(mut self, mut inputs: mpsc::Receiver<Input>) {
        while let Some(input) = inputs.recv().await {
            self.handle(input);
        }
        debug!("all core handles dropped; core task ends");
    }

    fn handle(&mut self, input: Input) {
        let now = Timestamp::now();
        let mut fx = Vec::new();
        match input {
            Input::Connected {
                client,
                outbox,
                reply,
            } => {
                let session = self.core.connect(client, &mut fx);
                // Before the effects, so that the Welcome is delivered.
                self.outboxes.insert(session, outbox);
                self.apply(now, fx);
                if reply.send(session).is_err() {
                    debug!(%session, "connection went away before its session was known");
                    self.end_session(now, session);
                }
            }
            Input::Message { session, message } => {
                self.core.handle(now, session, message, &mut fx);
                self.apply(now, fx);
            }
            Input::Disconnected { session } => self.end_session(now, session),
            Input::Push {
                key,
                client,
                properties,
            } => {
                self.core.push(now, key, client, properties, &mut fx);
                self.apply(now, fx);
            }
            Input::Read { query, reply } => {
                // The requester may have gone away.
                let _ = reply.send(self.core.read(&query));
            }
            Input::Call {
                client,
                key,
                method,
                args,
                timeout,
                reply,
            } => {
                self.next_ticket += 1;
                let ticket = Ticket(self.next_ticket);
                self.answers.insert(ticket, reply);
                let call = SessionlessCall {
                    ticket,
                    client,
                    key,
                    method,
                    args,
                    timeout,
                };
                self.core.call_sessionless(call, &mut fx);
                self.apply(now, fx);
            }
            Input::CallTimedOut { call } => {
                self.core.call_timed_out(call, &mut fx);
                self.apply(now, fx);
            }
        }
    }

    fn end_session(&mut self, now: Timestamp, session: SessionId) {
        self.outboxes.remove(&session);
        let mut fx = Vec::new();
        self.core.disconnect(now, session, &mut fx);
        self.apply(now, fx);
    }

    /// Performs effects. Disconnecting a slow client produces more effects,
    /// which are queued rather than handled recursively.
    fn apply(&mut self, now: Timestamp, fx: Vec<Effect>) {
        let mut queue = VecDeque::from(fx);
        while let Some(effect) = queue.pop_front() {
            match effect {
                Effect::Send { to, message } => {
                    let Some(outbox) = self.outboxes.get(&to) else {
                        debug!(session = %to, "dropping a message for a session without an outbox");
                        continue;
                    };
                    match outbox.try_send(message) {
                        Ok(()) => {}
                        Err(mpsc::error::TrySendError::Full(_)) => {
                            warn!(session = %to, "outbox full; disconnecting the slow client");
                            // Dropping the sender ends the connection's writer.
                            self.outboxes.remove(&to);
                            let mut more = Vec::new();
                            self.core.disconnect(now, to, &mut more);
                            queue.extend(more);
                        }
                        Err(mpsc::error::TrySendError::Closed(_)) => {
                            debug!(session = %to, "outbox closed; session is going away");
                        }
                    }
                }
                Effect::ArmTimeout { call, after } => self.arm_timeout(call, after),
                Effect::Answer { ticket, result } => {
                    let Some(reply) = self.answers.remove(&ticket) else {
                        warn!(?ticket, "answer for an unknown sessionless call dropped");
                        continue;
                    };
                    if reply.send(result).is_err() {
                        debug!(?ticket, "sessionless caller went away; answer dropped");
                    }
                }
            }
        }
    }

    fn arm_timeout(&self, call: CallId, after: Duration) {
        let inputs = self.timers.clone();
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            if let Some(inputs) = inputs.upgrade() {
                // Fails only when the core has stopped.
                let _ = inputs.send(Input::CallTimedOut { call }).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tanuki_protocol::{
        Change, ClientMessage, InstanceKey, Provider, Query, RemoteError, RequestId, ServerMessage,
        SessionId, SubscriptionId, Value,
    };
    use tokio::sync::mpsc;

    use super::{CoreHandle, spawn};
    use crate::core::Core;

    const WAIT: Duration = Duration::from_secs(5);

    struct TestClient {
        session: SessionId,
        inbox: mpsc::Receiver<ServerMessage>,
    }

    impl TestClient {
        async fn connect(handle: &CoreHandle, name: &str, capacity: usize) -> Self {
            let (outbox, mut inbox) = mpsc::channel(capacity);
            let session = handle.connect(name.parse().unwrap(), outbox).await.unwrap();
            assert_eq!(inbox.recv().await, Some(ServerMessage::Welcome { session }));
            Self { session, inbox }
        }

        async fn recv(&mut self) -> ServerMessage {
            tokio::time::timeout(WAIT, self.inbox.recv())
                .await
                .expect("timed out waiting for a message")
                .expect("outbox closed")
        }
    }

    fn lamp() -> InstanceKey {
        InstanceKey {
            entity: "living-room.lamp".parse().unwrap(),
            interface: "tanuki.on_off".parse().unwrap(),
        }
    }

    fn provide(request: u64) -> ClientMessage {
        ClientMessage::Provide {
            request: RequestId(request),
            key: lamp(),
            properties: [("on", Value::from(true))].into_iter().collect(),
        }
    }

    fn subscribe_all(request: u64) -> ClientMessage {
        ClientMessage::Subscribe {
            request: RequestId(request),
            subscription: SubscriptionId(request),
            query: Query::ALL,
        }
    }

    #[tokio::test]
    async fn connecting_delivers_the_welcome_through_the_given_outbox_and_replies_with_the_session()
    {
        let (handle, _task) = spawn(Core::default());
        let (outbox, mut inbox) = mpsc::channel(4);
        let session = handle.connect("a".parse().unwrap(), outbox).await.unwrap();
        assert_eq!(inbox.recv().await, Some(ServerMessage::Welcome { session }));
    }

    #[tokio::test]
    async fn a_client_whose_outbox_is_full_is_disconnected_and_its_instances_go_offline() {
        let (handle, _task) = spawn(Core::default());
        let mut watcher = TestClient::connect(&handle, "watcher", 16).await;
        handle
            .message(watcher.session, subscribe_all(1))
            .await
            .unwrap();
        assert!(matches!(
            watcher.recv().await,
            ServerMessage::Snapshot { .. }
        ));
        assert!(matches!(watcher.recv().await, ServerMessage::Done { .. }));

        // Capacity 1, filled by the Welcome and never drained.
        let (outbox, mut slow_inbox) = mpsc::channel(1);
        let slow = handle
            .connect("slow".parse().unwrap(), outbox)
            .await
            .unwrap();
        handle.message(slow, provide(1)).await.unwrap();

        let ServerMessage::Change {
            change: Change::Instance { instance, .. },
            ..
        } = watcher.recv().await
        else {
            panic!("expected the instance to come online");
        };
        assert!(matches!(instance.provider, Provider::Online { .. }));
        let ServerMessage::Change {
            change: Change::Instance { instance, .. },
            ..
        } = watcher.recv().await
        else {
            panic!("expected the instance to go offline");
        };
        assert!(matches!(instance.provider, Provider::Offline { .. }));

        // The slow client's outbox was dropped: it drains what it had, then ends.
        assert!(slow_inbox.recv().await.is_some());
        assert_eq!(slow_inbox.recv().await, None);
    }

    #[tokio::test]
    async fn a_call_to_a_provider_that_never_returns_times_out() {
        let (handle, _task) = spawn(Core::default());
        let mut provider = TestClient::connect(&handle, "provider", 16).await;
        let mut caller = TestClient::connect(&handle, "caller", 16).await;
        handle.message(provider.session, provide(1)).await.unwrap();
        assert!(matches!(provider.recv().await, ServerMessage::Done { .. }));

        handle
            .message(
                caller.session,
                ClientMessage::Call {
                    request: RequestId(7),
                    key: lamp(),
                    method: "set".parse().unwrap(),
                    args: Value::Null,
                    timeout: Some(Duration::from_millis(50)),
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            provider.recv().await,
            ServerMessage::Invoke { .. }
        ));
        assert_eq!(
            caller.recv().await,
            ServerMessage::Reply {
                request: RequestId(7),
                result: Err(RemoteError::Timeout),
            }
        );
    }

    #[tokio::test]
    async fn the_task_ends_when_all_handles_are_dropped() {
        let (handle, task) = spawn(Core::default());
        let second = handle.clone();
        drop(handle);
        assert!(!task.is_finished());
        drop(second);
        tokio::time::timeout(WAIT, task)
            .await
            .expect("the core task should end")
            .unwrap();
    }
}
