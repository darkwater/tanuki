//! Interface instances as the server stores and publishes them.

use jiff::Timestamp;

use crate::{__private, ClientName, Data, DataError, InstanceKey, SessionId, Type, Value};

/// One interface on one entity. It always has properties: providing requires
/// initial properties. On the wire and in the server `P` is `Value`; typed
/// watches decode it into the interface's properties struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instance<P = Value> {
    pub properties: P,
    pub updated_at: Timestamp,
    pub provider: Provider,
}

// By hand because the derive doesn't take generics; the same mapping.
impl<P: Data> Data for Instance<P> {
    fn to_value(&self) -> Value {
        __private::map([
            ("properties", self.properties.to_value()),
            ("updated_at", self.updated_at.to_value()),
            ("provider", self.provider.to_value()),
        ])
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        let mut map = __private::into_map(value)?;
        Ok(Self {
            properties: __private::field(&mut map, "properties")?,
            updated_at: __private::field(&mut map, "updated_at")?,
            provider: __private::field(&mut map, "provider")?,
        })
    }

    fn describe() -> Type {
        __private::struct_type(
            "Instance",
            [
                __private::field_desc::<P>("properties", false),
                __private::field_desc::<Timestamp>("updated_at", false),
                __private::field_desc::<Provider>("provider", false),
            ],
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Data)]
pub enum Provider {
    Online {
        client: ClientName,
        session: SessionId,
    },
    Offline {
        client: ClientName,
        since: Timestamp,
    },
    /// Set without a session (e.g. over HTTP); nobody can answer calls. When
    /// it was pushed is the instance's `updated_at`.
    Pushed { client: ClientName },
}

impl Provider {
    /// The current or last provider's client name.
    #[must_use]
    pub fn client(&self) -> &ClientName {
        match self {
            Self::Online { client, .. }
            | Self::Offline { client, .. }
            | Self::Pushed { client } => client,
        }
    }
}

/// An instance together with its key, as listed in a snapshot.
#[derive(Clone, Debug, PartialEq, Data)]
pub struct InstanceEntry {
    pub key: InstanceKey,
    pub instance: Instance,
}

/// What a subscriber receives after its snapshot.
#[derive(Clone, Debug, PartialEq, Data)]
pub enum Change {
    /// Added, updated, (re)provided, or gone online/offline: the whole instance.
    Instance {
        key: InstanceKey,
        instance: Instance,
    },
    Removed {
        key: InstanceKey,
    },
    Event {
        key: InstanceKey,
        event: Value,
    },
}

impl Change {
    #[must_use]
    pub fn key(&self) -> &InstanceKey {
        match self {
            Self::Instance { key, .. } | Self::Removed { key } | Self::Event { key, .. } => key,
        }
    }
}
