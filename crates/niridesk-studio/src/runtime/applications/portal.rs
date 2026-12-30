//! One volatile portal inverse per application in this Studio window. The
//! privacy card and app editor invalidate each other's obsolete reviews.
//! No permission records, launch settings or credentials go to disk.

use super::Changes;
use niridesk_sys::flatpak_containers::portal::{Device, Issue, Report, Review, Undo};
use std::cell::{Cell, RefCell};

#[derive(Default)]
pub(crate) struct History {
    pub(crate) changed: Changes,
    busy: Cell<bool>,
    inverse: RefCell<Option<Undo>>,
}

impl History {
    pub(crate) fn busy(&self) -> bool {
        self.busy.get()
    }

    pub(crate) fn begin(&self) -> bool {
        if self.busy.replace(true) {
            return false;
        }
        self.changed.emit();
        true
    }

    pub(crate) fn finish(&self, result: Result<Option<Undo>, Issue>) {
        match result {
            Ok(undo) => *self.inverse.borrow_mut() = undo,
            Err(Issue::Changed | Issue::Unverified) => {
                self.inverse.take();
            }
            // A cancellation or denial did not authorize a new change.
            // Only a fresh matching read can expose the old inverse again.
            Err(_) => {}
        }
        self.busy.set(false);
        self.changed.emit();
    }

    pub(crate) fn undo_device(&self, report: &Report) -> Option<Device> {
        let mut slot = self.inverse.borrow_mut();
        let undo = slot.as_ref()?;
        if report.can_restore(undo) {
            return Some(undo.device());
        }
        // Do not revive a stale inverse if another client later happens to
        // choose the same value. A read failure alone proves no such change.
        if report.preference(undo.device()).is_ok() {
            slot.take();
        }
        None
    }

    pub(crate) fn review_undo(&self, report: &Report) -> Result<Review, Issue> {
        let inverse = self.inverse.borrow();
        report.review_undo(inverse.as_ref().ok_or(Issue::Changed)?)
    }
}
