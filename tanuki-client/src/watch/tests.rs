//! The fold, without a network.

use alloc::{sync::Arc, vec};

use tanuki_protocol::{Change, EntityId, InstanceEntry, InstanceKey, Provider, Timestamp, Value};

use super::{Decode, Fold, Incoming, Instance, Update, sealed};

/// Accepts non-negative ints only; keys by entity.
enum Picky {}

impl sealed::Sealed for Picky {}

impl Decode for Picky {
    type Key = EntityId;
    type Properties = i64;
    type Event = i64;

    fn key(key: &InstanceKey) -> EntityId {
        key.entity.clone()
    }

    fn properties(_key: &InstanceKey, value: Value) -> Option<i64> {
        match value {
            Value::Int(n) if n >= 0 => Some(n),
            _ => None,
        }
    }

    fn event(key: &InstanceKey, value: Value) -> Option<i64> {
        Self::properties(key, value)
    }
}

fn key(entity: &str) -> InstanceKey {
    InstanceKey {
        entity: entity.parse().unwrap(),
        interface: "tanuki.on_off".parse().unwrap(),
    }
}

fn entity(entity: &str) -> EntityId {
    entity.parse().unwrap()
}

fn protocol_instance(value: Value) -> tanuki_protocol::Instance {
    tanuki_protocol::Instance {
        properties: value,
        updated_at: Timestamp::UNIX_EPOCH,
        provider: Provider::Offline {
            client: "test".parse().unwrap(),
            since: Timestamp::UNIX_EPOCH,
        },
    }
}

fn entry(name: &str, value: i64) -> InstanceEntry {
    InstanceEntry {
        key: key(name),
        instance: protocol_instance(Value::Int(value)),
    }
}

fn instance_change(name: &str, value: Value) -> Incoming {
    Incoming::Change(Change::Instance {
        key: key(name),
        instance: protocol_instance(value),
    })
}

fn removed(name: &str) -> Incoming {
    Incoming::Change(Change::Removed { key: key(name) })
}

fn event(name: &str, value: Value) -> Incoming {
    Incoming::Change(Change::Event {
        key: key(name),
        event: value,
    })
}

type Changed = (EntityId, Option<Arc<Instance<i64>>>, Arc<Instance<i64>>);

fn expect_changed(update: Option<Update<Picky>>) -> Changed {
    match update {
        Some(Update::Changed { key, old, new }) => (key, old, new),
        other => panic!("expected Changed, got {other:?}"),
    }
}

#[test]
fn snapshot_yields_all_decodable_entries() {
    let mut fold = Fold::<Picky>::new();
    let update = fold.apply(Incoming::Snapshot(vec![
        entry("a", 1),
        entry("b", 2),
        InstanceEntry {
            key: key("bad"),
            instance: protocol_instance(Value::Int(-1)),
        },
    ]));
    let Some(Update::Snapshot(instances)) = update else {
        panic!("expected a Snapshot");
    };
    assert_eq!(instances.len(), 2);
    assert_eq!(instances.get(&entity("a")).unwrap().properties, 1);
    assert_eq!(instances.get(&entity("b")).unwrap().properties, 2);
    assert!(instances.get(&entity("bad")).is_none());
}

#[test]
fn appear_change_and_remove_carry_the_right_old() {
    let mut fold = Fold::<Picky>::new();
    fold.apply(Incoming::Snapshot(vec![]));

    let (k, old, new) = expect_changed(fold.apply(instance_change("a", Value::Int(1))));
    assert_eq!(k, entity("a"));
    assert!(old.is_none());
    assert_eq!(new.properties, 1);

    let (_, old, new) = expect_changed(fold.apply(instance_change("a", Value::Int(2))));
    assert_eq!(old.unwrap().properties, 1);
    assert_eq!(new.properties, 2);

    let Some(Update::Removed { key, old }) = fold.apply(removed("a")) else {
        panic!("expected Removed");
    };
    assert_eq!(key, entity("a"));
    assert_eq!(old.properties, 2);
}

#[test]
fn removing_an_unknown_key_yields_nothing() {
    let mut fold = Fold::<Picky>::new();
    fold.apply(Incoming::Snapshot(vec![]));
    assert!(fold.apply(removed("ghost")).is_none());
}

#[test]
fn events_pass_through_and_undecodable_ones_are_dropped() {
    let mut fold = Fold::<Picky>::new();
    fold.apply(Incoming::Snapshot(vec![entry("a", 1)]));
    let Some(Update::Event { key, event: value }) = fold.apply(event("a", Value::Int(5))) else {
        panic!("expected an Event");
    };
    assert_eq!((key, value), (entity("a"), 5));
    assert!(fold.apply(event("a", Value::from("nope"))).is_none());
}

#[test]
fn undecodable_properties_make_the_instance_absent() {
    let mut fold = Fold::<Picky>::new();
    fold.apply(Incoming::Snapshot(vec![entry("a", 1)]));

    let Some(Update::Removed { key, old }) = fold.apply(instance_change("a", Value::from("bad")))
    else {
        panic!("expected Removed");
    };
    assert_eq!((key, old.properties), (entity("a"), 1));

    // Already absent: nothing to report.
    assert!(
        fold.apply(instance_change("a", Value::from("bad")))
            .is_none()
    );

    let (_, old, new) = expect_changed(fold.apply(instance_change("a", Value::Int(3))));
    assert!(old.is_none());
    assert_eq!(new.properties, 3);
}

#[test]
fn unchanged_instances_are_shared_between_updates() {
    let mut fold = Fold::<Picky>::new();
    fold.apply(Incoming::Snapshot(vec![entry("a", 1), entry("b", 2)]));
    let before = fold.instances.clone();

    let (_, _, b) = expect_changed(fold.apply(instance_change("b", Value::Int(7))));
    // `a` wasn't touched: same allocation in the old and the new state.
    assert!(Arc::ptr_eq(
        before.get(&entity("a")).unwrap(),
        fold.instances.get(&entity("a")).unwrap()
    ));
    // The old state still holds the old `b`.
    assert_eq!(before.get(&entity("b")).unwrap().properties, 2);

    let Some(Update::Removed { old, .. }) = fold.apply(removed("b")) else {
        panic!("expected Removed");
    };
    assert!(Arc::ptr_eq(&old, &b));
    assert_eq!(fold.instances.len(), 1);
    assert_eq!(before.len(), 2);
}
