use alloc::{collections::BTreeMap, vec::Vec};
use core::time::Duration;

use tanuki_protocol::{
    CallId, Change, ClientMessage, ClientName, Handshake, InstanceEntry, InstanceKey, MethodName,
    OpError, ProviderError, Query, RemoteError, RequestId, ServerMessage, SessionId,
    SubscriptionId, Value,
};

use crate::{ExpectedAnswer, NotProvided, ProtocolError};

/// The route types the layer above chooses.
pub trait Routes {
    /// Handed in with a request, returned with its answer.
    type Request;
    /// Where a subscription's snapshot and changes go.
    type Subscription;
    /// What serves calls to a provided instance.
    type Provided;
}

/// A pending request, by the kind of answer it expects.
enum Pending<R: Routes> {
    /// Answered by `Done`.
    Op(Op<R>),
    /// Answered by `Reply`.
    Call(R::Request),
}

/// A registry operation, with what its `Done` must still do.
enum Op<R: Routes> {
    Plain(R::Request),
    Provide {
        route: R::Request,
        key: InstanceKey,
        provided: R::Provided,
    },
    Remove {
        route: R::Request,
        key: InstanceKey,
    },
    Subscribe {
        route: R::Request,
        subscription: SubscriptionId,
    },
    Unsubscribe {
        route: R::Request,
        subscription: SubscriptionId,
    },
}

impl<R: Routes> Pending<R> {
    fn expected(&self) -> ExpectedAnswer {
        match self {
            Self::Op(_) => ExpectedAnswer::Done,
            Self::Call(_) => ExpectedAnswer::Reply,
        }
    }
}

/// The message level of the sans-io core: protocol messages in and out, no
/// codec. [`ClientCore`](crate::ClientCore) wraps it with frames.
pub struct MessageCore<R: Routes> {
    session: Option<SessionId>,
    next_id: u64,
    pending: BTreeMap<RequestId, Pending<R>>,
    provided: BTreeMap<InstanceKey, R::Provided>,
    subscriptions: BTreeMap<SubscriptionId, R::Subscription>,
}

pub enum Event<'a, R: Routes> {
    Welcome {
        session: SessionId,
    },
    Done {
        route: R::Request,
        result: Result<(), OpError>,
    },
    Reply {
        route: R::Request,
        result: Result<Value, RemoteError>,
    },
    Invoke {
        provided: &'a R::Provided,
        call: CallId,
        key: InstanceKey,
        method: MethodName,
        args: Value,
    },
    Revoked {
        provided: R::Provided,
        key: InstanceKey,
        by: ClientName,
    },
    Snapshot {
        subscription: &'a R::Subscription,
        id: SubscriptionId,
        instances: Vec<InstanceEntry>,
    },
    Change {
        subscription: &'a R::Subscription,
        id: SubscriptionId,
        change: Change,
    },
}

/// Everything the core still held when the connection ended.
pub struct Disconnected<R: Routes> {
    /// Pending requests, to be failed with the client's `CallError::Disconnected`.
    pub requests: Vec<R::Request>,
    pub subscriptions: Vec<R::Subscription>,
    /// Provided instances, including ones whose `provide` was still pending.
    pub provided: Vec<R::Provided>,
}

impl<R: Routes> MessageCore<R> {
    #[must_use]
    pub fn new(client: ClientName) -> (Self, Handshake) {
        let core = Self {
            session: None,
            next_id: 1,
            pending: BTreeMap::new(),
            provided: BTreeMap::new(),
            subscriptions: BTreeMap::new(),
        };
        (core, Handshake::Hello { client })
    }

    /// `Some` once the server has welcomed this client.
    #[must_use]
    pub fn session(&self) -> Option<SessionId> {
        self.session
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn request(&mut self, pending: Pending<R>) -> RequestId {
        let id = RequestId(self.next_id());
        self.pending.insert(id, pending);
        id
    }

    pub fn provide(
        &mut self,
        key: InstanceKey,
        properties: Value,
        route: R::Request,
        provided: R::Provided,
    ) -> ClientMessage {
        let request = self.request(Pending::Op(Op::Provide {
            route,
            key: key.clone(),
            provided,
        }));
        ClientMessage::Provide {
            request,
            key,
            properties,
        }
    }

    /// Brings a provided instance back online: sends `Provide` for an instance
    /// already in the provided table and keeps the table entry, so its dispatch
    /// route stays. The `Done` is a plain answer; the table doesn't change
    /// either way. Registers nothing and drops the route if the instance isn't
    /// in the table.
    pub fn set_online(
        &mut self,
        key: InstanceKey,
        properties: Value,
        route: R::Request,
    ) -> Result<ClientMessage, NotProvided> {
        if !self.provided.contains_key(&key) {
            return Err(NotProvided(key));
        }
        let request = self.request(Pending::Op(Op::Plain(route)));
        Ok(ClientMessage::Provide {
            request,
            key,
            properties,
        })
    }

    /// Forgets a request just made by one of the request methods because its
    /// message couldn't be sent: removes the pending entry (dropping its
    /// routes) and, for a subscribe, the subscription entry. The ID counter
    /// stays advanced.
    pub(crate) fn rollback(&mut self, request: RequestId) {
        if let Some(Pending::Op(Op::Subscribe { subscription, .. })) = self.pending.remove(&request)
        {
            self.subscriptions.remove(&subscription);
        }
    }

    pub fn update(
        &mut self,
        key: InstanceKey,
        properties: Value,
        route: R::Request,
    ) -> ClientMessage {
        let request = self.request(Pending::Op(Op::Plain(route)));
        ClientMessage::Update {
            request,
            key,
            properties,
        }
    }

    pub fn emit(&mut self, key: InstanceKey, event: Value, route: R::Request) -> ClientMessage {
        let request = self.request(Pending::Op(Op::Plain(route)));
        ClientMessage::Emit {
            request,
            key,
            event,
        }
    }

    pub fn set_offline(&mut self, key: InstanceKey, route: R::Request) -> ClientMessage {
        let request = self.request(Pending::Op(Op::Plain(route)));
        ClientMessage::SetOffline { request, key }
    }

    pub fn remove(&mut self, key: InstanceKey, route: R::Request) -> ClientMessage {
        let request = self.request(Pending::Op(Op::Remove {
            route,
            key: key.clone(),
        }));
        ClientMessage::Remove { request, key }
    }

    pub fn call(
        &mut self,
        key: InstanceKey,
        method: MethodName,
        args: Value,
        timeout: Option<Duration>,
        route: R::Request,
    ) -> ClientMessage {
        let request = self.request(Pending::Call(route));
        ClientMessage::Call {
            request,
            key,
            method,
            args,
            timeout,
        }
    }

    /// Returns the new subscription's ID, needed for [`Self::unsubscribe`],
    /// with the message to send.
    pub fn subscribe(
        &mut self,
        query: Query,
        route: R::Request,
        subscription: R::Subscription,
    ) -> (SubscriptionId, ClientMessage) {
        let id = SubscriptionId(self.next_id());
        self.subscriptions.insert(id, subscription);
        let request = self.request(Pending::Op(Op::Subscribe {
            route,
            subscription: id,
        }));
        (
            id,
            ClientMessage::Subscribe {
                request,
                subscription: id,
                query,
            },
        )
    }

    /// The subscription stays routed until the answering `Done`.
    pub fn unsubscribe(
        &mut self,
        subscription: SubscriptionId,
        route: R::Request,
    ) -> ClientMessage {
        let request = self.request(Pending::Op(Op::Unsubscribe {
            route,
            subscription,
        }));
        ClientMessage::Unsubscribe {
            request,
            subscription,
        }
    }

    /// A provider's answer to an `Invoke`. Invoked calls aren't tracked.
    #[must_use]
    pub fn ret(&mut self, call: CallId, result: Result<Value, ProviderError>) -> ClientMessage {
        ClientMessage::Return { call, result }
    }

    /// Processes a server message. On error the message is ignored and the
    /// state is unchanged.
    pub fn receive(&mut self, message: ServerMessage) -> Result<Event<'_, R>, ProtocolError> {
        match (&message, self.session) {
            (ServerMessage::Welcome { .. }, Some(_)) => return Err(ProtocolError::SecondWelcome),
            (ServerMessage::Welcome { .. }, None) => {}
            (_, None) => return Err(ProtocolError::NotWelcomed),
            _ => {}
        }

        match message {
            ServerMessage::Welcome { session } => {
                self.session = Some(session);
                Ok(Event::Welcome { session })
            }
            ServerMessage::Done { request, result } => {
                let route = match self.take_op(request)? {
                    Op::Plain(route) => route,
                    Op::Provide {
                        route,
                        key,
                        provided,
                    } => {
                        if result.is_ok() {
                            self.provided.insert(key, provided);
                        }
                        route
                    }
                    Op::Remove { route, key } => {
                        if result.is_ok() {
                            self.provided.remove(&key);
                        }
                        route
                    }
                    Op::Subscribe {
                        route,
                        subscription,
                    } => {
                        if result.is_err() {
                            self.subscriptions.remove(&subscription);
                        }
                        route
                    }
                    Op::Unsubscribe {
                        route,
                        subscription,
                    } => {
                        self.subscriptions.remove(&subscription);
                        route
                    }
                };
                Ok(Event::Done { route, result })
            }
            ServerMessage::Reply { request, result } => {
                let route = self.take_call(request)?;
                Ok(Event::Reply { route, result })
            }
            ServerMessage::Invoke {
                call,
                key,
                method,
                args,
            } => {
                let provided = self
                    .provided
                    .get(&key)
                    .ok_or_else(|| ProtocolError::UnknownInstance(key.clone()))?;
                Ok(Event::Invoke {
                    provided,
                    call,
                    key,
                    method,
                    args,
                })
            }
            ServerMessage::Revoked { key, by } => {
                let provided = self
                    .provided
                    .remove(&key)
                    .ok_or_else(|| ProtocolError::UnknownInstance(key.clone()))?;
                Ok(Event::Revoked { provided, key, by })
            }
            ServerMessage::Snapshot {
                subscription: id,
                instances,
            } => {
                let subscription = self
                    .subscriptions
                    .get(&id)
                    .ok_or(ProtocolError::UnknownSubscription(id))?;
                Ok(Event::Snapshot {
                    subscription,
                    id,
                    instances,
                })
            }
            ServerMessage::Change {
                subscription: id,
                change,
            } => {
                let subscription = self
                    .subscriptions
                    .get(&id)
                    .ok_or(ProtocolError::UnknownSubscription(id))?;
                Ok(Event::Change {
                    subscription,
                    id,
                    change,
                })
            }
        }
    }

    /// Removes a pending request answered by `Done`.
    fn take_op(&mut self, request: RequestId) -> Result<Op<R>, ProtocolError> {
        match self.take_pending(request)? {
            Pending::Op(op) => Ok(op),
            call => Err(self.put_back(request, call)),
        }
    }

    /// Removes a pending request answered by `Reply`.
    fn take_call(&mut self, request: RequestId) -> Result<R::Request, ProtocolError> {
        match self.take_pending(request)? {
            Pending::Call(route) => Ok(route),
            op => Err(self.put_back(request, op)),
        }
    }

    fn take_pending(&mut self, request: RequestId) -> Result<Pending<R>, ProtocolError> {
        self.pending
            .remove(&request)
            .ok_or(ProtocolError::UnknownRequest(request))
    }

    /// Restores a request that got the wrong kind of answer, so the state is
    /// unchanged.
    fn put_back(&mut self, request: RequestId, pending: Pending<R>) -> ProtocolError {
        let expected = pending.expected();
        self.pending.insert(request, pending);
        ProtocolError::UnexpectedAnswer { request, expected }
    }

    /// The connection ended: hands back everything still held.
    #[must_use]
    pub fn disconnected(self) -> Disconnected<R> {
        let mut requests = Vec::new();
        let mut provided: Vec<R::Provided> = self.provided.into_values().collect();
        for pending in self.pending.into_values() {
            match pending {
                Pending::Call(route)
                | Pending::Op(
                    Op::Plain(route)
                    | Op::Remove { route, .. }
                    | Op::Subscribe { route, .. }
                    | Op::Unsubscribe { route, .. },
                ) => requests.push(route),
                Pending::Op(Op::Provide {
                    route,
                    provided: pending_provided,
                    ..
                }) => {
                    requests.push(route);
                    provided.push(pending_provided);
                }
            }
        }
        Disconnected {
            requests,
            subscriptions: self.subscriptions.into_values().collect(),
            provided,
        }
    }
}
