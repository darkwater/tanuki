//! Subscription queries. A query's conditions are ANDed; OR is several
//! subscriptions.

use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use crate::{EntityId, InstanceKey, InterfaceName};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Selector<T> {
    #[default]
    Any,
    Equals(T),
    OneOf(Vec<T>),
}

impl<T: PartialEq> Selector<T> {
    pub fn matches(&self, candidate: &T) -> bool {
        match self {
            Self::Any => true,
            Self::Equals(expected) => expected == candidate,
            Self::OneOf(options) => options.contains(candidate),
        }
    }
}

/// Selects interface instances. Omitted fields select anything.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Query {
    #[serde(default)]
    pub entity: Selector<EntityId>,
    #[serde(default)]
    pub interface: Selector<InterfaceName>,
}

impl Query {
    pub const ALL: Self = Self {
        entity: Selector::Any,
        interface: Selector::Any,
    };

    #[must_use]
    pub fn matches(&self, key: &InstanceKey) -> bool {
        self.entity.matches(&key.entity) && self.interface.matches(&key.interface)
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use crate::{Value, from_value};

    fn key(entity: &str, interface: &str) -> InstanceKey {
        InstanceKey {
            entity: entity.parse().unwrap(),
            interface: interface.parse().unwrap(),
        }
    }

    #[test]
    fn conditions_are_anded() {
        let query = Query {
            entity: Selector::OneOf(vec!["desk".parse().unwrap(), "lamp".parse().unwrap()]),
            interface: Selector::Equals("tanuki.on_off".parse().unwrap()),
        };
        assert!(query.matches(&key("lamp", "tanuki.on_off")));
        assert!(!query.matches(&key("lamp", "tanuki.light")));
        assert!(!query.matches(&key("remote", "tanuki.on_off")));
    }

    #[test]
    fn omitted_fields_select_anything() {
        let selector: Value = [("equals", Value::from("tanuki.light"))]
            .into_iter()
            .collect();
        let query: Query =
            from_value(&[("interface", selector)].into_iter().collect::<Value>()).unwrap();
        assert_eq!(query.entity, Selector::Any);
        assert!(query.matches(&key("lamp", "tanuki.light")));
        assert_eq!(
            from_value::<Query>(&Value::Map(Default::default())).unwrap(),
            Query::ALL
        );
    }
}
