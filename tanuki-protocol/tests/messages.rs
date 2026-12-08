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
        to_value(&provide).unwrap(),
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
            ("timeout_ms", 1500.into()),
        ]),
    )]);
    let call: ClientMessage = from_value(&call_value).unwrap();
    let ClientMessage::Call {
        timeout, method, ..
    } = call
    else {
        panic!("{call:?}")
    };
    assert_eq!(timeout, Some(Duration::from_millis(1500)));
    assert_eq!(method.as_str(), "set");

    let subscribe: ClientMessage = from_value(&map([(
        "subscribe",
        map([("request", 2.into()), ("subscription", 1.into())]),
    )]))
    .unwrap();
    assert!(matches!(
        subscribe,
        ClientMessage::Subscribe { query, .. } if query == Query::ALL
    ));

    let hello: Handshake =
        from_value(&map([("hello", map([("client", "phone".into())]))])).unwrap();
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
        to_value(&done).unwrap(),
        map([(
            "done",
            map([
                ("request", 3.into()),
                ("result", map([("Err", "not_provider".into())])),
            ])
        )])
    );

    let reply = ServerMessage::Reply {
        request: RequestId(4),
        result: Err(CallError::InvalidArguments("missing field `on`".into())),
    };
    assert_eq!(
        to_value(&reply).unwrap(),
        map([(
            "reply",
            map([
                ("request", 4.into()),
                (
                    "result",
                    map([(
                        "Err",
                        map([("invalid_arguments", "missing field `on`".into())])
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
fn messagepack_rejects_trailing_bytes() {
    let mut bytes = encode_messagepack(&Handshake::Hello {
        client: "x".parse().unwrap(),
    })
    .unwrap();
    bytes.push(0xc0);
    assert!(matches!(
        decode_messagepack::<Handshake>(&bytes),
        Err(CodecError::MessagePackTrailingBytes)
    ));
}
