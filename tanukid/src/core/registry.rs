//! The instances and who provides them. Returns outcomes; the caller turns
//! them into effects.

use std::collections::BTreeMap;

use tanuki_protocol::{
    EntityId, Instance, InstanceEntry, InstanceKey, OpError, Provider, Query, RemoteError,
    SessionId, Timestamp, Value,
};
use tracing::warn;

#[derive(Debug, Default)]
pub struct Registry {
    instances: BTreeMap<InstanceKey, Instance>,
}

/// What providing did, for the caller to announce.
#[derive(Debug)]
pub struct Provided {
    /// The online session that lost the instance to the new provider, if a
    /// different one.
    pub displaced: Option<SessionId>,
    pub instance: Instance,
}

impl Registry {
    /// Always succeeds: the new provider (an online session, or a push)
    /// takes over, replacing properties.
    pub fn provide(
        &mut self,
        now: Timestamp,
        key: &InstanceKey,
        provider: Provider,
        properties: Value,
    ) -> Provided {
        let mut displaced = None;
        if !self
            .instances
            .keys()
            .any(|known| known.entity == key.entity)
        {
            let lookalikes = self.lookalikes(&key.entity);
            if !lookalikes.is_empty() {
                let lookalikes = lookalikes
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                warn!(entity = %key.entity, %lookalikes, "new entity looks like existing ones (case or -/_ differ)");
            }
        }
        if let Some(previous) = self.instances.get(key) {
            if let Provider::Online { session: old, .. } = &previous.provider {
                match &provider {
                    Provider::Online { session, .. } if session == old => {}
                    Provider::Online { session, .. } => {
                        warn!(%key, %old, new = %session, "provider taken over from an online session");
                        displaced = Some(*old);
                    }
                    _ => {
                        warn!(%key, %old, "push took over an instance from an online session");
                        displaced = Some(*old);
                    }
                }
            }
            if previous.provider.client() != provider.client() {
                warn!(
                    %key,
                    previous = %previous.provider.client(),
                    new = %provider.client(),
                    "instance taken over by a different client name"
                );
            }
        }
        let instance = Instance {
            properties,
            updated_at: now,
            provider,
        };
        self.instances.insert(key.clone(), instance.clone());
        Provided {
            displaced,
            instance,
        }
    }

    /// Replaces the properties; only the online provider may.
    pub fn update(
        &mut self,
        now: Timestamp,
        session: SessionId,
        key: &InstanceKey,
        properties: Value,
    ) -> Result<Instance, OpError> {
        let instance = self.provided_by_mut(session, key)?;
        instance.properties = properties;
        instance.updated_at = now;
        Ok(instance.clone())
    }

    /// Checks that `session` is the instance's online provider.
    pub fn check_provider(&self, session: SessionId, key: &InstanceKey) -> Result<(), OpError> {
        match self.instances.get(key) {
            Some(Instance {
                provider:
                    Provider::Online {
                        session: provider, ..
                    },
                ..
            }) if *provider == session => Ok(()),
            _ => Err(OpError::NotProvider),
        }
    }

    /// Keeps the properties and `updated_at`.
    pub fn set_offline(
        &mut self,
        now: Timestamp,
        session: SessionId,
        key: &InstanceKey,
    ) -> Result<Instance, OpError> {
        let instance = self.provided_by_mut(session, key)?;
        instance.provider = Provider::Offline {
            client: instance.provider.client().clone(),
            since: now,
        };
        Ok(instance.clone())
    }

    /// The online provider may remove its own instance; anyone may remove an
    /// offline or pushed one.
    pub fn remove(&mut self, session: SessionId, key: &InstanceKey) -> Result<(), OpError> {
        match self.instances.get(key) {
            None => Err(OpError::NotFound),
            Some(Instance {
                provider:
                    Provider::Online {
                        session: provider, ..
                    },
                ..
            }) if *provider != session => Err(OpError::ProvidedByOther),
            Some(_) => {
                self.instances.remove(key);
                Ok(())
            }
        }
    }

    /// Takes everything the session provided offline.
    pub fn disconnected(
        &mut self,
        now: Timestamp,
        session: SessionId,
    ) -> Vec<(InstanceKey, Instance)> {
        let mut changed = Vec::new();
        for (key, instance) in &mut self.instances {
            if let Provider::Online {
                client,
                session: provider,
            } = &instance.provider
                && *provider == session
            {
                instance.provider = Provider::Offline {
                    client: client.clone(),
                    since: now,
                };
                changed.push((key.clone(), instance.clone()));
            }
        }
        changed
    }

    /// The session to forward a call to.
    pub fn provider_for_call(&self, key: &InstanceKey) -> Result<SessionId, RemoteError> {
        match self.instances.get(key).map(|instance| &instance.provider) {
            None => Err(RemoteError::NotProvided),
            Some(Provider::Offline { since, .. }) => {
                Err(RemoteError::ProviderOffline { since: *since })
            }
            Some(Provider::Pushed { .. }) => Err(RemoteError::ProviderPushed),
            Some(Provider::Online { session, .. }) => Ok(*session),
        }
    }

    /// Matching instances in key order.
    pub fn matching(&self, query: &Query) -> Vec<InstanceEntry> {
        self.instances
            .iter()
            .filter(|(key, _)| query.matches(key))
            .map(|(key, instance)| InstanceEntry {
                key: key.clone(),
                instance: instance.clone(),
            })
            .collect()
    }

    fn provided_by_mut(
        &mut self,
        session: SessionId,
        key: &InstanceKey,
    ) -> Result<&mut Instance, OpError> {
        self.check_provider(session, key)?;
        self.instances.get_mut(key).ok_or(OpError::NotProvider)
    }

    /// Other entities whose IDs differ from `entity` only in case or `-`/`_`.
    pub fn lookalikes(&self, entity: &EntityId) -> Vec<EntityId> {
        let lookalike = entity.lookalike();
        let mut found: Vec<EntityId> = self
            .instances
            .keys()
            .map(|key| &key.entity)
            .filter(|other| *other != entity && other.lookalike() == lookalike)
            .cloned()
            .collect();
        found.dedup();
        found
    }
}

#[cfg(test)]
mod tests {
    use tanuki_protocol::ClientName;

    use super::*;

    fn push(registry: &mut Registry, entity: &str, interface: &str) {
        let key = InstanceKey {
            entity: entity.parse().unwrap(),
            interface: interface.parse().unwrap(),
        };
        let client: ClientName = "test".parse().unwrap();
        registry.provide(
            Timestamp::UNIX_EPOCH,
            &key,
            Provider::Pushed { client },
            Value::Null,
        );
    }

    #[test]
    fn lookalikes_differ_only_in_case_and_dashes() {
        let mut registry = Registry::default();
        push(&mut registry, "living-room.lamp", "tanuki.on_off");
        push(&mut registry, "living-room.lamp", "tanuki.light");
        push(&mut registry, "Living_Room.Lamp", "tanuki.on_off");
        push(&mut registry, "kitchen.lamp", "tanuki.on_off");

        let lookalikes = registry.lookalikes(&"living_room.lamp".parse().unwrap());
        let lookalikes: Vec<&str> = lookalikes.iter().map(EntityId::as_str).collect();
        assert_eq!(lookalikes, ["Living_Room.Lamp", "living-room.lamp"]);
        assert!(
            registry
                .lookalikes(&"kitchen.lamp".parse().unwrap())
                .is_empty()
        );
    }
}
