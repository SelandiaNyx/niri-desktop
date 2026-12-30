//! One worker and one latest pending intent per kind of process detail.
//! Argument previews and regular inspection have independent instances so
//! an ordinary refresh can never queue or reveal a hidden argument preview.

use std::cell::Cell;

#[derive(Default)]
pub(super) struct Requests {
    busy: Cell<bool>,
    pending: Cell<bool>,
    serial: Cell<u64>,
}

pub(super) enum Completion {
    Apply,
    Retry,
    Ignore,
}

impl Requests {
    pub(super) fn current(&self, serial: u64) -> bool {
        self.serial.get() == serial
    }

    pub(super) fn retire(&self) {
        self.serial.set(self.serial.get().wrapping_add(1));
        self.pending.set(false);
        // A started read still occupies the lane across a quick hide/show.
    }

    pub(super) fn begin(&self) -> Option<u64> {
        self.retire();
        if self.busy.replace(true) {
            self.pending.set(true);
            None
        } else {
            Some(self.serial.get())
        }
    }

    pub(super) fn finish(&self, serial: u64) -> Completion {
        self.busy.set(false);
        if self.pending.replace(false) {
            Completion::Retry
        } else if self.current(serial) {
            Completion::Apply
        } else {
            Completion::Ignore
        }
    }
}
