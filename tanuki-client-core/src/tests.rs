use alloc::vec;
use core::time::Duration;

use tanuki_protocol::{
    CallId, Change, ClientMessage, ClientName, Handshake, Instance, InstanceEntry, InstanceKey,
    OpError, Provider, ProviderError, Query, RequestId, ServerMessage, SessionId, SubscriptionId,
    Timestamp, Value,
};

use crate::{Event, ExpectedAnswer, MessageCore, ProtocolError, Routes};

struct TestRoutes;

impl Routes for TestRoutes {
    type Request = u32;
    type Subscription = &'static str;
    type Provided = &'static str;
}

type Core = MessageCore<TestRoutes>;

fn key(entity: &str, interface: &str) -> InstanceKey {
    InstanceKey {
        entity: entity.parse().unwrap(),
        interface: interface.parse().unwrap(),
    }
}

fn lamp() -> InstanceKey {
    key("living_room.ceiling_lamp", "tanuki.on_off")
}

fn name(n: &str) -> ClientName {
    n.parse().unwrap()
}

fn welcomed() -> Core {
    let (mut core, _) = Core::new(name("test"));
    let event = core
        .receive(ServerMessage::Welcome {
            session: SessionId(7),
        })
        .unwrap();
    assert!(matches!(event, Event::Welcome { .. }));
    core
}

fn done(request: u64, result: Result<(), OpError>) -> ServerMessage {
    ServerMessage::Done {
        request: RequestId(request),
        result,
    }
}

fn request_id(message: &ClientMessage) -> RequestId {
    match message {
        ClientMessage::Provide { request, .. }
        | ClientMessage::Update { request, .. }
        | ClientMessage::Emit { request, .. }
        | ClientMessage::SetOffline { request, .. }
        | ClientMessage::Remove { request, .. }
        | ClientMessage::Call { request, .. }
        | ClientMessage::Subscribe { request, .. }
        | ClientMessage::Unsubscribe { request, .. } => *request,
        ClientMessage::Return { .. } => panic!("not a request"),
    }
}

fn done_route(core: &mut Core, message: ServerMessage) -> (u32, Result<(), OpError>) {
    match core.receive(message).unwrap() {
        Event::Done { route, result } => (route, result),
        _ => panic!("expected Done"),
    }
}

/// `done_route` for tests that don't look at the outcome.
fn finish(core: &mut Core, message: ServerMessage) {
    let _ = done_route(core, message);
}

fn provide(core: &mut Core, route: u32, provided: &'static str) -> RequestId {
    let message = core.provide(lamp(), Value::Null, route, provided);
    request_id(&message)
}

/// Provides the lamp and completes it successfully.
fn provided_lamp(core: &mut Core, provided: &'static str) {
    let request = provide(core, 0, provided);
    finish(
        core,
        ServerMessage::Done {
            request,
            result: Ok(()),
        },
    );
}

fn instance() -> Instance {
    Instance {
        properties: Value::Null,
        updated_at: "2026-12-07T12:00:00Z".parse::<Timestamp>().unwrap(),
        provider: Provider::Offline {
            client: name("other"),
            since: "2026-12-07T12:00:00Z".parse::<Timestamp>().unwrap(),
        },
    }
}

fn change() -> Change {
    Change::Removed { key: lamp() }
}

fn invoke() -> ServerMessage {
    ServerMessage::Invoke {
        call: CallId(3),
        key: lamp(),
        method: "set".parse().unwrap(),
        args: Value::Null,
    }
}

#[test]
fn new_returns_the_hello_and_no_session() {
    let (core, handshake) = Core::new(name("test"));
    assert_eq!(
        handshake,
        Handshake::Hello {
            client: name("test")
        }
    );
    assert_eq!(core.session(), None);
}

#[test]
fn welcome_sets_the_session() {
    let mut core = welcomed();
    assert_eq!(core.session(), Some(SessionId(7)));
    // still usable
    core.update(lamp(), Value::Null, 1);
}

#[test]
fn requests_before_the_welcome_are_allowed_and_answered_after() {
    let (mut core, _) = Core::new(name("test"));
    let message = core.update(lamp(), Value::Null, 5);
    core.receive(ServerMessage::Welcome {
        session: SessionId(1),
    })
    .unwrap();
    let (route, result) = done_route(&mut core, done(request_id(&message).0, Ok(())));
    assert_eq!((route, result), (5, Ok(())));
}

#[test]
fn other_messages_before_the_welcome_are_protocol_errors() {
    let (mut core, _) = Core::new(name("test"));
    let message = core.update(lamp(), Value::Null, 5);
    let answer = done(request_id(&message).0, Ok(()));
    assert_eq!(
        core.receive(answer.clone()).err(),
        Some(ProtocolError::NotWelcomed)
    );
    assert_eq!(
        core.receive(invoke()).err(),
        Some(ProtocolError::NotWelcomed)
    );
    // state unchanged: the request is still pending
    core.receive(ServerMessage::Welcome {
        session: SessionId(1),
    })
    .unwrap();
    assert_eq!(done_route(&mut core, answer).0, 5);
}

#[test]
fn second_welcome_is_a_protocol_error_and_keeps_the_session() {
    let mut core = welcomed();
    let again = ServerMessage::Welcome {
        session: SessionId(9),
    };
    assert_eq!(
        core.receive(again).err(),
        Some(ProtocolError::SecondWelcome)
    );
    assert_eq!(core.session(), Some(SessionId(7)));
}

#[test]
fn requests_build_the_right_messages_with_fresh_ids() {
    let mut core = welcomed();
    let props = Value::Bool(true);
    let m1 = core.provide(lamp(), props.clone(), 1, "p");
    let m2 = core.update(lamp(), props.clone(), 2);
    let m3 = core.emit(lamp(), props.clone(), 3);
    let m4 = core.set_offline(lamp(), 4);
    let m5 = core.remove(lamp(), 5);
    let m6 = core.call(
        lamp(),
        "set".parse().unwrap(),
        props.clone(),
        Some(Duration::from_secs(2)),
        6,
    );
    assert_eq!(
        m1,
        ClientMessage::Provide {
            request: RequestId(1),
            key: lamp(),
            properties: props.clone()
        }
    );
    assert_eq!(
        m2,
        ClientMessage::Update {
            request: RequestId(2),
            key: lamp(),
            properties: props.clone()
        }
    );
    assert_eq!(
        m3,
        ClientMessage::Emit {
            request: RequestId(3),
            key: lamp(),
            event: props.clone()
        }
    );
    assert_eq!(
        m4,
        ClientMessage::SetOffline {
            request: RequestId(4),
            key: lamp()
        }
    );
    assert_eq!(
        m5,
        ClientMessage::Remove {
            request: RequestId(5),
            key: lamp()
        }
    );
    assert_eq!(
        m6,
        ClientMessage::Call {
            request: RequestId(6),
            key: lamp(),
            method: "set".parse().unwrap(),
            args: props,
            timeout: Some(Duration::from_secs(2)),
        }
    );
}

#[test]
fn subscribe_and_unsubscribe_share_the_counter_with_requests() {
    let mut core = welcomed();
    let (id, message) = core.subscribe(Query::ALL, 1, "sub");
    // the subscription takes ID 1, its request ID 2
    assert_eq!(id, SubscriptionId(1));
    assert_eq!(
        message,
        ClientMessage::Subscribe {
            request: RequestId(2),
            subscription: SubscriptionId(1),
            query: Query::ALL
        }
    );
    let message = core.unsubscribe(id, 2);
    assert_eq!(
        message,
        ClientMessage::Unsubscribe {
            request: RequestId(3),
            subscription: SubscriptionId(1)
        }
    );
    let (id2, _) = core.subscribe(Query::ALL, 3, "sub2");
    assert_eq!(id2, SubscriptionId(4));
}

#[test]
fn ret_builds_a_return() {
    let mut core = welcomed();
    assert_eq!(
        core.ret(CallId(3), Err(ProviderError::UnknownMethod)),
        ClientMessage::Return {
            call: CallId(3),
            result: Err(ProviderError::UnknownMethod)
        }
    );
}

#[test]
fn done_returns_the_route_of_each_plain_request() {
    let mut core = welcomed();
    let m1 = core.update(lamp(), Value::Null, 11);
    let m2 = core.emit(lamp(), Value::Null, 12);
    let m3 = core.set_offline(lamp(), 13);
    assert_eq!(done_route(&mut core, done(request_id(&m3).0, Ok(()))).0, 13);
    assert_eq!(
        done_route(
            &mut core,
            done(request_id(&m1).0, Err(OpError::NotProvider))
        ),
        (11, Err(OpError::NotProvider))
    );
    assert_eq!(done_route(&mut core, done(request_id(&m2).0, Ok(()))).0, 12);
}

#[test]
fn reply_returns_the_route_of_a_call() {
    let mut core = welcomed();
    let message = core.call(lamp(), "set".parse().unwrap(), Value::Null, None, 21);
    let event = core
        .receive(ServerMessage::Reply {
            request: request_id(&message),
            result: Ok(Value::Bool(true)),
        })
        .unwrap();
    assert!(matches!(
        event,
        Event::Reply {
            route: 21,
            result: Ok(Value::Bool(true))
        }
    ));
}

#[test]
fn answers_are_consumed_once() {
    let mut core = welcomed();
    let message = core.update(lamp(), Value::Null, 1);
    let answer = done(request_id(&message).0, Ok(()));
    finish(&mut core, answer.clone());
    assert_eq!(
        core.receive(answer).err(),
        Some(ProtocolError::UnknownRequest(request_id(&message)))
    );
}

#[test]
fn unknown_request_is_a_protocol_error() {
    let mut core = welcomed();
    assert_eq!(
        core.receive(done(99, Ok(()))).err(),
        Some(ProtocolError::UnknownRequest(RequestId(99)))
    );
    let reply = ServerMessage::Reply {
        request: RequestId(98),
        result: Ok(Value::Null),
    };
    assert_eq!(
        core.receive(reply).err(),
        Some(ProtocolError::UnknownRequest(RequestId(98)))
    );
}

#[test]
fn wrong_kind_of_answer_is_a_protocol_error_and_keeps_the_request() {
    let mut core = welcomed();
    let update = core.update(lamp(), Value::Null, 1);
    let call = core.call(lamp(), "set".parse().unwrap(), Value::Null, None, 2);
    let reply_to_update = ServerMessage::Reply {
        request: request_id(&update),
        result: Ok(Value::Null),
    };
    assert_eq!(
        core.receive(reply_to_update).err(),
        Some(ProtocolError::UnexpectedAnswer {
            request: request_id(&update),
            expected: ExpectedAnswer::Done
        })
    );
    assert_eq!(
        core.receive(done(request_id(&call).0, Ok(()))).err(),
        Some(ProtocolError::UnexpectedAnswer {
            request: request_id(&call),
            expected: ExpectedAnswer::Reply
        })
    );
    // both are still pending
    assert_eq!(
        done_route(&mut core, done(request_id(&update).0, Ok(()))).0,
        1
    );
    let event = core
        .receive(ServerMessage::Reply {
            request: request_id(&call),
            result: Ok(Value::Null),
        })
        .unwrap();
    assert!(matches!(event, Event::Reply { route: 2, .. }));
}

#[test]
fn successful_provide_enters_the_table() {
    let mut core = welcomed();
    let request = provide(&mut core, 1, "lamp");
    // not served before the Done
    assert_eq!(
        core.receive(invoke()).err(),
        Some(ProtocolError::UnknownInstance(lamp()))
    );
    finish(
        &mut core,
        ServerMessage::Done {
            request,
            result: Ok(()),
        },
    );
    match core.receive(invoke()).unwrap() {
        Event::Invoke {
            provided,
            call,
            key,
            method,
            ..
        } => {
            assert_eq!(*provided, "lamp");
            assert_eq!(call, CallId(3));
            assert_eq!(key, lamp());
            assert_eq!(method, "set".parse().unwrap());
        }
        _ => panic!("expected Invoke"),
    }
}

#[test]
fn failed_provide_is_dropped() {
    let mut core = welcomed();
    let request = provide(&mut core, 1, "lamp");
    let (route, result) = done_route(
        &mut core,
        ServerMessage::Done {
            request,
            result: Err(OpError::ProvidedByOther),
        },
    );
    assert_eq!((route, result), (1, Err(OpError::ProvidedByOther)));
    assert_eq!(
        core.receive(invoke()).err(),
        Some(ProtocolError::UnknownInstance(lamp()))
    );
}

#[test]
fn provide_replaces_an_existing_entry() {
    let mut core = welcomed();
    provided_lamp(&mut core, "old");
    provided_lamp(&mut core, "new");
    match core.receive(invoke()).unwrap() {
        Event::Invoke { provided, .. } => assert_eq!(*provided, "new"),
        _ => panic!("expected Invoke"),
    }
}

#[test]
fn successful_remove_leaves_the_table_but_a_failed_one_does_not() {
    let mut core = welcomed();
    provided_lamp(&mut core, "lamp");
    let failed = core.remove(lamp(), 1);
    finish(
        &mut core,
        done(request_id(&failed).0, Err(OpError::NotFound)),
    );
    assert!(matches!(core.receive(invoke()), Ok(Event::Invoke { .. })));

    let removed = core.remove(lamp(), 2);
    assert_eq!(
        done_route(&mut core, done(request_id(&removed).0, Ok(()))).0,
        2
    );
    assert_eq!(
        core.receive(invoke()).err(),
        Some(ProtocolError::UnknownInstance(lamp()))
    );
}

#[test]
fn set_offline_keeps_the_table() {
    let mut core = welcomed();
    provided_lamp(&mut core, "lamp");
    let message = core.set_offline(lamp(), 1);
    finish(&mut core, done(request_id(&message).0, Ok(())));
    assert!(matches!(core.receive(invoke()), Ok(Event::Invoke { .. })));
}

#[test]
fn revoked_takes_the_entry_out_and_returns_it() {
    let mut core = welcomed();
    provided_lamp(&mut core, "lamp");
    let event = core
        .receive(ServerMessage::Revoked {
            key: lamp(),
            by: name("usurper"),
        })
        .unwrap();
    match event {
        Event::Revoked { provided, key, by } => {
            assert_eq!(provided, "lamp");
            assert_eq!(key, lamp());
            assert_eq!(by, name("usurper"));
        }
        _ => panic!("expected Revoked"),
    }
    assert_eq!(
        core.receive(invoke()).err(),
        Some(ProtocolError::UnknownInstance(lamp()))
    );
}

#[test]
fn revoked_for_an_unknown_key_is_a_protocol_error() {
    let mut core = welcomed();
    let revoked = ServerMessage::Revoked {
        key: lamp(),
        by: name("usurper"),
    };
    assert_eq!(
        core.receive(revoked).err(),
        Some(ProtocolError::UnknownInstance(lamp()))
    );
}

#[test]
fn subscription_routes_snapshot_and_change() {
    let mut core = welcomed();
    let (id, _) = core.subscribe(Query::ALL, 1, "sub");
    let instances = vec![InstanceEntry {
        key: lamp(),
        instance: instance(),
    }];
    let event = core
        .receive(ServerMessage::Snapshot {
            subscription: id,
            instances: instances.clone(),
        })
        .unwrap();
    match event {
        Event::Snapshot {
            subscription,
            id: got,
            instances: got_instances,
        } => {
            assert_eq!(*subscription, "sub");
            assert_eq!(got, id);
            assert_eq!(got_instances, instances);
        }
        _ => panic!("expected Snapshot"),
    }
    let event = core
        .receive(ServerMessage::Change {
            subscription: id,
            change: change(),
        })
        .unwrap();
    match event {
        Event::Change {
            subscription,
            id: got,
            change: got_change,
        } => {
            assert_eq!(*subscription, "sub");
            assert_eq!(got, id);
            assert_eq!(got_change, change());
        }
        _ => panic!("expected Change"),
    }
}

#[test]
fn successful_subscribe_keeps_the_subscription() {
    let mut core = welcomed();
    let (id, message) = core.subscribe(Query::ALL, 1, "sub");
    assert_eq!(
        done_route(&mut core, done(request_id(&message).0, Ok(()))).0,
        1
    );
    let change = ServerMessage::Change {
        subscription: id,
        change: change(),
    };
    assert!(matches!(core.receive(change), Ok(Event::Change { .. })));
}

#[test]
fn failed_subscribe_removes_the_subscription() {
    let mut core = welcomed();
    let (id, message) = core.subscribe(Query::ALL, 1, "sub");
    finish(
        &mut core,
        done(request_id(&message).0, Err(OpError::DuplicateSubscription)),
    );
    let change = ServerMessage::Change {
        subscription: id,
        change: change(),
    };
    assert_eq!(
        core.receive(change).err(),
        Some(ProtocolError::UnknownSubscription(id))
    );
}

#[test]
fn unsubscribe_keeps_routing_until_its_done() {
    let mut core = welcomed();
    let (id, _) = core.subscribe(Query::ALL, 1, "sub");
    let message = core.unsubscribe(id, 2);
    // a change the server sent before handling the Unsubscribe
    let change = ServerMessage::Change {
        subscription: id,
        change: change(),
    };
    assert!(matches!(
        core.receive(change.clone()),
        Ok(Event::Change { .. })
    ));
    assert_eq!(
        done_route(&mut core, done(request_id(&message).0, Ok(()))).0,
        2
    );
    assert_eq!(
        core.receive(change).err(),
        Some(ProtocolError::UnknownSubscription(id))
    );
}

#[test]
fn a_failed_unsubscribe_also_removes_the_subscription() {
    let mut core = welcomed();
    let (id, _) = core.subscribe(Query::ALL, 1, "sub");
    let message = core.unsubscribe(id, 2);
    let result = Err(OpError::UnknownSubscription);
    assert_eq!(
        done_route(&mut core, done(request_id(&message).0, result.clone())).1,
        result
    );
    let snapshot = ServerMessage::Snapshot {
        subscription: id,
        instances: vec![],
    };
    assert_eq!(
        core.receive(snapshot).err(),
        Some(ProtocolError::UnknownSubscription(id))
    );
}

#[test]
fn unknown_subscription_is_a_protocol_error() {
    let mut core = welcomed();
    let snapshot = ServerMessage::Snapshot {
        subscription: SubscriptionId(5),
        instances: vec![],
    };
    assert_eq!(
        core.receive(snapshot).err(),
        Some(ProtocolError::UnknownSubscription(SubscriptionId(5)))
    );
    let change = ServerMessage::Change {
        subscription: SubscriptionId(5),
        change: change(),
    };
    assert_eq!(
        core.receive(change).err(),
        Some(ProtocolError::UnknownSubscription(SubscriptionId(5)))
    );
}

#[test]
fn disconnected_returns_everything_held() {
    let mut core = welcomed();
    provided_lamp(&mut core, "table");
    let (_, sub_request) = core.subscribe(Query::ALL, 1, "sub");
    let _ = sub_request;
    core.update(lamp(), Value::Null, 2);
    core.call(lamp(), "set".parse().unwrap(), Value::Null, None, 3);
    core.provide(key("desk", "tanuki.on_off"), Value::Null, 4, "pending");

    let mut gone = core.disconnected();
    gone.requests.sort_unstable();
    gone.provided.sort_unstable();
    assert_eq!(gone.requests, vec![1, 2, 3, 4]);
    assert_eq!(gone.subscriptions, vec!["sub"]);
    assert_eq!(gone.provided, vec!["pending", "table"]);
}

#[test]
fn set_online_sends_provide_and_keeps_the_table_entry() {
    let mut core = welcomed();
    provided_lamp(&mut core, "lamp");

    let message = core.set_online(lamp(), Value::Null, 5).unwrap();
    assert!(matches!(message, ClientMessage::Provide { .. }));
    // its Done is a plain answer
    assert_eq!(
        done_route(&mut core, done(request_id(&message).0, Ok(()))).0,
        5
    );
    assert!(matches!(
        core.receive(invoke()).unwrap(),
        Event::Invoke {
            provided: &"lamp",
            ..
        }
    ));

    // and a failed one changes nothing either
    let message = core.set_online(lamp(), Value::Null, 6).unwrap();
    let failed = done(request_id(&message).0, Err(OpError::ProvidedByOther));
    assert_eq!(done_route(&mut core, failed).0, 6);
    assert!(matches!(
        core.receive(invoke()).unwrap(),
        Event::Invoke { .. }
    ));
}

#[test]
fn set_online_for_an_unprovided_instance_registers_nothing() {
    let mut core = welcomed();
    assert_eq!(
        core.set_online(lamp(), Value::Null, 5).err(),
        Some(crate::NotProvided(lamp()))
    );
    let held = core.disconnected();
    assert!(held.requests.is_empty());
}
