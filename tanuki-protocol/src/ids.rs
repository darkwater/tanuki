//! Numeric identifiers. Sessions and calls are numbered by the server;
//! requests and subscriptions by the client, unique per connection.

use core::fmt;

use crate::{Data, DataError, Type, Value, ValueKind};

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub u64);

        /// IDs are opaque: `Int` by bit reinterpretation, a lossless bijection.
        impl Data for $name {
            fn to_value(&self) -> Value {
                Value::Int(self.0 as i64)
            }

            fn from_value(value: Value) -> Result<Self, DataError> {
                // Strict: not the loose numbers of `i64`.
                match value {
                    Value::Int(id) => Ok(Self(id as u64)),
                    other => Err(DataError::expected(ValueKind::Int, &other)),
                }
            }

            fn describe() -> Type {
                Type::Int
            }
        }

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
