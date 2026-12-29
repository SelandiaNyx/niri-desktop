//! Coalesce repeated notification-rule reads without delaying ingestion.
//! A user edit invalidates the pending result. An incidental refresh during
//! a notification burst does not invalidate a useful in-flight read.

use super::Revision;
use niridesk_ipc::{DaemonResponse, ErrorCode};
use std::cell::{Cell, RefCell};
use tokio::sync::oneshot;

const MAX_REPLIES: usize = 16;

#[derive(Default)]
pub(crate) struct RuleLoads {
    pending: Cell<bool>,
    explicit: Cell<bool>,
    revision: Revision,
    replies: RefCell<Vec<oneshot::Sender<DaemonResponse>>>,
}

impl RuleLoads {
    pub(crate) fn wait_for_refresh(&self, tx: oneshot::Sender<DaemonResponse>) -> bool {
        let mut replies = self.replies.borrow_mut();
        replies.retain(|reply| !reply.is_closed());
        if replies.len() >= MAX_REPLIES {
            let _ = tx.send(Self::unavailable());
            return false;
        }
        replies.push(tx);
        true
    }

    fn unavailable() -> DaemonResponse {
        DaemonResponse::Error {
            code: ErrorCode::SubsystemUnavailable,
            message: "notification rules worker unavailable".to_string(),
        }
    }

    pub(crate) fn reply(&self, success: bool) -> bool {
        let explicit = self.explicit.take();
        for tx in self.replies.take() {
            let _ = tx.send(if success {
                DaemonResponse::Ack {
                    message: "notification rules reloaded".to_string(),
                }
            } else {
                Self::unavailable()
            });
        }
        explicit
    }

    pub(crate) fn start(&self, explicit: bool) -> Option<u64> {
        if explicit {
            self.explicit.set(true);
        }
        if self.pending.replace(true) {
            if explicit {
                self.revision.advance();
            }
            return None;
        }
        Some(self.revision.advance())
    }

    /// Exactly one worker reply owns the pending bit. A queue rejection
    /// also releases it so a later refresh can retry without a polling timer.
    pub(crate) fn finish(&self, token: u64) -> bool {
        self.pending.set(false);
        self.revision.current(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_replies_are_bounded_and_never_acknowledge_queue_rejection() {
        let loads = RuleLoads::default();
        let mut receivers = Vec::new();
        for _ in 0..MAX_REPLIES {
            let (tx, rx) = oneshot::channel();
            assert!(loads.wait_for_refresh(tx));
            receivers.push(rx);
        }
        let (tx, mut rejected) = oneshot::channel();
        assert!(!loads.wait_for_refresh(tx));
        assert!(matches!(
            rejected.try_recv().unwrap(),
            DaemonResponse::Error { .. }
        ));
        assert!(receivers[0].try_recv().is_err());
        loads.reply(true);
        for mut rx in receivers {
            assert!(matches!(rx.try_recv().unwrap(), DaemonResponse::Ack { .. }));
        }
        let (tx, mut rx) = oneshot::channel();
        assert!(loads.wait_for_refresh(tx));
        loads.reply(false);
        assert!(matches!(
            rx.try_recv().unwrap(),
            DaemonResponse::Error { .. }
        ));
    }

    #[test]
    fn bursts_never_starve_reads_and_explicit_edits_require_only_one_followup() {
        let loads = RuleLoads::default();
        let token = loads.start(false).unwrap();
        for _ in 0..1000 {
            assert!(loads.start(false).is_none());
        }
        assert!(loads.finish(token));
        let pending = loads.start(true).unwrap();
        for _ in 0..1000 {
            assert!(loads.start(true).is_none());
        }
        assert!(!loads.finish(pending));
        let retry = loads.start(true).unwrap();
        assert!(loads.finish(retry));
        assert!(loads.start(false).is_some());
    }
}
