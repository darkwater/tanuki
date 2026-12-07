//! Calls forwarded to providers and not yet answered.

use std::collections::HashMap;

use tanuki_protocol::{CallId, RequestId, SessionId};
use tracing::debug;

#[derive(Clone, Debug)]
pub struct PendingCall {
    pub caller: SessionId,
    pub request: RequestId,
    pub provider: SessionId,
}

#[derive(Debug, Default)]
pub struct Calls {
    pending: HashMap<CallId, PendingCall>,
    next: u64,
}

impl Calls {
    pub fn start(&mut self, caller: SessionId, request: RequestId, provider: SessionId) -> CallId {
        self.next += 1;
        let call = CallId(self.next);
        self.pending.insert(
            call,
            PendingCall {
                caller,
                request,
                provider,
            },
        );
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
    /// ones whose caller is another session and still needs an answer, in
    /// call order.
    pub fn session_ended(&mut self, session: SessionId) -> Vec<PendingCall> {
        let mut ended: Vec<_> = self
            .pending
            .extract_if(|_, pending| pending.caller == session || pending.provider == session)
            .collect();
        ended.sort_by_key(|(call, _)| *call);
        ended
            .into_iter()
            .filter_map(|(call, pending)| {
                if pending.caller == session {
                    debug!(%call, %session, "caller ended; pending call dropped");
                    None
                } else {
                    Some(pending)
                }
            })
            .collect()
    }
}
