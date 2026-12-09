use core::time::Duration;

use tanuki_protocol::{Data, EntityId, InstanceKey, Interface, InterfaceName, MethodName, Value};

use crate::{CallError, Client};

/// An interface that can be called through a generated proxy: the client side
/// of `#[interface]`.
pub trait Callable: Interface {
    /// A typed address of one instance: holds no state and needs no round
    /// trip to create.
    type Proxy;

    fn proxy(client: Client, key: InstanceKey) -> Self::Proxy;
}

impl Client {
    /// A proxy for the instance of interface `I` on `entity`.
    ///
    /// ```ignore
    /// client.proxy::<on_off::Interface>(&lamp).set(true).await?;
    /// ```
    #[must_use]
    pub fn proxy<I: Callable>(&self, entity: &EntityId) -> I::Proxy {
        I::proxy(
            self.clone(),
            InstanceKey {
                entity: entity.clone(),
                interface: InterfaceName::from_static(I::NAME),
            },
        )
    }
}

/// Helpers for the code `#[interface]` generates. Not public API.
#[doc(hidden)]
pub mod __private_client {
    use super::*;

    /// One proxy call: sends `args` and decodes the reply as `R`.
    pub async fn call<R: Data>(
        client: &Client,
        key: &InstanceKey,
        method: &'static str,
        args: Value,
        timeout: Option<Duration>,
    ) -> Result<R, CallError> {
        let reply = client
            .call_raw(key.clone(), MethodName::from_static(method), args, timeout)
            .await?;
        R::from_value(reply).map_err(CallError::InvalidReply)
    }
}
