use std::time::Duration;

use tanuki_protocol::{
    CallId, Change, ClientMessage, ClientName, Instance, InstanceEntry, InstanceKey, OpError,
    Provider, ProviderError, Query, RemoteError, RequestId, Selector, ServerMessage, SessionId,
    SubscriptionId, Timestamp, Value,
};

use super::{Core, DEFAULT_CALL_TIMEOUT, Effect, SessionlessCall, Ticket};

fn at(seconds: i64) -> Timestamp {
    Timestamp::from_second(1_796_644_800 + seconds).unwrap()
}

fn t0() -> Timestamp {
    "2026-12-07T12:00:00Z".parse::<Timestamp>().unwrap()
}

fn key(entity: &str, interface: &str) -> InstanceKey {
    InstanceKey {
        entity: entity.parse().unwrap(),
        interface: interface.parse().unwrap(),
    }
}

fn lamp() -> InstanceKey {
    key("living-room.ceiling-lamp", "tanuki.on_off")
}

fn client(name: &str) -> ClientName {
    name.parse().unwrap()
}

fn on(value: bool) -> Value {
    [("on", Value::from(value))].into_iter().collect()
}

fn req(n: u64) -> RequestId {
    RequestId(n)
}

fn sub(n: u64) -> SubscriptionId {
    SubscriptionId(n)
}

fn done(n: u64, result: Result<(), OpError>) -> ServerMessage {
    ServerMessage::Done {
        request: req(n),
        result,
    }
}

fn reply(n: u64, result: Result<Value, RemoteError>) -> ServerMessage {
    ServerMessage::Reply {
        request: req(n),
        result,
    }
}

fn change(subscription: u64, change: Change) -> ServerMessage {
    ServerMessage::Change {
        subscription: sub(subscription),
        change,
    }
}

fn online(client_name: &str, session: SessionId) -> Provider {
    Provider::Online {
        client: client(client_name),
        session,
    }
}

fn pushed(client_name: &str) -> Provider {
    Provider::Pushed {
        client: client(client_name),
    }
}

fn instance(properties: Value, updated_at: Timestamp, provider: Provider) -> Instance {
    Instance {
        properties,
        updated_at,
        provider,
    }
}

fn instance_change(key: InstanceKey, instance: Instance) -> Change {
    Change::Instance { key, instance }
}

fn provide(request: u64, key: InstanceKey, properties: Value) -> ClientMessage {
    ClientMessage::Provide {
        request: req(request),
        key,
        properties,
    }
}

fn update(request: u64, key: InstanceKey, properties: Value) -> ClientMessage {
    ClientMessage::Update {
        request: req(request),
        key,
        properties,
    }
}

fn emit(request: u64, key: InstanceKey, event: Value) -> ClientMessage {
    ClientMessage::Emit {
        request: req(request),
        key,
        event,
    }
}

fn set_offline(request: u64, key: InstanceKey) -> ClientMessage {
    ClientMessage::SetOffline {
        request: req(request),
        key,
    }
}

fn remove(request: u64, key: InstanceKey) -> ClientMessage {
    ClientMessage::Remove {
        request: req(request),
        key,
    }
}

fn call(request: u64, key: InstanceKey, timeout: Option<Duration>) -> ClientMessage {
    ClientMessage::Call {
        request: req(request),
        key,
        method: "set".parse().unwrap(),
        args: on(true),
        timeout,
    }
}

fn ret(call: CallId, result: Result<Value, ProviderError>) -> ClientMessage {
    ClientMessage::Return { call, result }
}

fn subscribe(request: u64, subscription: u64, query: Query) -> ClientMessage {
    ClientMessage::Subscribe {
        request: req(request),
        subscription: sub(subscription),
        query,
    }
}

fn unsubscribe(request: u64, subscription: u64) -> ClientMessage {
    ClientMessage::Unsubscribe {
        request: req(request),
        subscription: sub(subscription),
    }
}

fn send(to: SessionId, message: ServerMessage) -> Effect {
    Effect::Send { to, message }
}

struct Harness {
    core: Core,
}

impl Harness {
    fn new() -> Self {
        Self {
            core: Core::default(),
        }
    }

    fn connect(&mut self, name: &str) -> SessionId {
        let mut fx = Vec::new();
        self.core.connect(client(name), &mut fx);
        match fx.as_slice() {
            [
                Effect::Send {
                    to,
                    message: ServerMessage::Welcome { session },
                },
            ] if to == session => *session,
            other => panic!("unexpected connect effects: {other:?}"),
        }
    }

    fn send(&mut self, now: Timestamp, session: SessionId, message: ClientMessage) -> Vec<Effect> {
        let mut fx = Vec::new();
        self.core.handle(now, session, message, &mut fx);
        fx
    }

    fn push(&mut self, now: Timestamp, name: &str, properties: Value) -> Vec<Effect> {
        let mut fx = Vec::new();
        self.core
            .push(now, lamp(), client(name), properties, &mut fx);
        fx
    }

    fn disconnect(&mut self, now: Timestamp, session: SessionId) -> Vec<Effect> {
        let mut fx = Vec::new();
        self.core.disconnect(now, session, &mut fx);
        fx
    }

    fn timed_out(&mut self, call: CallId) -> Vec<Effect> {
        let mut fx = Vec::new();
        self.core.call_timed_out(call, &mut fx);
        fx
    }

    /// Subscribes to everything and discards the answers.
    fn watch_all(&mut self, session: SessionId, subscription: u64) {
        self.send(
            t0(),
            session,
            subscribe(900 + subscription, subscription, Query::ALL),
        );
    }

    /// Calls the lamp from `caller` and returns the call ID the provider got.
    fn start_call(&mut self, caller: SessionId, request: u64, provider: SessionId) -> CallId {
        let fx = self.send(t0(), caller, call(request, lamp(), None));
        invoked(&fx, provider)
    }
}

fn messages_to(fx: &[Effect], session: SessionId) -> Vec<&ServerMessage> {
    fx.iter()
        .filter_map(|effect| match effect {
            Effect::Send { to, message } if *to == session => Some(message),
            _ => None,
        })
        .collect()
}

fn invoked(fx: &[Effect], provider: SessionId) -> CallId {
    messages_to(fx, provider)
        .into_iter()
        .find_map(|message| match message {
            ServerMessage::Invoke { call, .. } => Some(*call),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no Invoke to {provider} in {fx:?}"))
}

#[test]
fn connect_welcomes_sessions_with_increasing_ids() {
    let mut core = Core::default();
    let mut fx = Vec::new();
    let a = core.connect(client("a"), &mut fx);
    let b = core.connect(client("b"), &mut fx);
    assert_eq!((a, b), (SessionId(1), SessionId(2)));
    assert_eq!(
        fx,
        [
            send(a, ServerMessage::Welcome { session: a }),
            send(b, ServerMessage::Welcome { session: b }),
        ]
    );
}

#[test]
fn provide_notifies_subscribers_before_answering_the_provider() {
    let mut h = Harness::new();
    let watcher = h.connect("watcher");
    let hue = h.connect("hue");
    h.watch_all(watcher, 1);

    let fx = h.send(at(5), hue, provide(1, lamp(), on(false)));

    let expected = instance(on(false), at(5), online("hue", hue));
    assert_eq!(
        fx,
        [
            send(watcher, change(1, instance_change(lamp(), expected))),
            send(hue, done(1, Ok(()))),
        ]
    );
}

#[test]
fn subscribe_sends_a_snapshot_of_matching_instances_in_key_order_then_done() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    let reader = h.connect("reader");
    let desk_light = key("desk", "tanuki.light");
    let desk_on_off = key("desk", "tanuki.on_off");
    h.send(at(1), hue, provide(1, lamp(), on(true)));
    h.send(at(2), hue, provide(2, desk_on_off.clone(), on(false)));
    h.send(at(3), hue, provide(3, desk_light.clone(), on(false)));

    let entry = |key: &InstanceKey, secs| InstanceEntry {
        key: key.clone(),
        instance: instance(
            if *key == lamp() { on(true) } else { on(false) },
            at(secs),
            online("hue", hue),
        ),
    };

    let fx = h.send(at(9), reader, subscribe(1, 1, Query::ALL));
    assert_eq!(
        fx,
        [
            send(
                reader,
                ServerMessage::Snapshot {
                    subscription: sub(1),
                    instances: vec![
                        entry(&desk_light, 3),
                        entry(&desk_on_off, 2),
                        entry(&lamp(), 1)
                    ],
                }
            ),
            send(reader, done(1, Ok(()))),
        ]
    );

    let by_interface = Query {
        entity: Selector::Any,
        interface: Selector::Equals("tanuki.on_off".parse().unwrap()),
    };
    let fx = h.send(at(9), reader, subscribe(2, 2, by_interface));
    assert_eq!(
        fx[0],
        send(
            reader,
            ServerMessage::Snapshot {
                subscription: sub(2),
                instances: vec![entry(&desk_on_off, 2), entry(&lamp(), 1)],
            }
        )
    );

    let by_entity = Query {
        entity: Selector::Equals("desk".parse().unwrap()),
        interface: Selector::Any,
    };
    let fx = h.send(at(9), reader, subscribe(3, 3, by_entity));
    assert_eq!(
        fx[0],
        send(
            reader,
            ServerMessage::Snapshot {
                subscription: sub(3),
                instances: vec![entry(&desk_light, 3), entry(&desk_on_off, 2)],
            }
        )
    );

    let nothing = Query {
        entity: Selector::Equals("garage".parse().unwrap()),
        interface: Selector::Any,
    };
    let fx = h.send(at(9), reader, subscribe(4, 4, nothing));
    assert_eq!(
        fx,
        [
            send(
                reader,
                ServerMessage::Snapshot {
                    subscription: sub(4),
                    instances: vec![],
                }
            ),
            send(reader, done(4, Ok(()))),
        ]
    );
}

#[test]
fn update_by_the_provider_replaces_properties_and_notifies() {
    let mut h = Harness::new();
    let watcher = h.connect("watcher");
    let hue = h.connect("hue");
    h.send(at(1), hue, provide(1, lamp(), on(false)));
    h.watch_all(watcher, 1);

    let fx = h.send(at(7), hue, update(2, lamp(), on(true)));

    let expected = instance(on(true), at(7), online("hue", hue));
    assert_eq!(
        fx,
        [
            send(watcher, change(1, instance_change(lamp(), expected))),
            send(hue, done(2, Ok(()))),
        ]
    );
}

#[test]
fn update_by_another_session_or_of_an_unknown_instance_is_refused() {
    let mut h = Harness::new();
    let watcher = h.connect("watcher");
    let hue = h.connect("hue");
    let other = h.connect("other");
    h.send(at(1), hue, provide(1, lamp(), on(false)));
    h.watch_all(watcher, 1);

    let fx = h.send(at(2), other, update(2, lamp(), on(true)));
    assert_eq!(fx, [send(other, done(2, Err(OpError::NotProvider)))]);

    let fx = h.send(
        at(2),
        hue,
        update(3, key("nowhere", "tanuki.on_off"), on(true)),
    );
    assert_eq!(fx, [send(hue, done(3, Err(OpError::NotProvider)))]);
}

#[test]
fn emit_notifies_subscribers_with_an_event_and_stores_nothing() {
    let mut h = Harness::new();
    let watcher = h.connect("watcher");
    let hue = h.connect("hue");
    h.send(at(1), hue, provide(1, lamp(), on(false)));
    h.watch_all(watcher, 1);

    let fx = h.send(at(2), hue, emit(2, lamp(), "pressed".into()));
    assert_eq!(
        fx,
        [
            send(
                watcher,
                change(
                    1,
                    Change::Event {
                        key: lamp(),
                        event: "pressed".into()
                    }
                )
            ),
            send(hue, done(2, Ok(()))),
        ]
    );

    let late = h.connect("late");
    let fx = h.send(at(3), late, subscribe(1, 1, Query::ALL));
    let ServerMessage::Snapshot { instances, .. } = messages_to(&fx, late)[0] else {
        panic!("no snapshot");
    };
    assert_eq!(instances[0].instance.properties, on(false));
    assert_eq!(instances[0].instance.updated_at, at(1));
}

#[test]
fn emit_by_a_non_provider_is_refused() {
    let mut h = Harness::new();
    let watcher = h.connect("watcher");
    let hue = h.connect("hue");
    let other = h.connect("other");
    h.send(at(1), hue, provide(1, lamp(), on(false)));
    h.watch_all(watcher, 1);

    let fx = h.send(at(2), other, emit(2, lamp(), "pressed".into()));
    assert_eq!(fx, [send(other, done(2, Err(OpError::NotProvider)))]);
}

#[test]
fn set_offline_keeps_properties_and_lets_the_session_provide_again() {
    let mut h = Harness::new();
    let watcher = h.connect("watcher");
    let hue = h.connect("hue");
    h.send(at(1), hue, provide(1, lamp(), on(true)));
    h.watch_all(watcher, 1);

    let fx = h.send(at(10), hue, set_offline(2, lamp()));
    let offline = instance(
        on(true),
        at(1),
        Provider::Offline {
            client: client("hue"),
            since: at(10),
        },
    );
    assert_eq!(
        fx,
        [
            send(watcher, change(1, instance_change(lamp(), offline))),
            send(hue, done(2, Ok(()))),
        ]
    );

    let fx = h.send(at(11), hue, update(3, lamp(), on(false)));
    assert_eq!(fx, [send(hue, done(3, Err(OpError::NotProvider)))]);

    let fx = h.send(at(12), hue, provide(4, lamp(), on(false)));
    let back = instance(on(false), at(12), online("hue", hue));
    assert_eq!(
        fx,
        [
            send(watcher, change(1, instance_change(lamp(), back))),
            send(hue, done(4, Ok(()))),
        ]
    );
}

#[test]
fn set_offline_by_a_non_provider_is_refused() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    let other = h.connect("other");
    h.send(at(1), hue, provide(1, lamp(), on(true)));
    let fx = h.send(at(2), other, set_offline(2, lamp()));
    assert_eq!(fx, [send(other, done(2, Err(OpError::NotProvider)))]);
}

#[test]
fn takeover_revokes_the_previous_online_provider() {
    let mut h = Harness::new();
    let watcher = h.connect("watcher");
    let old = h.connect("hue");
    let new = h.connect("hue restarted");
    let caller = h.connect("caller");
    h.send(at(1), old, provide(1, lamp(), on(false)));
    h.watch_all(watcher, 1);

    let fx = h.send(at(5), new, provide(1, lamp(), on(true)));
    let expected = instance(on(true), at(5), online("hue restarted", new));
    assert_eq!(
        fx,
        [
            send(
                old,
                ServerMessage::Revoked {
                    key: lamp(),
                    by: client("hue restarted")
                }
            ),
            send(watcher, change(1, instance_change(lamp(), expected))),
            send(new, done(1, Ok(()))),
        ]
    );

    let fx = h.send(at(6), old, update(2, lamp(), on(false)));
    assert_eq!(fx, [send(old, done(2, Err(OpError::NotProvider)))]);

    let fx = h.send(at(7), caller, call(1, lamp(), None));
    assert!(
        messages_to(&fx, new)
            .iter()
            .any(|m| matches!(m, ServerMessage::Invoke { .. }))
    );
    assert!(messages_to(&fx, old).is_empty());
}

#[test]
fn reproviding_by_the_same_session_does_not_revoke() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    h.send(at(1), hue, provide(1, lamp(), on(false)));
    let fx = h.send(at(2), hue, provide(2, lamp(), on(true)));
    assert_eq!(fx, [send(hue, done(2, Ok(())))]);
}

#[test]
fn providing_over_an_offline_instance_succeeds_without_revoking_anyone() {
    let mut h = Harness::new();
    let watcher = h.connect("watcher");
    let old = h.connect("phone script");
    let new = h.connect("hue");
    h.send(at(1), old, provide(1, lamp(), on(false)));
    h.disconnect(at(2), old);
    h.watch_all(watcher, 1);

    let fx = h.send(at(5), new, provide(1, lamp(), on(true)));
    let expected = instance(on(true), at(5), online("hue", new));
    assert_eq!(
        fx,
        [
            send(watcher, change(1, instance_change(lamp(), expected))),
            send(new, done(1, Ok(()))),
        ]
    );
}

#[test]
fn remove_deletes_an_instance_the_session_provides() {
    let mut h = Harness::new();
    let watcher = h.connect("watcher");
    let hue = h.connect("hue");
    h.send(at(1), hue, provide(1, lamp(), on(false)));
    h.watch_all(watcher, 1);

    let fx = h.send(at(2), hue, remove(2, lamp()));
    assert_eq!(
        fx,
        [
            send(watcher, change(1, Change::Removed { key: lamp() })),
            send(hue, done(2, Ok(()))),
        ]
    );

    let fx = h.send(at(3), hue, remove(3, lamp()));
    assert_eq!(fx, [send(hue, done(3, Err(OpError::NotFound)))]);
}

#[test]
fn remove_of_an_instance_online_under_another_session_is_refused() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    let other = h.connect("inspector");
    h.send(at(1), hue, provide(1, lamp(), on(false)));

    let fx = h.send(at(2), other, remove(1, lamp()));
    assert_eq!(fx, [send(other, done(1, Err(OpError::ProvidedByOther)))]);
}

#[test]
fn an_offline_instance_can_be_removed_by_anyone() {
    let mut h = Harness::new();
    let watcher = h.connect("watcher");
    let hue = h.connect("hue");
    let other = h.connect("inspector");
    h.send(at(1), hue, provide(1, lamp(), on(false)));
    h.disconnect(at(2), hue);
    h.watch_all(watcher, 1);

    let fx = h.send(at(3), other, remove(1, lamp()));
    assert_eq!(
        fx,
        [
            send(watcher, change(1, Change::Removed { key: lamp() })),
            send(other, done(1, Ok(()))),
        ]
    );
}

#[test]
fn calling_an_unprovided_instance_fails_immediately() {
    let mut h = Harness::new();
    let caller = h.connect("caller");
    let fx = h.send(at(1), caller, call(1, lamp(), None));
    assert_eq!(fx, [send(caller, reply(1, Err(RemoteError::NotProvided)))]);
}

#[test]
fn calling_an_offline_instance_reports_since_when() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    let caller = h.connect("caller");
    h.send(at(1), hue, provide(1, lamp(), on(false)));
    h.send(at(4), hue, set_offline(2, lamp()));

    let fx = h.send(at(5), caller, call(1, lamp(), None));
    assert_eq!(
        fx,
        [send(
            caller,
            reply(1, Err(RemoteError::ProviderOffline { since: at(4) }))
        )]
    );
}

#[test]
fn calling_an_online_instance_invokes_the_provider_and_arms_the_default_timeout() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    let caller = h.connect("caller");
    h.send(at(1), hue, provide(1, lamp(), on(false)));

    let fx = h.send(at(5), caller, call(7, lamp(), None));
    let id = invoked(&fx, hue);
    assert_eq!(
        fx,
        [
            send(
                hue,
                ServerMessage::Invoke {
                    call: id,
                    key: lamp(),
                    method: "set".parse().unwrap(),
                    args: on(true),
                }
            ),
            Effect::ArmTimeout {
                call: id,
                after: DEFAULT_CALL_TIMEOUT
            },
        ]
    );
}

#[test]
fn an_explicit_call_timeout_overrides_the_default() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    let caller = h.connect("caller");
    h.send(at(1), hue, provide(1, lamp(), on(false)));

    let fx = h.send(
        at(5),
        caller,
        call(7, lamp(), Some(Duration::from_millis(250))),
    );
    let id = invoked(&fx, hue);
    assert!(fx.contains(&Effect::ArmTimeout {
        call: id,
        after: Duration::from_millis(250)
    }));
}

#[test]
fn a_provider_may_call_its_own_instance() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    h.send(at(1), hue, provide(1, lamp(), on(false)));
    let id = h.start_call(hue, 2, hue);
    let fx = h.send(at(2), hue, ret(id, Ok(Value::Null)));
    assert_eq!(fx, [send(hue, reply(2, Ok(Value::Null)))]);
}

#[test]
fn return_passes_the_providers_result_to_the_caller() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    let caller = h.connect("caller");
    h.send(at(1), hue, provide(1, lamp(), on(false)));

    let id = h.start_call(caller, 7, hue);
    let fx = h.send(at(2), hue, ret(id, Ok(on(true))));
    assert_eq!(fx, [send(caller, reply(7, Ok(on(true))))]);

    let id = h.start_call(caller, 8, hue);
    let fx = h.send(
        at(2),
        hue,
        ret(id, Err(ProviderError::InvalidArguments("no level".into()))),
    );
    assert_eq!(
        fx,
        [send(
            caller,
            reply(8, Err(RemoteError::InvalidArguments("no level".into())))
        )]
    );

    // Each provider error arrives as its `RemoteError` counterpart.
    for (sent, received) in [
        (ProviderError::UnknownMethod, RemoteError::UnknownMethod),
        (ProviderError::TooLarge, RemoteError::TooLarge),
    ] {
        let id = h.start_call(caller, 9, hue);
        let fx = h.send(at(2), hue, ret(id, Err(sent)));
        assert_eq!(fx, [send(caller, reply(9, Err(received)))]);
    }
}

#[test]
fn return_from_the_wrong_session_or_for_an_unknown_call_is_ignored() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    let caller = h.connect("caller");
    let other = h.connect("other");
    h.send(at(1), hue, provide(1, lamp(), on(false)));
    let id = h.start_call(caller, 7, hue);

    assert!(h.send(at(2), other, ret(id, Ok(Value::Null))).is_empty());
    assert!(h.send(at(2), caller, ret(id, Ok(Value::Null))).is_empty());
    assert!(
        h.send(at(2), hue, ret(CallId(999), Ok(Value::Null)))
            .is_empty()
    );

    let fx = h.send(at(3), hue, ret(id, Ok(on(true))));
    assert_eq!(fx, [send(caller, reply(7, Ok(on(true))))]);

    // A second return for a finished call is ignored too.
    assert!(h.send(at(4), hue, ret(id, Ok(Value::Null))).is_empty());
}

#[test]
fn provider_disconnect_fails_its_pending_calls_and_takes_instances_offline() {
    let mut h = Harness::new();
    let watcher = h.connect("watcher");
    let hue = h.connect("hue");
    let caller = h.connect("caller");
    h.send(at(1), hue, provide(1, lamp(), on(true)));
    let id = h.start_call(caller, 7, hue);
    h.watch_all(watcher, 1);

    let fx = h.disconnect(at(20), hue);

    let offline = instance(
        on(true),
        at(1),
        Provider::Offline {
            client: client("hue"),
            since: at(20),
        },
    );
    assert_eq!(
        fx,
        [
            send(watcher, change(1, instance_change(lamp(), offline))),
            send(caller, reply(7, Err(RemoteError::ProviderGone))),
        ]
    );

    // The call is finished: its timeout and a late return do nothing.
    assert!(h.timed_out(id).is_empty());
    assert!(h.send(at(21), hue, ret(id, Ok(Value::Null))).is_empty());
}

#[test]
fn caller_disconnect_drops_its_pending_calls() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    let caller = h.connect("caller");
    h.send(at(1), hue, provide(1, lamp(), on(true)));
    let id = h.start_call(caller, 7, hue);

    assert!(h.disconnect(at(2), caller).is_empty());
    assert!(h.send(at(3), hue, ret(id, Ok(Value::Null))).is_empty());
    assert!(h.timed_out(id).is_empty());
}

#[test]
fn a_timed_out_call_replies_timeout_and_ignores_a_late_return() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    let caller = h.connect("caller");
    h.send(at(1), hue, provide(1, lamp(), on(true)));
    let id = h.start_call(caller, 7, hue);

    let fx = h.timed_out(id);
    assert_eq!(fx, [send(caller, reply(7, Err(RemoteError::Timeout)))]);

    assert!(h.send(at(40), hue, ret(id, Ok(Value::Null))).is_empty());
    assert!(h.timed_out(id).is_empty());
}

#[test]
fn a_timeout_after_a_normal_return_is_ignored() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    let caller = h.connect("caller");
    h.send(at(1), hue, provide(1, lamp(), on(true)));
    let id = h.start_call(caller, 7, hue);
    h.send(at(2), hue, ret(id, Ok(Value::Null)));

    assert!(h.timed_out(id).is_empty());
}

#[test]
fn pending_calls_survive_set_offline_and_remove_by_the_provider() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    let caller = h.connect("caller");
    h.send(at(1), hue, provide(1, lamp(), on(true)));

    let first = h.start_call(caller, 7, hue);
    h.send(at(2), hue, set_offline(2, lamp()));
    let fx = h.send(at(3), hue, ret(first, Ok(on(true))));
    assert_eq!(fx, [send(caller, reply(7, Ok(on(true))))]);

    h.send(at(4), hue, provide(3, lamp(), on(true)));
    let second = h.start_call(caller, 8, hue);
    h.send(at(5), hue, remove(4, lamp()));
    let fx = h.send(at(6), hue, ret(second, Ok(on(false))));
    assert_eq!(fx, [send(caller, reply(8, Ok(on(false))))]);
}

#[test]
fn duplicate_subscription_ids_and_unknown_unsubscribes_are_refused() {
    let mut h = Harness::new();
    let reader = h.connect("reader");
    h.send(at(1), reader, subscribe(1, 1, Query::ALL));

    let fx = h.send(at(2), reader, subscribe(2, 1, Query::ALL));
    assert_eq!(
        fx,
        [send(reader, done(2, Err(OpError::DuplicateSubscription)))]
    );

    let fx = h.send(at(3), reader, unsubscribe(3, 5));
    assert_eq!(
        fx,
        [send(reader, done(3, Err(OpError::UnknownSubscription)))]
    );
}

#[test]
fn subscription_ids_are_per_session() {
    let mut h = Harness::new();
    let a = h.connect("a");
    let b = h.connect("b");
    h.send(at(1), a, subscribe(1, 1, Query::ALL));
    let fx = h.send(at(1), b, subscribe(1, 1, Query::ALL));
    assert_eq!(fx.last(), Some(&send(b, done(1, Ok(())))));
}

#[test]
fn unsubscribe_stops_further_changes() {
    let mut h = Harness::new();
    let reader = h.connect("reader");
    let hue = h.connect("hue");
    h.send(at(1), reader, subscribe(1, 1, Query::ALL));

    let fx = h.send(at(2), reader, unsubscribe(2, 1));
    assert_eq!(fx, [send(reader, done(2, Ok(())))]);

    let fx = h.send(at(3), hue, provide(1, lamp(), on(true)));
    assert_eq!(fx, [send(hue, done(1, Ok(())))]);
}

#[test]
fn overlapping_subscriptions_each_receive_a_change() {
    let mut h = Harness::new();
    let reader = h.connect("reader");
    let hue = h.connect("hue");
    h.send(at(1), reader, subscribe(1, 1, Query::ALL));
    h.send(
        at(1),
        reader,
        subscribe(
            2,
            2,
            Query {
                entity: Selector::Equals("living-room.ceiling-lamp".parse().unwrap()),
                interface: Selector::Any,
            },
        ),
    );
    h.send(
        at(1),
        reader,
        subscribe(
            3,
            3,
            Query {
                entity: Selector::Equals("garage".parse().unwrap()),
                interface: Selector::Any,
            },
        ),
    );

    let fx = h.send(at(3), hue, provide(1, lamp(), on(true)));
    let expected = instance(on(true), at(3), online("hue", hue));
    assert_eq!(
        fx,
        [
            send(reader, change(1, instance_change(lamp(), expected.clone()))),
            send(reader, change(2, instance_change(lamp(), expected))),
            send(hue, done(1, Ok(()))),
        ]
    );
}

#[test]
fn disconnect_is_idempotent_and_the_session_receives_nothing_more() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    let other = h.connect("other");
    h.send(at(1), hue, provide(1, lamp(), on(true)));
    h.watch_all(hue, 1);
    h.watch_all(other, 1);

    let fx = h.disconnect(at(2), hue);
    assert!(messages_to(&fx, hue).is_empty(), "{fx:?}");
    assert_eq!(messages_to(&fx, other).len(), 1);

    assert!(h.disconnect(at(3), hue).is_empty());
    assert!(h.disconnect(at(3), SessionId(99)).is_empty());
}

#[test]
fn messages_from_an_unknown_session_are_ignored() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    h.disconnect(at(1), hue);

    assert!(h.send(at(2), hue, provide(1, lamp(), on(true))).is_empty());
    assert!(
        h.send(at(2), SessionId(99), subscribe(1, 1, Query::ALL))
            .is_empty()
    );

    // Nothing was registered.
    let reader = h.connect("reader");
    let fx = h.send(at(3), reader, subscribe(1, 1, Query::ALL));
    let ServerMessage::Snapshot { instances, .. } = messages_to(&fx, reader)[0] else {
        panic!("no snapshot");
    };
    assert!(instances.is_empty());
}

#[test]
fn a_push_creates_a_pushed_instance_and_notifies_subscribers() {
    let mut h = Harness::new();
    let watcher = h.connect("watcher");
    h.watch_all(watcher, 1);

    let fx = h.push(at(3), "phone cron", on(true));
    let expected = instance(on(true), at(3), pushed("phone cron"));
    assert_eq!(
        fx,
        [send(watcher, change(1, instance_change(lamp(), expected)))]
    );
}

#[test]
fn a_push_over_an_online_instance_revokes_that_session() {
    let mut h = Harness::new();
    let watcher = h.connect("watcher");
    let hue = h.connect("hue");
    h.send(at(1), hue, provide(1, lamp(), on(false)));
    h.watch_all(watcher, 1);

    let fx = h.push(at(5), "phone cron", on(true));
    let expected = instance(on(true), at(5), pushed("phone cron"));
    assert_eq!(
        fx,
        [
            send(
                hue,
                ServerMessage::Revoked {
                    key: lamp(),
                    by: client("phone cron")
                }
            ),
            send(watcher, change(1, instance_change(lamp(), expected))),
        ]
    );
    let fx = h.send(at(6), hue, update(2, lamp(), on(false)));
    assert_eq!(fx, [send(hue, done(2, Err(OpError::NotProvider)))]);
}

#[test]
fn a_push_replaces_offline_and_pushed_instances_quietly() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    h.send(at(1), hue, provide(1, lamp(), on(false)));
    h.disconnect(at(2), hue);
    assert!(h.push(at(3), "phone cron", on(true)).is_empty());
    assert!(h.push(at(4), "phone cron", on(false)).is_empty());
}

#[test]
fn a_session_providing_takes_over_a_pushed_instance_without_revoking_anyone() {
    let mut h = Harness::new();
    let watcher = h.connect("watcher");
    let hue = h.connect("hue");
    h.push(at(1), "phone cron", on(false));
    h.watch_all(watcher, 1);

    let fx = h.send(at(5), hue, provide(1, lamp(), on(true)));
    let expected = instance(on(true), at(5), online("hue", hue));
    assert_eq!(
        fx,
        [
            send(watcher, change(1, instance_change(lamp(), expected))),
            send(hue, done(1, Ok(()))),
        ]
    );
}

#[test]
fn a_pushed_instance_can_be_removed_by_anyone() {
    let mut h = Harness::new();
    let watcher = h.connect("watcher");
    let other = h.connect("inspector");
    h.push(at(1), "phone cron", on(false));
    h.watch_all(watcher, 1);

    let fx = h.send(at(3), other, remove(1, lamp()));
    assert_eq!(
        fx,
        [
            send(watcher, change(1, Change::Removed { key: lamp() })),
            send(other, done(1, Ok(()))),
        ]
    );
}

#[test]
fn calling_a_pushed_instance_fails_because_nobody_can_answer() {
    let mut h = Harness::new();
    let caller = h.connect("caller");
    h.push(at(1), "phone cron", on(false));

    let fx = h.send(at(2), caller, call(1, lamp(), None));
    assert_eq!(
        fx,
        [send(caller, reply(1, Err(RemoteError::ProviderPushed)))]
    );
}

fn ticket(n: u64) -> Ticket {
    Ticket(n)
}

fn sessionless(n: u64, timeout: Option<Duration>) -> SessionlessCall {
    SessionlessCall {
        ticket: ticket(n),
        client: client("script"),
        key: lamp(),
        method: "set".parse().unwrap(),
        args: on(true),
        timeout,
    }
}

fn answer(n: u64, result: Result<Value, RemoteError>) -> Effect {
    Effect::Answer {
        ticket: ticket(n),
        result,
    }
}

impl Harness {
    fn call_sessionless(&mut self, call: SessionlessCall) -> Vec<Effect> {
        let mut fx = Vec::new();
        self.core.call_sessionless(call, &mut fx);
        fx
    }
}

#[test]
fn a_sessionless_call_of_an_unprovided_or_offline_instance_is_answered_at_once() {
    let mut h = Harness::new();
    let fx = h.call_sessionless(sessionless(1, None));
    assert_eq!(fx, [answer(1, Err(RemoteError::NotProvided))]);

    let hue = h.connect("hue");
    h.send(at(1), hue, provide(1, lamp(), on(false)));
    h.send(at(4), hue, set_offline(2, lamp()));
    let fx = h.call_sessionless(sessionless(2, None));
    assert_eq!(
        fx,
        [answer(
            2,
            Err(RemoteError::ProviderOffline { since: at(4) })
        )]
    );
}

#[test]
fn a_sessionless_call_invokes_the_provider_and_its_return_is_answered() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    h.send(at(1), hue, provide(1, lamp(), on(false)));

    let fx = h.call_sessionless(sessionless(5, Some(Duration::from_secs(2))));
    let id = invoked(&fx, hue);
    assert_eq!(
        fx,
        [
            send(
                hue,
                ServerMessage::Invoke {
                    call: id,
                    key: lamp(),
                    method: "set".parse().unwrap(),
                    args: on(true),
                }
            ),
            Effect::ArmTimeout {
                call: id,
                after: Duration::from_secs(2)
            },
        ]
    );

    let fx = h.send(at(2), hue, ret(id, Err(ProviderError::UnknownMethod)));
    assert_eq!(fx, [answer(5, Err(RemoteError::UnknownMethod))]);
    assert!(h.send(at(3), hue, ret(id, Ok(Value::Null))).is_empty());
}

#[test]
fn a_sessionless_call_times_out_or_fails_when_the_provider_goes() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    h.send(at(1), hue, provide(1, lamp(), on(false)));

    let first = invoked(&h.call_sessionless(sessionless(1, None)), hue);
    assert_eq!(h.timed_out(first), [answer(1, Err(RemoteError::Timeout))]);
    assert!(h.timed_out(first).is_empty());

    h.call_sessionless(sessionless(2, None));
    let fx = h.disconnect(at(9), hue);
    assert!(
        fx.contains(&answer(2, Err(RemoteError::ProviderGone))),
        "{fx:?}"
    );
}

#[test]
fn a_session_ending_keeps_the_sessionless_calls_it_did_not_provide() {
    let mut h = Harness::new();
    let hue = h.connect("hue");
    let bystander = h.connect("bystander");
    h.send(at(1), hue, provide(1, lamp(), on(false)));
    let id = invoked(&h.call_sessionless(sessionless(3, None)), hue);

    assert!(h.disconnect(at(2), bystander).is_empty());
    let fx = h.send(at(3), hue, ret(id, Ok(on(true))));
    assert_eq!(fx, [answer(3, Ok(on(true)))]);
}
