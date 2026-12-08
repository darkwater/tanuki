use alloc::vec;
use core::time::Duration;

use tanuki_protocol::{
    CallId, ClientMessage, ClientName, Handshake, InstanceKey, MAX_FRAME, OpError, ProviderError,
    Query, RequestId, ServerMessage, SessionId, Value, decode_messagepack, encode_messagepack,
};

use crate::{ClientCore, Event, FrameError, ProtocolError, ReceiveError, Routes};

struct TestRoutes;

impl Routes for TestRoutes {
    type Request = u32;
    type Subscription = &'static str;
    type Provided = &'static str;
}

type Core = ClientCore<TestRoutes>;

fn lamp() -> InstanceKey {
    InstanceKey {
        entity: "living-room.ceiling-lamp".parse().unwrap(),
        interface: "tanuki.on_off".parse().unwrap(),
    }
}

fn name(n: &str) -> ClientName {
    n.parse().unwrap()
}

fn server(message: &ServerMessage) -> alloc::vec::Vec<u8> {
    encode_messagepack(message).unwrap()
}

fn welcomed() -> Core {
    let (mut core, _) = Core::new(name("test")).unwrap();
    let frame = server(&ServerMessage::Welcome {
        session: SessionId(7),
    });
    assert!(matches!(
        core.receive(&frame).unwrap(),
        Event::Welcome { .. }
    ));
    core
}

fn huge() -> Value {
    Value::Bytes(vec![0; MAX_FRAME])
}

fn client(frame: &[u8]) -> ClientMessage {
    decode_messagepack(frame).unwrap()
}

#[test]
fn hello_round_trip() {
    let (mut core, hello) = Core::new(name("test")).unwrap();
    assert_eq!(
        decode_messagepack::<Handshake>(&hello).unwrap(),
        Handshake::Hello {
            client: name("test")
        }
    );
    assert_eq!(core.session(), None);
    let frame = server(&ServerMessage::Welcome {
        session: SessionId(7),
    });
    assert!(matches!(
        core.receive(&frame).unwrap(),
        Event::Welcome {
            session: SessionId(7)
        }
    ));
    assert_eq!(core.session(), Some(SessionId(7)));
}

#[test]
fn a_request_is_a_frame_the_server_decoder_accepts() {
    let mut core = welcomed();
    let frame = core.update(lamp(), Value::Null, 1).unwrap();
    assert!(matches!(
        client(&frame),
        ClientMessage::Update {
            request: RequestId(1),
            ..
        }
    ));
    let frame = core
        .call(
            lamp(),
            "set".parse().unwrap(),
            Value::Null,
            Some(Duration::from_secs(1)),
            2,
        )
        .unwrap();
    assert!(matches!(client(&frame), ClientMessage::Call { .. }));
}

#[test]
fn receive_decodes_and_delegates() {
    let mut core = welcomed();
    let frame = core.update(lamp(), Value::Null, 9).unwrap();
    let ClientMessage::Update { request, .. } = client(&frame) else {
        panic!("expected Update");
    };
    let answer = server(&ServerMessage::Done {
        request,
        result: Err(OpError::NotFound),
    });
    assert!(matches!(
        core.receive(&answer).unwrap(),
        Event::Done {
            route: 9,
            result: Err(OpError::NotFound)
        }
    ));
}

#[test]
fn protocol_errors_pass_through() {
    let mut core = welcomed();
    let answer = server(&ServerMessage::Done {
        request: RequestId(99),
        result: Ok(()),
    });
    assert!(matches!(
        core.receive(&answer).err(),
        Some(ReceiveError::Protocol(ProtocolError::UnknownRequest(_)))
    ));
}

#[test]
fn a_decode_error_leaves_the_state_unchanged() {
    let (mut core, _) = Core::new(name("test")).unwrap();
    assert!(matches!(
        core.receive(&[0xc1]).err(),
        Some(ReceiveError::Decode(_))
    ));
    assert_eq!(core.session(), None);
    let frame = server(&ServerMessage::Welcome {
        session: SessionId(1),
    });
    assert!(core.receive(&frame).is_ok());
}

#[test]
fn a_too_large_request_is_rolled_back() {
    let mut core = welcomed();
    let error = core.update(lamp(), huge(), 1).err();
    assert!(matches!(error, Some(FrameError::TooLarge { size }) if size > MAX_FRAME));
    let error = core.provide(lamp(), huge(), 2, "lamp").err();
    assert!(matches!(error, Some(FrameError::TooLarge { .. })));
    // not provided either
    assert!(core.messages().set_online(lamp(), Value::Null, 3).is_err());
    let held = core.disconnected();
    assert!(held.requests.is_empty());
    assert!(held.provided.is_empty());
}

#[test]
fn provide_all_is_all_or_nothing() {
    let mut core = welcomed();
    let other = InstanceKey {
        interface: "tanuki.light".parse().unwrap(),
        ..lamp()
    };
    let error = core
        .provide_all([
            (lamp(), Value::Null, 1, "lamp"),
            (other.clone(), huge(), 2, "light"),
        ])
        .err();
    assert!(matches!(error, Some(FrameError::TooLarge { .. })));
    let held = core.disconnected();
    assert!(held.requests.is_empty());
    assert!(held.provided.is_empty());

    let mut core = welcomed();
    let frames = core
        .provide_all([
            (lamp(), Value::Null, 1, "lamp"),
            (other, Value::Null, 2, "light"),
        ])
        .unwrap();
    assert_eq!(frames.len(), 2);
    let held = core.disconnected();
    assert_eq!(held.requests.len(), 2);
    assert_eq!(held.provided.len(), 2);
}

#[test]
fn rolling_back_a_subscribe_removes_its_subscription() {
    let mut core = welcomed();
    // a query can't be made huge, so check the rollback itself through the
    // message layer
    let (_, message) = core.messages().subscribe(Query::ALL, 1, "watch");
    let ClientMessage::Subscribe { request, .. } = message else {
        panic!("expected Subscribe");
    };
    core.messages().rollback(request);
    let held = core.disconnected();
    assert!(held.requests.is_empty());
    assert!(held.subscriptions.is_empty());

    // and the frame-level subscribe works normally
    let mut core = welcomed();
    let (id, frame) = core.subscribe(Query::ALL, 1, "watch").unwrap();
    assert!(
        matches!(client(&frame), ClientMessage::Subscribe { subscription, .. } if subscription == id)
    );
}

#[test]
fn ret_replaces_a_too_large_result() {
    let mut core = welcomed();
    let returned = core.ret(CallId(3), Ok(huge()));
    assert!(matches!(
        returned.replaced,
        Some(FrameError::TooLarge { .. })
    ));
    assert_eq!(
        client(&returned.frame),
        ClientMessage::Return {
            call: CallId(3),
            result: Err(ProviderError::TooLarge)
        }
    );

    let returned = core.ret(CallId(4), Ok(Value::Null));
    assert!(returned.replaced.is_none());
    assert_eq!(
        client(&returned.frame),
        ClientMessage::Return {
            call: CallId(4),
            result: Ok(Value::Null)
        }
    );
}

#[test]
fn set_online_frames_provide_and_keeps_the_entry() {
    let mut core = welcomed();
    let frame = core.provide(lamp(), Value::Null, 1, "lamp").unwrap();
    let ClientMessage::Provide { request, .. } = client(&frame) else {
        panic!("expected Provide");
    };
    let done = server(&ServerMessage::Done {
        request,
        result: Ok(()),
    });
    assert!(core.receive(&done).is_ok());

    let frame = core.set_online(lamp(), Value::Null, 2).unwrap();
    assert!(matches!(client(&frame), ClientMessage::Provide { .. }));
    let invoke = server(&ServerMessage::Invoke {
        call: CallId(1),
        key: lamp(),
        method: "set".parse().unwrap(),
        args: Value::Null,
    });
    assert!(matches!(
        core.receive(&invoke).unwrap(),
        Event::Invoke {
            provided: &"lamp",
            ..
        }
    ));
}

#[test]
fn set_online_without_an_entry_is_an_error() {
    let mut core = welcomed();
    assert!(matches!(
        core.set_online(lamp(), Value::Null, 1).err(),
        Some(FrameError::NotProvided(_))
    ));
    assert!(core.disconnected().requests.is_empty());
}
