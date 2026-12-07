//! Wire messages.
//!
//! Enums are externally tagged (`{"provide": {...}}`). Internal tagging would
//! make Serde buffer the message, which hides from [`Value`] whether the
//! format is human-readable and breaks MessagePack bytes.

use alloc::vec::Vec;
use core::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{
    CallError, CallId, Change, ClientName, InstanceEntry, InstanceKey, MethodName, OpError, Query,
    RequestId, SessionId, SubscriptionId, Value,
};

/// The first message on a connection. Its frame type (text or binary) picks
/// the codec for everything the server sends on that connection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Handshake {
    Hello { client: ClientName },
}

/// Every message after the handshake. Each one except `Return` gets exactly
/// one answer: `Done` or `Reply`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientMessage {
    Provide {
        request: RequestId,
        key: InstanceKey,
        properties: Value,
    },
    Update {
        request: RequestId,
        key: InstanceKey,
        properties: Value,
    },
    Emit {
        request: RequestId,
        key: InstanceKey,
        event: Value,
    },
    SetOffline {
        request: RequestId,
        key: InstanceKey,
    },
    Remove {
        request: RequestId,
        key: InstanceKey,
    },
    Call {
        request: RequestId,
        key: InstanceKey,
        method: MethodName,
        /// Named arguments, normally a map.
        args: Value,
        /// Overrides the server's default call timeout.
        #[serde(
            default,
            rename = "timeout_ms",
            with = "millis",
            skip_serializing_if = "Option::is_none"
        )]
        timeout: Option<Duration>,
    },
    /// A provider's answer to an `Invoke`.
    Return {
        call: CallId,
        result: Result<Value, CallError>,
    },
    /// Answered by a `Snapshot`, followed by `Done`.
    Subscribe {
        request: RequestId,
        subscription: SubscriptionId,
        #[serde(default)]
        query: Query,
    },
    Unsubscribe {
        request: RequestId,
        subscription: SubscriptionId,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerMessage {
    Welcome {
        session: SessionId,
    },
    Done {
        request: RequestId,
        result: Result<(), OpError>,
    },
    Reply {
        request: RequestId,
        result: Result<Value, CallError>,
    },
    /// A call for an instance this session provides.
    Invoke {
        call: CallId,
        key: InstanceKey,
        method: MethodName,
        args: Value,
    },
    /// Another session took over an instance this session provided.
    Revoked {
        key: InstanceKey,
        by: ClientName,
    },
    Snapshot {
        subscription: SubscriptionId,
        instances: Vec<InstanceEntry>,
    },
    Change {
        subscription: SubscriptionId,
        change: Change,
    },
}

mod millis {
    use core::time::Duration;

    use serde::{Deserialize, Deserializer, Serializer};

    #[expect(
        clippy::ref_option,
        reason = "signature required by serde(with) for an Option field"
    )]
    pub fn serialize<S: Serializer>(
        timeout: &Option<Duration>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match timeout {
            Some(timeout) => {
                serializer.serialize_u64(u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX))
            }
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Duration>, D::Error> {
        Ok(Option::<u64>::deserialize(deserializer)?.map(Duration::from_millis))
    }
}
