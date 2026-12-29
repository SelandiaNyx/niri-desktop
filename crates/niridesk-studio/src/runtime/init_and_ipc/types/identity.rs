//! Window-local receipts for identity and maintenance controls. The auth
//! operation may finish after a language or page rebuild. A logical writer
//! owns the completion ticket; only the latest view receives its result.
//! Subscribers capture a weak view. No widget or credential is retained.

use niridesk_sys::{
    HostnameChange, HostnameIssue, HostnameState, MaintenanceChange, MaintenanceField,
    MaintenanceIssue, MaintenanceStatus, TimeSyncChange, TimeSyncField, TimeSyncIssue,
    TimeSyncStatus,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub(crate) type HostHistory = History<
    HostnameChange,
    (
        (Result<HostnameState, HostnameIssue>, Option<String>),
        Result<(), HostnameIssue>,
    ),
>;
pub(crate) type ClockHistory =
    History<TimeSyncChange, (TimeSyncStatus, Result<(TimeSyncField, bool), TimeSyncIssue>)>;
pub(crate) type MaintenanceHistory = History<
    MaintenanceChange,
    (
        MaintenanceStatus,
        MaintenanceField,
        bool,
        Result<bool, MaintenanceIssue>,
    ),
>;
type Observer<V> = Rc<dyn Fn(V) -> bool>;

pub(crate) struct History<T, V> {
    view: Cell<u64>,
    writer: Cell<u64>,
    pending: Cell<bool>,
    inverse: RefCell<Option<T>>,
    unread: RefCell<Option<V>>,
    subscriber: RefCell<Option<Observer<V>>>,
}
impl<T, V> Default for History<T, V> {
    fn default() -> Self {
        Self {
            view: Cell::new(0),
            writer: Cell::new(0),
            pending: Cell::new(false),
            inverse: RefCell::new(None),
            unread: RefCell::new(None),
            subscriber: RefCell::new(None),
        }
    }
}

impl<T: Clone, V: Clone> History<T, V> {
    pub(crate) fn attach(&self, observer: impl Fn(V) -> bool + 'static) -> u64 {
        let id = self.view.get().wrapping_add(1);
        self.view.set(id);
        self.subscriber.replace(Some(Rc::new(observer)));
        id
    }
    pub(crate) fn owns(&self, id: u64) -> bool {
        self.view.get() == id
    }
    pub(crate) fn pending(&self) -> bool {
        self.pending.get()
    }
    pub(crate) fn inverse(&self) -> Option<T> {
        self.inverse.borrow().clone()
    }

    pub(crate) fn take_unread(&self, view: u64) -> Option<V> {
        if !self.owns(view) {
            return None;
        }
        self.unread.take()
    }
    pub(crate) fn begin(&self, view: u64) -> Option<u64> {
        if !self.owns(view) || self.pending.replace(true) {
            return None;
        }
        let ticket = self.writer.get().wrapping_add(1);
        self.writer.set(ticket);
        Some(ticket)
    }

    /// preserve=true keeps the prior receipt on dismissal. A verified undo
    /// consumes the receipt. A stale completion cannot replace a newer one.
    pub(crate) fn finish(&self, ticket: u64, preserve: bool, inverse: Option<T>, result: V) {
        if !self.pending() || self.writer.get() != ticket {
            return;
        }
        self.pending.set(false);
        if !preserve {
            self.inverse.replace(inverse);
        }
        let listener = self.subscriber.borrow().clone();
        if !listener.is_some_and(|notify| notify(result.clone())) {
            self.unread.replace(Some(result));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_flight_results_survive_rebuild_without_stale_widgets_or_double_submission() {
        let slot = History::<u8, u8>::default();
        let old = slot.attach(|_| panic!("detached subscriber must not be invoked"));
        let write = slot.begin(old).unwrap();
        assert!(slot.begin(old).is_none());
        let output = Rc::new(Cell::new(0));
        let weak = Rc::downgrade(&output);
        let current = slot.attach(move |result| {
            if let Some(view) = weak.upgrade() {
                view.set(result);
                true
            } else {
                false
            }
        });
        assert!(slot.pending() && slot.begin(current).is_none());
        assert!(!slot.owns(old));
        slot.finish(write, false, Some(8), 4);
        assert_eq!(slot.inverse(), Some(8));
        assert_eq!(output.get(), 4);
        assert!(slot.begin(old).is_none());
        let second = slot.begin(current).unwrap();
        slot.finish(write, false, Some(99), 99);
        assert!(slot.pending());
        assert_eq!(output.get(), 4);
        slot.finish(second, true, None, 5);
        assert_eq!(slot.inverse(), Some(8));
        assert_eq!(output.get(), 5);
        let third = slot.begin(current).unwrap();
        drop(output);
        slot.finish(third, false, None, 6);
        assert_eq!(slot.inverse(), None);
        assert!(!slot.pending());
        let replacement = slot.attach(|_| true);
        assert_eq!(slot.take_unread(current), None);
        assert_eq!(slot.take_unread(replacement), Some(6));
        assert_eq!(slot.take_unread(replacement), None);
    }
    #[test]
    fn windows_and_fields_never_share_confirmation_or_undo() {
        let one = History::<u8, ()>::default();
        let other = History::<u8, ()>::default();
        let a = one.attach(|()| true);
        let b = other.attach(|()| true);
        let t = one.begin(a).unwrap();
        assert!(!other.pending());
        let s = other.begin(b).unwrap();
        one.finish(t, false, Some(1), ());
        assert!(other.pending());
        assert_eq!(other.inverse(), None);
        other.finish(s, false, Some(2), ());
        assert_eq!((one.inverse(), other.inverse()), (Some(1), Some(2)));
    }
}
