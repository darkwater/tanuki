//! Which session wants which changes.

use std::collections::{BTreeMap, btree_map::Entry};

use tanuki_protocol::{InstanceKey, OpError, Query, SessionId, SubscriptionId};

#[derive(Debug, Default)]
pub struct Subscriptions {
    by_session: BTreeMap<SessionId, BTreeMap<SubscriptionId, Query>>,
}

impl Subscriptions {
    pub fn add(
        &mut self,
        session: SessionId,
        subscription: SubscriptionId,
        query: Query,
    ) -> Result<(), OpError> {
        match self
            .by_session
            .entry(session)
            .or_default()
            .entry(subscription)
        {
            Entry::Occupied(_) => Err(OpError::DuplicateSubscription),
            Entry::Vacant(slot) => {
                slot.insert(query);
                Ok(())
            }
        }
    }

    pub fn remove(
        &mut self,
        session: SessionId,
        subscription: SubscriptionId,
    ) -> Result<(), OpError> {
        self.by_session
            .get_mut(&session)
            .and_then(|subscriptions| subscriptions.remove(&subscription))
            .map(|_| ())
            .ok_or(OpError::UnknownSubscription)
    }

    pub fn session_ended(&mut self, session: SessionId) {
        self.by_session.remove(&session);
    }

    /// Every subscription whose query matches `key`, in session and
    /// subscription order.
    pub fn matching(&self, key: &InstanceKey) -> Vec<(SessionId, SubscriptionId)> {
        self.by_session
            .iter()
            .flat_map(|(session, subscriptions)| {
                subscriptions
                    .iter()
                    .filter(|(_, query)| query.matches(key))
                    .map(|(subscription, _)| (*session, *subscription))
            })
            .collect()
    }
}
