//! End-to-end: pushing over HTTP against the real server, watched over the
//! WebSocket.

use std::{net::SocketAddr, time::Duration};

use futures_util::{SinkExt, StreamExt};
use tanuki_protocol::{
    Change, ClientMessage, Handshake, Instance, InstanceKey, Provider, Query, RequestId,
    ServerMessage, SubscriptionId, Value, decode_messagepack, encode_messagepack,
};
use tanukid::ws::Config;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

const WAIT: Duration = Duration::from_secs(5);

async fn start() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(tanukid::serve(
        listener,
        Duration::from_secs(30),
        Config::default(),
    ));
    address
}

struct Response {
    status: u16,
    head: String,
    body: String,
}

/// A minimal HTTP/1.1 client: one request per connection.
async fn request(
    address: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Response {
    let mut head =
        format!("{method} {target} HTTP/1.1\r\nhost: {address}\r\nconnection: close\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!("content-length: {}\r\n\r\n", body.len()));
    let mut stream = TcpStream::connect(address).await.unwrap();
    // The server may answer (413) before reading everything.
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let mut raw = Vec::new();
    let _ = timeout(WAIT, stream.read_to_end(&mut raw))
        .await
        .expect("timed out waiting for the response");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect("no response head");
    let status = head
        .strip_prefix("HTTP/1.1 ")
        .and_then(|rest| rest.get(..3))
        .and_then(|code| code.parse().ok())
        .expect("no status");
    Response {
        status,
        head: head.into(),
        body: body.into(),
    }
}

async fn push_with(
    address: SocketAddr,
    target: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Response {
    let mut all = vec![("content-type", "application/json")];
    all.extend_from_slice(headers);
    request(address, "PUT", target, &all, body.as_bytes()).await
}

const TARGET: &str = "/entities/phone/tanuki.battery";

struct Watcher {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
}

impl Watcher {
    async fn start(address: SocketAddr) -> Self {
        let mut socket = connect_async(format!("ws://{address}/ws")).await.unwrap().0;
        let hello = Handshake::Hello {
            client: "watcher".parse().unwrap(),
        };
        socket
            .send(Message::Binary(encode_messagepack(&hello).unwrap().into()))
            .await
            .unwrap();
        let mut watcher = Self { socket };
        assert!(matches!(
            watcher.recv().await,
            ServerMessage::Welcome { .. }
        ));
        let subscribe = ClientMessage::Subscribe {
            request: RequestId(1),
            subscription: SubscriptionId(1),
            query: Query::ALL,
        };
        watcher
            .socket
            .send(Message::Binary(
                encode_messagepack(&subscribe).unwrap().into(),
            ))
            .await
            .unwrap();
        assert!(matches!(
            watcher.recv().await,
            ServerMessage::Snapshot { .. }
        ));
        assert!(matches!(watcher.recv().await, ServerMessage::Done { .. }));
        watcher
    }

    async fn recv(&mut self) -> ServerMessage {
        loop {
            let frame = timeout(WAIT, self.socket.next())
                .await
                .expect("timed out waiting for a message")
                .expect("connection ended")
                .expect("socket error");
            match frame {
                Message::Binary(bytes) => return decode_messagepack(&bytes).unwrap(),
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("unexpected frame {other:?}"),
            }
        }
    }

    async fn next_instance(&mut self) -> (InstanceKey, Instance) {
        let ServerMessage::Change {
            change: Change::Instance { key, instance },
            ..
        } = self.recv().await
        else {
            panic!("expected an instance change");
        };
        (key, instance)
    }
}

fn map<const N: usize>(entries: [(&str, Value); N]) -> Value {
    entries.into_iter().collect()
}

#[tokio::test]
async fn a_push_is_204_and_subscribers_see_a_pushed_instance() {
    let address = start().await;
    let mut watcher = Watcher::start(address).await;

    let response = push_with(
        address,
        TARGET,
        &[("tanuki-client", "phone cron")],
        r#"{"level": 80}"#,
    )
    .await;
    assert_eq!(response.status, 204);

    let (key, instance) = watcher.next_instance().await;
    assert_eq!(key.to_string(), "phone tanuki.battery");
    assert_eq!(instance.properties, map([("level", Value::Int(80))]));
    assert_eq!(
        instance.provider,
        Provider::Pushed {
            client: "phone cron".parse().unwrap()
        }
    );
}

#[tokio::test]
async fn the_client_name_may_come_from_the_query_or_both_when_equal() {
    let address = start().await;
    let mut watcher = Watcher::start(address).await;

    let response = push_with(address, &format!("{TARGET}?client=curl"), &[], "{}").await;
    assert_eq!(response.status, 204);
    assert_eq!(
        watcher.next_instance().await.1.provider.client().as_str(),
        "curl"
    );

    let response = push_with(
        address,
        &format!("{TARGET}?client=curl"),
        &[("tanuki-client", "curl")],
        "{}",
    )
    .await;
    assert_eq!(response.status, 204);

    // The query parameter is percent-decoded.
    let response = push_with(
        address,
        &format!("{TARGET}?client=desk%20script"),
        &[],
        "{}",
    )
    .await;
    assert_eq!(response.status, 204);
    watcher.next_instance().await;
    assert_eq!(
        watcher.next_instance().await.1.provider.client().as_str(),
        "desk script"
    );
}

#[tokio::test]
async fn differing_or_missing_client_names_are_400() {
    let address = start().await;
    let response = push_with(
        address,
        &format!("{TARGET}?client=a"),
        &[("tanuki-client", "b")],
        "{}",
    )
    .await;
    assert_eq!(response.status, 400);
    assert!(response.body.contains("differ"), "{}", response.body);

    let response = push_with(address, TARGET, &[], "{}").await;
    assert_eq!(response.status, 400);
    assert!(
        response.body.contains("no client name"),
        "{}",
        response.body
    );

    let response = push_with(address, TARGET, &[("tanuki-client", "")], "{}").await;
    assert_eq!(response.status, 400);
}

#[tokio::test]
async fn invalid_entities_and_interfaces_are_400_with_a_reason() {
    let address = start().await;
    let headers = [("tanuki-client", "curl")];
    let response = push_with(
        address,
        "/entities/Bad%20Entity/tanuki.battery",
        &headers,
        "{}",
    )
    .await;
    assert_eq!(response.status, 400);
    assert!(
        response.body.contains("invalid entity"),
        "{}",
        response.body
    );

    let response = push_with(address, "/entities/phone/not%20valid", &headers, "{}").await;
    assert_eq!(response.status, 400);
    assert!(
        response.body.contains("invalid interface"),
        "{}",
        response.body
    );
}

#[tokio::test]
async fn bad_json_and_bad_bytes_are_400() {
    let address = start().await;
    let headers = [("tanuki-client", "curl")];
    let response = push_with(address, TARGET, &headers, "{not json").await;
    assert_eq!(response.status, 400);
    assert!(
        response.body.contains("not valid JSON"),
        "{}",
        response.body
    );

    let response = push_with(address, TARGET, &headers, r#"{"data": {"$bytes": "***"}}"#).await;
    assert_eq!(response.status, 400);
    assert!(response.body.contains("base64"), "{}", response.body);
}

#[tokio::test]
async fn other_content_types_are_415_and_parameters_are_allowed() {
    let address = start().await;
    for headers in [
        vec![("tanuki-client", "curl"), ("content-type", "text/plain")],
        vec![("tanuki-client", "curl")],
    ] {
        let response = request(address, "PUT", TARGET, &headers, b"{}").await;
        assert_eq!(response.status, 415);
    }
    let response = request(
        address,
        "PUT",
        TARGET,
        &[
            ("tanuki-client", "curl"),
            ("content-type", "Application/JSON; charset=utf-8"),
        ],
        b"{}",
    )
    .await;
    assert_eq!(response.status, 204);
}

#[tokio::test]
async fn a_body_over_the_frame_limit_is_413() {
    let address = start().await;
    let big = format!(r#"{{"s": "{}"}}"#, "x".repeat(tanuki_protocol::MAX_FRAME));
    let response = push_with(address, TARGET, &[("tanuki-client", "curl")], &big).await;
    assert_eq!(response.status, 413);
}

#[tokio::test]
async fn json_maps_to_values_with_integers_and_bytes() {
    let address = start().await;
    let mut watcher = Watcher::start(address).await;
    let body = r#"{"i": 1, "f": 1.0, "big": 18446744073709551615, "n": null, "b": true,
                   "s": "x", "l": [1, 2.5], "o": {"k": 1}, "bytes": {"$bytes": "aGk="}}"#;
    let response = push_with(address, TARGET, &[("tanuki-client", "curl")], body).await;
    assert_eq!(response.status, 204);

    let (_, instance) = watcher.next_instance().await;
    assert_eq!(
        instance.properties,
        map([
            ("i", Value::Int(1)),
            ("f", Value::Float(1.0)),
            ("big", Value::Float(18_446_744_073_709_551_615.0)),
            ("n", Value::Null),
            ("b", Value::Bool(true)),
            ("s", "x".into()),
            ("l", Value::List(vec![Value::Int(1), Value::Float(2.5)])),
            ("o", map([("k", Value::Int(1))])),
            ("bytes", Value::Bytes(b"hi".to_vec())),
        ])
    );
}

#[tokio::test]
async fn other_methods_are_not_allowed() {
    let address = start().await;
    let response = request(address, "DELETE", TARGET, &[], b"").await;
    assert_eq!(response.status, 405);
}

fn parse(response: &Response) -> serde_json::Value {
    serde_json::from_str(&response.body).expect("the body is not JSON")
}

/// A push and a WebSocket provide, for the read tests.
async fn push_and_provide(address: SocketAddr) -> WebSocketStream<MaybeTlsStream<TcpStream>> {
    let response = push_with(
        address,
        TARGET,
        &[("tanuki-client", "phone-cron")],
        r#"{"level": 80, "charging": null}"#,
    )
    .await;
    assert_eq!(response.status, 204);

    let mut socket = connect_async(format!("ws://{address}/ws")).await.unwrap().0;
    let hello = Handshake::Hello {
        client: "lamp-driver".parse().unwrap(),
    };
    let send = |message: Vec<u8>| Message::Binary(message.into());
    socket
        .send(send(encode_messagepack(&hello).unwrap()))
        .await
        .unwrap();
    let provide = ClientMessage::Provide {
        request: RequestId(1),
        key: InstanceKey {
            entity: "lamp".parse().unwrap(),
            interface: "tanuki.on_off".parse().unwrap(),
        },
        properties: map([("on", Value::Bool(true))]),
    };
    socket
        .send(send(encode_messagepack(&provide).unwrap()))
        .await
        .unwrap();
    // Welcome, then Done for the provide.
    for _ in 0..2 {
        let frame = timeout(WAIT, socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(frame, Message::Binary(_)), "{frame:?}");
    }
    socket
}

#[tokio::test]
async fn reading_everything_nests_entity_interface_instance() {
    let address = start().await;
    let _socket = push_and_provide(address).await;

    let response = request(address, "GET", "/entities", &[], b"").await;
    assert_eq!(response.status, 200);
    let all = parse(&response);

    let pushed = &all["phone"]["tanuki.battery"];
    assert_eq!(
        pushed["properties"],
        serde_json::json!({"level": 80, "charging": null})
    );
    assert_eq!(
        pushed["provider"],
        serde_json::json!({"pushed": {"client": "phone-cron"}})
    );
    let updated_at = pushed["updated_at"].as_str().unwrap();
    assert!(
        updated_at.parse::<tanuki_protocol::Timestamp>().is_ok() && updated_at.ends_with('Z'),
        "{updated_at}"
    );

    let online = &all["lamp"]["tanuki.on_off"];
    assert_eq!(online["properties"], serde_json::json!({"on": true}));
    let provider = &online["provider"]["online"];
    assert_eq!(provider["client"], "lamp-driver");
    assert!(provider["session"].is_i64(), "{provider}");
    assert_eq!(all.as_object().unwrap().len(), 2);
}

#[tokio::test]
async fn narrower_reads_return_the_sub_objects() {
    let address = start().await;
    let _socket = push_and_provide(address).await;
    let all = parse(&request(address, "GET", "/entities", &[], b"").await);

    let response = request(address, "GET", "/entities/phone", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(parse(&response), all["phone"]);

    let response = request(address, "GET", TARGET, &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(parse(&response), all["phone"]["tanuki.battery"]);
}

#[tokio::test]
async fn unknown_instances_are_404_and_unknown_entities_empty() {
    let address = start().await;
    let _socket = push_and_provide(address).await;

    let response = request(address, "GET", "/entities/phone/tanuki.on_off", &[], b"").await;
    assert_eq!(response.status, 404);
    assert!(!response.body.is_empty());

    let response = request(address, "GET", "/entities/nobody", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(parse(&response), serde_json::json!({}));
}

#[tokio::test]
async fn reading_an_empty_server_is_an_empty_object() {
    let address = start().await;
    let response = request(address, "GET", "/entities", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(parse(&response), serde_json::json!({}));
}

#[tokio::test]
async fn reads_are_json_and_bad_names_are_400() {
    let address = start().await;
    let response = request(address, "GET", "/entities", &[], b"").await;
    assert!(
        response
            .head
            .to_lowercase()
            .contains("content-type: application/json")
    );

    let response = request(address, "GET", "/entities/Bad%20Entity", &[], b"").await;
    assert_eq!(response.status, 400);
    assert!(
        response.body.contains("invalid entity"),
        "{}",
        response.body
    );

    let response = request(address, "GET", "/entities/phone/not%20valid", &[], b"").await;
    assert_eq!(response.status, 400);
    assert!(
        response.body.contains("invalid interface"),
        "{}",
        response.body
    );
}
