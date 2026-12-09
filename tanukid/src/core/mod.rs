//! The server's state and rules, without async, sockets or clocks.
//!
//! [`Core`] takes the current time as an argument and returns [`Effect`]s
//! instead of performing them. One task owns it (see `runtime`).

use std::{collections::HashMap, time::Duration};

use tanuki_protocol::{
    CallId, Change, ClientMessage, ClientName, Instance, InstanceEntry, InstanceKey, MethodName,
    OpError, Provider, Query, RemoteError, RequestId, ServerMessage, SessionId, Timestamp, Value,
};
use tracing::{debug, warn};

use self::{
    calls::{Caller, Calls},
    registry::Registry,
    subscriptions::Subscriptions,
};

mod calls;
mod registry;
mod subscriptions;

#[cfg(test)]
mod tests;

/// Applies when a call doesn't give its own timeout. Provisional.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// What the owner of the [`Core`] should do.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Send {
        to: SessionId,
        message: ServerMessage,
    },
    /// Call [`Core::call_timed_out`] after this long.
    ArmTimeout { call: CallId, after: Duration },
    /// The answer to a [sessionless call](Core::call_sessionless).
    Answer {
        ticket: Ticket,
        result: Result<Value, RemoteError>,
    },
}

/// Matches a sessionless call to its answer. Chosen by the owner of the
/// [`Core`]; unique among its sessionless calls that haven't been answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ticket(pub u64);

/// A call without a session, e.g. over HTTP.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionlessCall {
    pub ticket: Ticket,
    pub client: ClientName,
    pub key: InstanceKey,
    pub method: MethodName,
    pub args: Value,
    pub timeout: Option<Duration>,
}

#[derive(Debug)]
pub struct Core {
    sessions: HashMap<SessionId, ClientName>,
    registry: Registry,
    calls: Calls,
    subscriptions: Subscriptions,
    next_session: u64,
    default_call_timeout: Duration,
}

impl Default for Core {
    fn default() -> Self {
        Self::new(DEFAULT_CALL_TIMEOUT)
    }
}

fn send(fx: &mut Vec<Effect>, to: SessionId, message: ServerMessage) {
    fx.push(Effect::Send { to, message });
}

impl Core {
    #[must_use]
    pub fn new(default_call_timeout: Duration) -> Self {
        Self {
            sessions: HashMap::new(),
            registry: Registry::default(),
            calls: Calls::default(),
            subscriptions: Subscriptions::default(),
            next_session: 0,
            default_call_timeout,
        }
    }

    /// Starts a session and greets it with `Welcome`.
    pub fn connect(&mut self, client: ClientName, fx: &mut Vec<Effect>) -> SessionId {
        self.next_session += 1;
        let session = SessionId(self.next_session);
        debug!(%session, %client, "session connected");
        self.sessions.insert(session, client);
        send(fx, session, ServerMessage::Welcome { session });
        session
    }

    pub fn handle(
        &mut self,
        now: Timestamp,
        session: SessionId,
        message: ClientMessage,
        fx: &mut Vec<Effect>,
    ) {
        let Some(client) = self.sessions.get(&session).cloned() else {
            warn!(%session, "message from an unknown session ignored");
            return;
        };
        match message {
            ClientMessage::Provide {
                request,
                key,
                properties,
            } => {
                let provider = Provider::Online {
                    client: client.clone(),
                    session,
                };
                self.provide(now, fx, key, provider, properties);
                done(fx, session, request, Ok(()));
            }
            ClientMessage::Update {
                request,
                key,
                properties,
            } => {
                let result = self.registry.update(now, session, &key, properties);
                self.finish_instance_change(fx, session, request, key, result);
            }
            ClientMessage::Emit {
                request,
                key,
                event,
            } => {
                let result = self.registry.check_provider(session, &key);
                if result.is_ok() {
                    self.notify(fx, Change::Event { key, event });
                }
                done(fx, session, request, result);
            }
            ClientMessage::SetOffline { request, key } => {
                let result = self.registry.set_offline(now, session, &key);
                self.finish_instance_change(fx, session, request, key, result);
            }
            ClientMessage::Remove { request, key } => {
                let result = self.registry.remove(session, &key);
                if result.is_ok() {
                    self.notify(fx, Change::Removed { key });
                }
                done(fx, session, request, result);
            }
            ClientMessage::Call {
                request,
                key,
                method,
                args,
                timeout,
            } => {
                let caller = Caller::Session { session, request };
                self.call(fx, caller, key, method, args, timeout);
            }
            ClientMessage::Return { call, result } => {
                if let Some(pending) = self.calls.finish(call, session) {
                    answer(fx, pending.caller, result.map_err(RemoteError::from));
                }
            }
            ClientMessage::Subscribe {
                request,
                subscription,
                query,
            } => {
                let result = self.subscriptions.add(session, subscription, query.clone());
                if result.is_ok() {
                    let instances = self.read(&query);
                    send(
                        fx,
                        session,
                        ServerMessage::Snapshot {
                            subscription,
                            instances,
                        },
                    );
                }
                done(fx, session, request, result);
            }
            ClientMessage::Unsubscribe {
                request,
                subscription,
            } => {
                let result = self.subscriptions.remove(session, subscription);
                done(fx, session, request, result);
            }
        }
    }

    /// The matching instances in key order: what a subscription starts with.
    #[must_use]
    pub fn read(&self, query: &Query) -> Vec<InstanceEntry> {
        self.registry.matching(query)
    }

    /// A provide without a session (an HTTP push): creates or replaces the
    /// instance, which is then `Pushed`. An online provider is told it lost it.
    pub fn push(
        &mut self,
        now: Timestamp,
        key: InstanceKey,
        client: ClientName,
        properties: Value,
        fx: &mut Vec<Effect>,
    ) {
        debug!(%key, %client, "push");
        self.provide(now, fx, key, Provider::Pushed { client }, properties);
    }

    /// A call without a session (an HTTP call). It behaves like a session's
    /// call, but its answer comes as [`Effect::Answer`] with its ticket.
    pub fn call_sessionless(&mut self, call: SessionlessCall, fx: &mut Vec<Effect>) {
        let SessionlessCall {
            ticket,
            client,
            key,
            method,
            args,
            timeout,
        } = call;
        debug!(%key, %method, %client, ?ticket, "sessionless call");
        let caller = Caller::Sessionless { ticket, client };
        self.call(fx, caller, key, method, args, timeout);
    }

    /// Forwards a call to the instance's online provider, or answers at once
    /// when there is none.
    fn call(
        &mut self,
        fx: &mut Vec<Effect>,
        caller: Caller,
        key: InstanceKey,
        method: MethodName,
        args: Value,
        timeout: Option<Duration>,
    ) {
        match self.registry.provider_for_call(&key) {
            Err(error) => answer(fx, caller, Err(error)),
            Ok(provider) => {
                let call = self.calls.start(caller, provider);
                send(
                    fx,
                    provider,
                    ServerMessage::Invoke {
                        call,
                        key,
                        method,
                        args,
                    },
                );
                fx.push(Effect::ArmTimeout {
                    call,
                    after: timeout.unwrap_or(self.default_call_timeout),
                });
            }
        }
    }

    /// Stores the instance and announces it, revoking a displaced session.
    fn provide(
        &mut self,
        now: Timestamp,
        fx: &mut Vec<Effect>,
        key: InstanceKey,
        provider: Provider,
        properties: Value,
    ) {
        let by = provider.client().clone();
        let provided = self.registry.provide(now, &key, provider, properties);
        if let Some(displaced) = provided.displaced {
            send(
                fx,
                displaced,
                ServerMessage::Revoked {
                    key: key.clone(),
                    by,
                },
            );
        }
        self.notify(
            fx,
            Change::Instance {
                key,
                instance: provided.instance,
            },
        );
    }

    /// Ends a session. Unknown sessions are ignored, so this is idempotent.
    pub fn disconnect(&mut self, now: Timestamp, session: SessionId, fx: &mut Vec<Effect>) {
        let Some(client) = self.sessions.remove(&session) else {
            debug!(%session, "disconnect of an unknown session ignored");
            return;
        };
        debug!(%session, %client, "session disconnected");
        self.subscriptions.session_ended(session);
        for (key, instance) in self.registry.disconnected(now, session) {
            self.notify(fx, Change::Instance { key, instance });
        }
        for pending in self.calls.session_ended(session) {
            answer(fx, pending.caller, Err(RemoteError::ProviderGone));
        }
    }

    /// A timeout armed by [`Effect::ArmTimeout`] fired. Ignored if the call
    /// already finished.
    pub fn call_timed_out(&mut self, call: CallId, fx: &mut Vec<Effect>) {
        if let Some(pending) = self.calls.timed_out(call) {
            answer(fx, pending.caller, Err(RemoteError::Timeout));
        }
    }

    /// Pushes the change to every matching subscription.
    fn notify(&self, fx: &mut Vec<Effect>, change: Change) {
        for (to, subscription) in self.subscriptions.matching(change.key()) {
            send(
                fx,
                to,
                ServerMessage::Change {
                    subscription,
                    change: change.clone(),
                },
            );
        }
    }

    fn finish_instance_change(
        &self,
        fx: &mut Vec<Effect>,
        session: SessionId,
        request: RequestId,
        key: InstanceKey,
        result: Result<Instance, OpError>,
    ) {
        match result {
            Ok(instance) => {
                self.notify(fx, Change::Instance { key, instance });
                done(fx, session, request, Ok(()));
            }
            Err(error) => done(fx, session, request, Err(error)),
        }
    }
}

/// Answers a caller: a `Reply` to a session, or an [`Effect::Answer`].
fn answer(fx: &mut Vec<Effect>, caller: Caller, result: Result<Value, RemoteError>) {
    match caller {
        Caller::Session { session, request } => {
            send(fx, session, ServerMessage::Reply { request, result });
        }
        Caller::Sessionless { ticket, .. } => fx.push(Effect::Answer { ticket, result }),
    }
}

fn done(fx: &mut Vec<Effect>, session: SessionId, request: RequestId, result: Result<(), OpError>) {
    send(fx, session, ServerMessage::Done { request, result });
}
