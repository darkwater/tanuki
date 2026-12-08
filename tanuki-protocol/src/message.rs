//! Wire messages.
//!
//! Messages are [`Data`]: enums are externally tagged with kebab-case variant
//! names (`{"set-offline": {...}}`), structs are maps with field names.

use alloc::vec::Vec;
use core::time::Duration;

use crate::{
    CallId, Change, ClientName, Data, InstanceEntry, InstanceKey, MethodName, OpError,
    ProviderError, Query, RemoteError, RequestId, SessionId, SubscriptionId, Value,
};

/// The first message on a connection, in a binary frame like every message.
#[derive(Clone, Debug, PartialEq, Data)]
pub enum Handshake {
    Hello { client: ClientName },
}

/// Every message after the handshake. Each one except `Return` gets exactly
/// one answer: `Done` or `Reply`.
#[derive(Clone, Debug, PartialEq, Data)]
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
        timeout: Option<Duration>,
    },
    /// A provider's answer to an `Invoke`.
    Return {
        call: CallId,
        result: Result<Value, ProviderError>,
    },
    /// Answered by a `Snapshot`, followed by `Done`.
    Subscribe {
        request: RequestId,
        subscription: SubscriptionId,
        #[data(default)]
        query: Query,
    },
    Unsubscribe {
        request: RequestId,
        subscription: SubscriptionId,
    },
}

#[derive(Clone, Debug, PartialEq, Data)]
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
        result: Result<Value, RemoteError>,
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
