//! What the inspector shows: the connection state and the instances the
//! server last reported, plus which instance the user selected. No egui and
//! no sockets here, so it behaves identically on every target.

use std::sync::Arc;

use tanuki::{EntityId, Instance, InstanceKey, Instances, InterfaceName, Value};

/// The state of the link to the server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Connection {
    #[default]
    Connecting,
    Live,
    /// Why it ended.
    Ended(String),
}

/// Written by the link, read by the UI.
#[derive(Debug, Default)]
pub struct Model {
    pub connection: Connection,
    pub instances: Instances<Value, InstanceKey>,
}

impl Model {
    /// Back to the start, before a new link is made.
    pub fn restart(&mut self) {
        *self = Self::default();
    }

    /// The full current set of instances, as the watch delivers it.
    pub fn set_instances(&mut self, instances: Instances<Value, InstanceKey>) {
        self.connection = Connection::Live;
        self.instances = instances;
    }

    pub fn end(&mut self, reason: String) {
        self.connection = Connection::Ended(reason);
    }

    /// The entities with an instance whose ID contains `filter`, sorted.
    pub fn entities(&self, filter: &str) -> Vec<&EntityId> {
        let mut entities: Vec<&EntityId> = Vec::new();
        // Keys are ordered by entity first, so one entity's instances are adjacent.
        for (key, _) in self.instances.iter() {
            if entities.last() != Some(&&key.entity) && key.entity.as_str().contains(filter) {
                entities.push(&key.entity);
            }
        }
        entities
    }

    /// The instances on `entity`, sorted by interface.
    pub fn interfaces<'a>(
        &'a self,
        entity: &'a EntityId,
    ) -> impl Iterator<Item = (&'a InterfaceName, &'a Arc<Instance>)> {
        self.instances
            .iter()
            .filter(move |(key, _)| &key.entity == entity)
            .map(|(key, instance)| (&key.interface, instance))
    }
}

/// What the user picked: an entity, and an interface. Both are kept by name
/// and independently, so the selection stays put while the instances update,
/// and the interface stays selected when picking another entity (to compare
/// the same interface across entities).
#[derive(Debug, Default)]
pub struct Selection {
    entity: Option<EntityId>,
    interface: Option<InterfaceName>,
}

/// The selection looked up in a model.
#[derive(Debug, PartialEq)]
pub enum Selected<'a> {
    /// No instance is selected.
    Nothing,
    /// The selected entity doesn't have the selected interface (or no longer
    /// does).
    Absent(InstanceKey),
    Instance(InstanceKey, &'a Arc<Instance>),
}

impl Selection {
    #[must_use]
    pub fn entity(&self) -> Option<&EntityId> {
        self.entity.as_ref()
    }

    #[must_use]
    pub fn interface(&self) -> Option<&InterfaceName> {
        self.interface.as_ref()
    }

    /// Keeps the selected interface.
    pub fn select_entity(&mut self, entity: EntityId) {
        self.entity = Some(entity);
    }

    pub fn select_interface(&mut self, interface: InterfaceName) {
        self.interface = Some(interface);
    }

    #[must_use]
    pub fn lookup<'a>(&self, model: &'a Model) -> Selected<'a> {
        let (Some(entity), Some(interface)) = (&self.entity, &self.interface) else {
            return Selected::Nothing;
        };
        let key = InstanceKey {
            entity: entity.clone(),
            interface: interface.clone(),
        };
        match model.instances.get(&key) {
            Some(instance) => Selected::Instance(key, instance),
            None => Selected::Absent(key),
        }
    }
}

#[cfg(test)]
mod tests {
    use tanuki::{ClientName, Provider, Timestamp};

    use super::*;

    fn key(entity: &str, interface: &str) -> InstanceKey {
        InstanceKey {
            entity: entity.parse().unwrap(),
            interface: interface.parse().unwrap(),
        }
    }

    fn instance(level: i64) -> Arc<Instance> {
        Arc::new(Instance {
            properties: Value::Int(level),
            updated_at: Timestamp::UNIX_EPOCH,
            provider: Provider::Pushed {
                client: ClientName::try_from("test".to_owned()).unwrap(),
            },
        })
    }

    fn instances(entries: &[(&str, &str, i64)]) -> Instances<Value, InstanceKey> {
        entries
            .iter()
            .map(|&(entity, interface, level)| (key(entity, interface), instance(level)))
            .collect()
    }

    #[test]
    fn starts_connecting_and_goes_live_with_the_first_state() {
        let mut model = Model::default();
        assert_eq!(model.connection, Connection::Connecting);
        model.set_instances(instances(&[("phone", "tanuki.battery", 1)]));
        assert_eq!(model.connection, Connection::Live);
        assert_eq!(model.instances.len(), 1);
    }

    #[test]
    fn ending_keeps_the_last_instances_and_restart_clears_them() {
        let mut model = Model::default();
        model.set_instances(instances(&[("phone", "tanuki.battery", 1)]));
        model.end("gone".into());
        assert_eq!(model.connection, Connection::Ended("gone".into()));
        assert_eq!(model.instances.len(), 1);
        model.restart();
        assert_eq!(model.connection, Connection::Connecting);
        assert!(model.instances.is_empty());
    }

    #[test]
    fn entities_are_sorted_unique_and_filtered() {
        let mut model = Model::default();
        model.set_instances(instances(&[
            ("phone", "tanuki.battery", 1),
            ("phone", "tanuki.on_off", 1),
            ("desk.lamp", "tanuki.on_off", 1),
        ]));
        let names = |filter| {
            model
                .entities(filter)
                .into_iter()
                .map(|entity| entity.as_str().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(""), ["desk.lamp", "phone"]);
        assert_eq!(names("lam"), ["desk.lamp"]);
        assert!(names("nothing").is_empty());
    }

    #[test]
    fn interfaces_belong_to_their_entity() {
        let mut model = Model::default();
        model.set_instances(instances(&[
            ("phone", "tanuki.battery", 1),
            ("phone", "tanuki.on_off", 1),
            ("phones", "tanuki.other", 1),
        ]));
        let phone = "phone".parse().unwrap();
        let interfaces: Vec<_> = model
            .interfaces(&phone)
            .map(|(interface, _)| interface.as_str())
            .collect();
        assert_eq!(interfaces, ["tanuki.battery", "tanuki.on_off"]);
    }

    #[test]
    fn selection_survives_updates_and_reports_removal() {
        let mut model = Model::default();
        model.set_instances(instances(&[("phone", "tanuki.battery", 1)]));
        let mut selection = Selection::default();
        assert_eq!(selection.lookup(&model), Selected::Nothing);
        selection.select_entity("phone".parse().unwrap());
        assert_eq!(selection.lookup(&model), Selected::Nothing);
        selection.select_interface("tanuki.battery".parse().unwrap());
        let Selected::Instance(_, found) = selection.lookup(&model) else {
            panic!("the selected instance should be found");
        };
        assert_eq!(found.properties, Value::Int(1));

        // An update to it, and to something else, keeps the selection.
        model.set_instances(instances(&[
            ("phone", "tanuki.battery", 2),
            ("desk", "tanuki.on_off", 1),
        ]));
        let Selected::Instance(_, found) = selection.lookup(&model) else {
            panic!("the selection should survive an update");
        };
        assert_eq!(found.properties, Value::Int(2));

        // Its removal shows as gone, and it comes back if the instance does.
        model.set_instances(instances(&[("desk", "tanuki.on_off", 1)]));
        assert_eq!(
            selection.lookup(&model),
            Selected::Absent(key("phone", "tanuki.battery"))
        );
        model.set_instances(instances(&[("phone", "tanuki.battery", 3)]));
        assert!(matches!(selection.lookup(&model), Selected::Instance(..)));
    }

    #[test]
    fn selecting_another_entity_keeps_the_interface() {
        let mut model = Model::default();
        model.set_instances(instances(&[
            ("phone", "tanuki.battery", 1),
            ("laptop", "tanuki.battery", 2),
            ("desk", "tanuki.on_off", 3),
        ]));
        let mut selection = Selection::default();
        selection.select_entity("phone".parse().unwrap());
        selection.select_interface("tanuki.battery".parse().unwrap());

        selection.select_entity("laptop".parse().unwrap());
        let Selected::Instance(_, found) = selection.lookup(&model) else {
            panic!("the laptop's battery should be selected");
        };
        assert_eq!(found.properties, Value::Int(2));

        selection.select_entity("desk".parse().unwrap());
        assert_eq!(
            selection.lookup(&model),
            Selected::Absent(key("desk", "tanuki.battery"))
        );
    }
}
