//! Interface instances as the server stores and publishes them.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{ClientName, InstanceKey, SessionId, Value};

/// One interface on one entity. It always has properties: providing requires
/// initial properties.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Instance {
    pub properties: Value,
    pub updated_at: Timestamp,
    pub provider: Provider,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Online {
        client: ClientName,
        session: SessionId,
    },
    Offline {
        client: ClientName,
        since: Timestamp,
    },
}

impl Provider {
    /// The current or last provider's client name.
    #[must_use]
    pub fn client(&self) -> &ClientName {
        match self {
            Self::Online { client, .. } | Self::Offline { client, .. } => client,
        }
    }
}

/// An instance together with its key, as listed in a snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InstanceEntry {
    pub key: InstanceKey,
    pub instance: Instance,
}

/// What a subscriber receives after its snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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
