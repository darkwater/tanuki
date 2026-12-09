//! Calls forwarded to providers and not yet answered.

use std::collections::HashMap;

use tanuki_protocol::{CallId, ClientName, RequestId, SessionId};
use tracing::debug;

use super::Ticket;

/// Who waits for a call's answer: a session, or a caller without one (e.g.
/// over HTTP), the analog of `Provider::Pushed`.
#[derive(Clone, Debug, PartialEq)]
pub enum Caller {
    Session {
        session: SessionId,
        request: RequestId,
    },
    Sessionless {
        ticket: Ticket,
        client: ClientName,
    },
}

impl Caller {
    fn session(&self) -> Option<SessionId> {
        match self {
            Self::Session { session, .. } => Some(*session),
            Self::Sessionless { .. } => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PendingCall {
    pub caller: Caller,
    pub provider: SessionId,
}

#[derive(Debug, Default)]
pub struct Calls {
    pending: HashMap<CallId, PendingCall>,
    next: u64,
}

impl Calls {
    pub fn start(&mut self, caller: Caller, provider: SessionId) -> CallId {
        self.next += 1;
        let call = CallId(self.next);
        self.pending.insert(call, PendingCall { caller, provider });
        call
    }

    /// Completes a call on a `Return` from `from`. Unknown calls and returns
    /// from sessions other than the recorded provider are logged and ignored.
    pub fn finish(&mut self, call: CallId, from: SessionId) -> Option<PendingCall> {
        match self.pending.get(&call) {
            None => {
                debug!(%call, %from, "return for an unknown or finished call ignored");
                None
            }
            Some(pending) if pending.provider != from => {
                debug!(%call, %from, provider = %pending.provider, "return from a session that isn't the call's provider ignored");
                None
            }
            Some(_) => self.pending.remove(&call),
        }
    }

    pub fn timed_out(&mut self, call: CallId) -> Option<PendingCall> {
        let pending = self.pending.remove(&call);
        if pending.is_none() {
            debug!(%call, "timeout for an unknown or finished call ignored");
        }
        pending
    }

    /// Removes every call the session was caller or provider of. Returns the
    /// ones whose caller is someone else (another session or a sessionless
    /// caller) and still needs an answer, in call order.
    pub fn session_ended(&mut self, session: SessionId) -> Vec<PendingCall> {
        let mut ended: Vec<_> = self
            .pending
            .extract_if(|_, pending| {
                pending.caller.session() == Some(session) || pending.provider == session
            })
            .collect();
        ended.sort_by_key(|(call, _)| *call);
        ended
            .into_iter()
            .filter_map(|(call, pending)| {
                if pending.caller.session() == Some(session) {
                    debug!(%call, %session, "caller ended; pending call dropped");
                    None
                } else {
                    Some(pending)
                }
            })
            .collect()
    }
}
