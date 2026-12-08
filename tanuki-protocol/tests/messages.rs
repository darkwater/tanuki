use std::{collections::BTreeMap, time::Duration};

use tanuki_protocol::*;

fn key() -> InstanceKey {
    InstanceKey {
        entity: "living_room.ceiling_lamp".parse().unwrap(),
        interface: "tanuki.on_off".parse().unwrap(),
    }
}

fn map<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Map(BTreeMap::from(entries.map(|(k, v)| (k.to_owned(), v))))
}

fn key_value() -> Value {
    map([
        ("entity", "living_room.ceiling_lamp".into()),
        ("interface", "tanuki.on_off".into()),
    ])
}

/// `to_value` shows exactly the MessagePack shape of a message.
#[test]
fn client_messages_are_externally_tagged_maps() {
    let provide = ClientMessage::Provide {
        request: RequestId(1),
        key: key(),
        properties: [("on", Value::Bool(true))].into_iter().collect(),
    };
    assert_eq!(
        provide.to_value(),
        map([(
            "provide",
            map([
                ("request", 1.into()),
                ("key", key_value()),
                ("properties", map([("on", true.into())])),
            ])
        )])
    );
}

#[test]
fn hand_built_messages_decode() {
    let call_value = map([(
        "call",
        map([
            ("request", 7.into()),
            (
                "key",
                map([
                    ("entity", "desk".into()),
                    ("interface", "tanuki.on_off".into()),
                ]),
            ),
            ("method", "set".into()),
            ("args", map([("on", false.into())])),
            (
                "timeout",
                Value::Duration(SignedDuration::from_millis(1500)),
            ),
        ]),
    )]);
    let call: ClientMessage = ClientMessage::from_value(call_value).unwrap();
    let ClientMessage::Call {
        timeout, method, ..
    } = call
    else {
        panic!("{call:?}")
    };
    assert_eq!(timeout, Some(Duration::from_millis(1500)));
    assert_eq!(method.as_str(), "set");

    let subscribe = ClientMessage::from_value(map([(
        "subscribe",
        map([("request", 2.into()), ("subscription", 1.into())]),
    )]))
    .unwrap();
    assert!(matches!(
        subscribe,
        ClientMessage::Subscribe { query, .. } if query == Query::ALL
    ));

    let hello = Handshake::from_value(map([("hello", map([("client", "phone".into())]))])).unwrap();
    assert_eq!(
        hello,
        Handshake::Hello {
            client: "phone".parse().unwrap()
        }
    );
}

#[test]
fn results_and_errors_have_the_expected_shape() {
    let done = ServerMessage::Done {
        request: RequestId(3),
        result: Err(OpError::NotProvider),
    };
    assert_eq!(
        done.to_value(),
        map([(
            "done",
            map([
                ("request", 3.into()),
                ("result", map([("err", "not-provider".into())])),
            ])
        )])
    );

    let reply = ServerMessage::Reply {
        request: RequestId(4),
        result: Err(RemoteError::InvalidArguments("missing field `on`".into())),
    };
    assert_eq!(
        reply.to_value(),
        map([(
            "reply",
            map([
                ("request", 4.into()),
                (
                    "result",
                    map([(
                        "err",
                        map([("invalid-arguments", "missing field `on`".into())])
                    )])
                ),
            ])
        )])
    );
}

#[test]
fn messagepack_keeps_bytes_nested_in_messages() {
    let clipboard: Value = [("content", Value::Bytes(vec![0x89, b'P', b'N', b'G']))]
        .into_iter()
        .collect();
    let change = ServerMessage::Change {
        subscription: SubscriptionId(1),
        change: Change::Instance {
            key: key(),
            instance: Instance {
                properties: clipboard,
                updated_at: "2026-12-07T12:00:00Z".parse().unwrap(),
                provider: Provider::Online {
                    client: "desktop".parse().unwrap(),
                    session: SessionId(9),
                },
            },
        },
    };
    let bytes = encode_messagepack(&change).unwrap();
    assert_eq!(decode_messagepack::<ServerMessage>(&bytes).unwrap(), change);
}

#[test]
fn call_timeouts_are_durations() {
    let call = ClientMessage::Call {
        request: RequestId(7),
        key: key(),
        method: "set".parse().unwrap(),
        args: Value::Null,
        timeout: Some(Duration::from_millis(1500)),
    };
    let Value::Map(outer) = call.to_value() else {
        panic!("not a map");
    };
    let Value::Map(fields) = &outer["call"] else {
        panic!("not a map");
    };
    assert_eq!(
        fields["timeout"],
        Value::Duration(SignedDuration::from_millis(1500))
    );
    assert_eq!(ClientMessage::from_value(call.to_value()).unwrap(), call);

    // Without a timeout it is null, and may also be left out.
    let call = ClientMessage::Call {
        request: RequestId(7),
        key: key(),
        method: "set".parse().unwrap(),
        args: Value::Null,
        timeout: None,
    };
    assert_eq!(ClientMessage::from_value(call.to_value()).unwrap(), call);
}

#[test]
fn provider_errors_map_onto_remote_errors() {
    assert_eq!(
        RemoteError::from(ProviderError::UnknownMethod),
        RemoteError::UnknownMethod
    );
    assert_eq!(
        RemoteError::from(ProviderError::InvalidArguments("no `on`".into())),
        RemoteError::InvalidArguments("no `on`".into())
    );
    assert_eq!(
        RemoteError::from(ProviderError::TooLarge),
        RemoteError::TooLarge
    );
}

#[test]
fn return_and_reply_carry_results_by_origin() {
    let ret = ClientMessage::Return {
        call: CallId(5),
        result: Err(ProviderError::InvalidArguments("x".into())),
    };
    assert_eq!(
        ret.to_value(),
        map([(
            "return",
            map([
                ("call", 5.into()),
                (
                    "result",
                    map([("err", map([("invalid-arguments", "x".into())]))])
                ),
            ])
        )])
    );
    assert_eq!(ClientMessage::from_value(ret.to_value()).unwrap(), ret);

    let since: Timestamp = "2026-12-07T12:00:00Z".parse().unwrap();
    let reply = ServerMessage::Reply {
        request: RequestId(4),
        result: Err(RemoteError::ProviderOffline { since }),
    };
    assert_eq!(
        reply.to_value(),
        map([(
            "reply",
            map([
                ("request", 4.into()),
                (
                    "result",
                    map([(
                        "err",
                        map([(
                            "provider-offline",
                            map([("since", Value::Timestamp(since))])
                        )])
                    )])
                ),
            ])
        )])
    );
    assert_eq!(ServerMessage::from_value(reply.to_value()).unwrap(), reply);

    // A provider can't claim the server's errors: they are not `ProviderError`s.
    let forged = map([(
        "return",
        map([
            ("call", 5.into()),
            ("result", map([("err", "timeout".into())])),
        ]),
    )]);
    assert!(ClientMessage::from_value(forged).is_err());
}
