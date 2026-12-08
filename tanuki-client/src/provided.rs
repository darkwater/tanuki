use std::{future::pending, sync::Arc};

use tanuki_client_core::{ClientCore, FrameError};
use tanuki_protocol::{ClientName, InstanceKey, Value};
use tokio::sync::watch;
use tracing::warn;

use crate::{
    Client,
    routes::{AsyncRoutes, Request},
};

/// What this client knows about its role as an instance's provider. Best
/// knowledge: the server stays the authority.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProvidedState {
    Online,
    Offline,
    /// Another client took the instance over.
    Revoked {
        by: ClientName,
    },
    Removed,
    Disconnected,
}

/// A provided instance. Clones share the state. The methods are synchronous:
/// they queue the message and return; an error answer from the server is
/// logged. When the state doesn't allow an operation, a warning is logged and
/// the message dropped.
#[derive(Clone)]
pub struct RawProvided {
    client: Client,
    key: InstanceKey,
    state: Arc<watch::Sender<ProvidedState>>,
}

impl RawProvided {
    pub(crate) fn new(
        client: Client,
        key: InstanceKey,
        state: Arc<watch::Sender<ProvidedState>>,
    ) -> Self {
        Self { client, key, state }
    }

    #[must_use]
    pub fn key(&self) -> &InstanceKey {
        &self.key
    }

    #[must_use]
    pub fn state(&self) -> ProvidedState {
        self.state.borrow().clone()
    }

    /// Replaces the properties. Needs `Online`.
    pub fn set(&self, properties: Value) {
        self.queue(
            "set",
            |state| matches!(state, ProvidedState::Online),
            None,
            |core, key, route| core.update(key, properties, route),
        );
    }

    /// Emits an event. Needs `Online`.
    pub fn emit(&self, event: Value) {
        self.queue(
            "emit",
            |state| matches!(state, ProvidedState::Online),
            None,
            |core, key, route| core.emit(key, event, route),
        );
    }

    /// Keeps the instance and its properties but marks the provider offline.
    /// Needs `Online`.
    pub fn set_offline(&self) {
        self.queue(
            "set_offline",
            |state| matches!(state, ProvidedState::Online),
            Some(ProvidedState::Offline),
            |core, key, route| core.set_offline(key, route),
        );
    }

    /// Brings the instance back, with new properties and the same dispatch.
    /// Needs `Online` or `Offline`.
    pub fn set_online(&self, properties: Value) {
        self.queue(
            "set_online",
            |state| matches!(state, ProvidedState::Online | ProvidedState::Offline),
            Some(ProvidedState::Online),
            |core, key, route| core.set_online(key, properties, route),
        );
    }

    /// Removes the instance. Needs `Online` or `Offline`.
    pub fn remove(&self) {
        self.queue(
            "remove",
            |state| matches!(state, ProvidedState::Online | ProvidedState::Offline),
            Some(ProvidedState::Removed),
            |core, key, route| core.remove(key, route),
        );
    }

    /// Resolves when another client takes this instance over; stays pending
    /// otherwise.
    pub async fn revoked(&self) -> ClientName {
        let mut state = self.state.subscribe();
        if let Ok(state) = state
            .wait_for(|state| matches!(state, ProvidedState::Revoked { .. }))
            .await
            && let ProvidedState::Revoked { by } = &*state
        {
            return by.clone();
        }
        // The sender lives as long as this handle, so this isn't reached.
        pending().await
    }

    /// Checks the state and queues the frame under the core's lock, so the
    /// state can't change in between (the connection changes it under the
    /// same lock). `after` is the state once the message is queued.
    fn queue(
        &self,
        operation: &'static str,
        allowed: impl FnOnce(&ProvidedState) -> bool,
        after: Option<ProvidedState>,
        build: impl FnOnce(
            &mut ClientCore<AsyncRoutes>,
            InstanceKey,
            Request,
        ) -> Result<Vec<u8>, FrameError>,
    ) {
        let key = &self.key;
        let mut guard = self.client.inner.lock();
        let Some(core) = guard.as_mut() else {
            warn!(%key, operation, "dropping the message: the connection has ended");
            return;
        };
        let state = self.state.borrow().clone();
        if !allowed(&state) {
            warn!(%key, operation, ?state, "dropping the message: not allowed in this state");
            return;
        }
        let route = Request::Log {
            key: key.clone(),
            operation,
        };
        match build(core, key.clone(), route) {
            Ok(frame) => {
                if self.client.outgoing.send(frame).is_err() {
                    warn!(%key, operation, "dropping the message: the connection has ended");
                    return;
                }
                if let Some(after) = after {
                    self.state.send_replace(after);
                }
            }
            Err(FrameError::TooLarge { size }) => {
                warn!(%key, operation, size, "dropping the message: it exceeds the frame size limit");
            }
            Err(error) => warn!(%key, operation, %error, "dropping the message: couldn't send it"),
        }
    }
}
