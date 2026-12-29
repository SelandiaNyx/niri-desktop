//! Pure event ordering. Only one operation leaves this window at a time.
//! Coalesce following control movements into a single delta based on the
//! actual preceding result. A failed edit discards its queued successors.
//! Explicit import/reset refreshes take precedence over an old projection.

use super::{Action, AppearanceStatus as Status, Work};
use niridesk_sys::{AppearanceConfigFile as Values, AppearanceDocument as Document};
use std::{io::ErrorKind, sync::Arc};

pub(super) struct Lane {
    pub document: Option<Arc<Document>>,
    pub status: Status,
    pub committed: Values,
    pub desired: Values,
    ticket: u64,
    active: Option<Action>,
    pending: Option<Action>,
}

impl Lane {
    pub fn new(document: Option<Document>, projection: Values) -> Self {
        Self {
            status: if document.is_some() {
                Status::Ready
            } else {
                Status::Failed(ErrorKind::InvalidData)
            },
            document: document.map(Arc::new),
            desired: projection.clone(),
            committed: projection,
            ticket: 0,
            active: None,
            pending: None,
        }
    }

    pub fn offer(&mut self, action: Action) -> Option<Work> {
        if let Some(active) = self.active {
            // Never queue a click on an old undo against a newer receipt.
            // A refresh also cannot be followed by edits from its old view.
            if action == Action::External
                || (active == Action::Save
                    && action == Action::Save
                    && self.pending != Some(Action::External))
            {
                self.pending = Some(action);
            }
            return None;
        }
        self.active = Some(action);
        self.ticket = self.ticket.saturating_add(1);
        self.status = match action {
            Action::Save | Action::Undo => Status::Saving,
            Action::Refresh | Action::External => Status::Reading,
        };
        Some(Work {
            action,
            ticket: self.ticket,
            document: self.document.clone(),
            before: self.committed.clone(),
            after: self.desired.clone(),
        })
    }

    pub fn current(&self, ticket: u64) -> bool {
        self.active.is_some() && self.ticket == ticket
    }

    pub fn complete(&mut self, report: super::worker::Outcome, projected: Values) -> Option<Work> {
        let was_save = self.active.take() == Some(Action::Save);
        self.status = report.status;
        self.document = report.document;
        self.committed = projected;
        let pending = self.pending.take();
        if pending == Some(Action::External) {
            return self.offer(Action::External);
        }
        if was_save
            && matches!(self.status, Status::Applied { .. } | Status::Paused { .. })
            && pending == Some(Action::Save)
            && self.desired != self.committed
        {
            return self.offer(Action::Save);
        }
        self.desired = self.committed.clone();
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::sync_persist::appearance::worker::Outcome;

    #[test]
    fn quick_movements_share_one_successor_with_real_previous_values() {
        let mut lane = Lane::new(None, Values::default());
        lane.desired.reduced_motion = true;
        let first = lane.offer(Action::Save).unwrap();
        for n in [0.9, 1.0, 1.15] {
            lane.desired.font_scale = n;
            assert!(lane.offer(Action::Save).is_none());
        }
        assert!(lane.offer(Action::Undo).is_none());
        let next = lane
            .complete(
                Outcome {
                    document: None,
                    status: Status::Applied {
                        session: false,
                        undo: false,
                    },
                },
                first.after.clone(),
            )
            .unwrap();
        assert!(!lane.current(first.ticket));
        assert!(lane.current(next.ticket));
        assert_eq!(next.before, first.after);
        assert_eq!(next.after.font_scale, 1.15);
        assert!(next.after.reduced_motion);
    }

    #[test]
    fn stale_writes_never_replay_and_an_import_supersedes_queued_changes() {
        let mut lane = Lane::new(None, Values::default());
        for external in [false, true] {
            assert!(lane.offer(Action::Save).is_some());
            lane.desired.reduced_motion = true;
            assert!(lane.offer(Action::Save).is_none());
            if external {
                assert!(lane.offer(Action::External).is_none());
                assert!(lane.offer(Action::Save).is_none());
            }
            let outcome = Outcome {
                document: None,
                status: Status::Failed(ErrorKind::AlreadyExists),
            };
            let next = lane.complete(outcome, Values::default());
            assert_eq!(next.map(|w| w.action), external.then_some(Action::External));
            if !external {
                assert!(!lane.desired.reduced_motion);
            }
        }
    }
}
