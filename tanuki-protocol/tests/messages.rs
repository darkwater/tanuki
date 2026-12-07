use std::time::Duration;

use serde_json::json;
use tanuki_protocol::*;

fn key() -> InstanceKey {
    InstanceKey {
        entity: "living_room.ceiling_lamp".parse().unwrap(),
        interface: "tanuki.on_off".parse().unwrap(),
    }
}

fn to_json<T: serde::Serialize>(message: &T) -> serde_json::Value {
    serde_json::from_str(&encode_json(message).unwrap()).unwrap()
}

#[test]
fn client_messages_are_externally_tagged_json() {
    let provide = ClientMessage::Provide {
        request: RequestId(1),
        key: key(),
        properties: [("on", Value::Bool(true))].into_iter().collect(),
    };
    assert_eq!(
        to_json(&provide),
        json!({"provide": {
            "request": 1,
            "key": {"entity": "living_room.ceiling_lamp", "interface": "tanuki.on_off"},
            "properties": {"on": true},
        }})
    );
}

#[test]
fn hand_written_json_decodes() {
    let call: ClientMessage = decode_json(
        r#"{"call": {"request": 7, "key": {"entity": "desk", "interface": "tanuki.on_off"},
            "method": "set", "args": {"on": false}, "timeout_ms": 1500}}"#,
    )
    .unwrap();
    let ClientMessage::Call {
        timeout, method, ..
    } = call
    else {
        panic!("{call:?}")
    };
    assert_eq!(timeout, Some(Duration::from_millis(1500)));
    assert_eq!(method.as_str(), "set");

    let subscribe: ClientMessage =
        decode_json(r#"{"subscribe": {"request": 2, "subscription": 1}}"#).unwrap();
    assert!(matches!(
        subscribe,
        ClientMessage::Subscribe { query, .. } if query == Query::ALL
    ));

    let hello: Handshake = decode_json(r#"{"hello": {"client": "phone"}}"#).unwrap();
    assert_eq!(
        hello,
        Handshake::Hello {
            client: "phone".parse().unwrap()
        }
    );
}

#[test]
fn results_and_errors_have_readable_json() {
    let done = ServerMessage::Done {
        request: RequestId(3),
        result: Err(OpError::NotProvider),
    };
    assert_eq!(
        to_json(&done),
        json!({"done": {"request": 3, "result": {"Err": "not_provider"}}})
    );

    let reply = ServerMessage::Reply {
        request: RequestId(4),
        result: Err(CallError::InvalidArguments("missing field `on`".into())),
    };
    assert_eq!(
        to_json(&reply),
        json!({"reply": {"request": 4, "result": {"Err": {"invalid_arguments": "missing field `on`"}}}})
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
    // And JSON carries the same value with tagged base64.
    assert_eq!(
        decode_json::<ServerMessage>(&encode_json(&change).unwrap()).unwrap(),
        change
    );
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
