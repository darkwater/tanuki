//! Subscription queries. A query's conditions are ANDed; OR is several
//! subscriptions.

use alloc::vec::Vec;

use crate::{
    __private, Data, DataError, EntityId, InstanceKey, InterfaceName, Payload, Type, Value,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Selector<T> {
    #[default]
    Any,
    Equals(T),
    OneOf(Vec<T>),
}

/// `"any"`, `{"equals": x}` or `{"one-of": [..]}`: the mapping `#[derive(Data)]`
/// would give this enum (the derive rejects generics).
impl<T: Data> Data for Selector<T> {
    fn to_value(&self) -> Value {
        match self {
            Self::Any => __private::unit_variant("any"),
            Self::Equals(expected) => __private::variant("equals", expected.to_value()),
            Self::OneOf(options) => __private::variant("one-of", options.to_value()),
        }
    }

    fn from_value(value: Value) -> Result<Self, DataError> {
        match value {
            Value::String(name) => match name.as_str() {
                "any" => Ok(Self::Any),
                _ => Err(__private::unknown_variant(name)),
            },
            Value::Map(map) => {
                let (name, payload) = __private::single_entry(map)?;
                match name.as_str() {
                    "equals" => {
                        __private::in_variant("equals", || T::from_value(payload).map(Self::Equals))
                    }
                    "one-of" => __private::in_variant("one-of", || {
                        Vec::<T>::from_value(payload).map(Self::OneOf)
                    }),
                    _ => Err(__private::unknown_variant(name)),
                }
            }
            other => Err(__private::expected_enum(&other)),
        }
    }

    fn describe() -> Type {
        __private::enum_type(
            "Selector",
            [
                __private::variant_desc("any", Payload::Unit),
                __private::variant_desc("equals", Payload::Newtype(T::describe())),
                __private::variant_desc("one-of", Payload::Newtype(Vec::<T>::describe())),
            ],
        )
    }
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
#[derive(Clone, Debug, Default, PartialEq, Eq, Data)]
pub struct Query {
    #[data(default)]
    pub entity: Selector<EntityId>,
    #[data(default)]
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
        let query =
            Query::from_value([("interface", selector)].into_iter().collect::<Value>()).unwrap();
        assert_eq!(query.entity, Selector::Any);
        assert!(query.matches(&key("lamp", "tanuki.light")));
        assert_eq!(
            Query::from_value(Value::Map(Default::default())).unwrap(),
            Query::ALL
        );
    }

    #[test]
    fn selectors_use_the_enum_mapping() {
        let any: Selector<EntityId> = Selector::Any;
        assert_eq!(any.to_value(), Value::from("any"));
        let one_of = Selector::OneOf(vec!["desk".parse::<EntityId>().unwrap()]);
        let value = one_of.to_value();
        assert_eq!(
            value,
            [("one-of", Value::List(vec![Value::from("desk")]))]
                .into_iter()
                .collect::<Value>()
        );
        assert_eq!(Selector::from_value(value).unwrap(), one_of);
        assert!(Selector::<EntityId>::from_value(Value::from("equals")).is_err());
    }
}
