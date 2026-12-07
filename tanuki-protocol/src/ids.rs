//! Numeric identifiers. Sessions and calls are numbered by the server;
//! requests and subscriptions by the client, unique per connection.

use core::fmt;

use serde::{Deserialize, Serialize};

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub u64);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}#{}", stringify!($name), self.0)
            }
        }
    };
}

id_type!(
    /// One connection's session, assigned by the server.
    SessionId
);
id_type!(
    /// Correlates a client request with its answer; chosen by the client.
    RequestId
);
id_type!(
    /// A method call in flight, assigned by the server.
    CallId
);
id_type!(
    /// A subscription on one connection; chosen by the client.
    SubscriptionId
);
