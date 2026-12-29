//! Kernel and guest observation fixtures. Test authority changes and recovery
//! without touching a live payload, service, daemon, scheduler or configuration.

use super::*;
use crate::waydroid::tests::sample;
use std::cell::{Cell, RefCell};

struct Mock {
    state: RefCell<Snapshot>,
    writes: Cell<usize>,
    clip: bool,
    deny_restore: bool,
    external: bool,
}

impl Mock {
    fn new(app: bool) -> (Self, Change) {
        let current = sample(app);
        let change = current.change(Some(&[0, 1])).unwrap();
        (
            Self {
                state: RefCell::new(current),
                writes: Cell::new(0),
                clip: false,
                deny_restore: false,
                external: false,
            },
            change,
        )
    }
}

impl Control for Mock {
    fn inspect(&self) -> Result<Snapshot, Error> {
        Ok(self.state.borrow().clone())
    }
    fn configured(&self) -> Result<Option<Mask>, Error> {
        Ok(self.state.borrow().scope.configured.clone())
    }
    fn write(&self, value: &Option<Mask>) -> Result<(), Error> {
        self.writes.set(self.writes.get() + 1);
        let mut s = self.state.borrow_mut();
        if self.deny_restore && value.is_none() {
            return Err(Error::Denied);
        }
        s.scope.configured = value.clone();
        s.scope.effective = value.clone().unwrap_or_else(|| s.scope.parent.clone());
        if self.clip && value.is_some() {
            s.scope.effective = Mask(vec![1]);
        }
        if self.external {
            s.scope.configured = Some(Mask(vec![3]));
        }
        Ok(())
    }
}

#[test]
fn cgroup_readback_or_rollback_preserves_inherited_policy() {
    let (session, change) = Mock::new(false);
    assert_eq!(container(&session, &change), Ok(()));
    assert_eq!(session.inspect().unwrap(), *change.after());
    assert_eq!(session.writes.get(), 1);
    let (mut session, change) = Mock::new(false);
    session.clip = true;
    assert_eq!(container(&session, &change), Err(Error::Reverted));
    assert_eq!(session.writes.get(), 2);
    assert_eq!(session.inspect().unwrap(), *change.before());
}

#[test]
fn rollback_failure_and_external_updates_are_reported() {
    let (mut session, change) = Mock::new(false);
    session.clip = true;
    session.deny_restore = true;
    assert_eq!(container(&session, &change), Err(Error::Incomplete));
    let (mut session, change) = Mock::new(false);
    session.external = true;
    assert_eq!(container(&session, &change), Err(Error::Incomplete));
    assert_eq!(session.writes.get(), 1);
    assert_eq!(session.configured().unwrap(), Some(Mask(vec![3])));
    assert_eq!(container(&session, &change), Err(Error::Changed));
    assert_eq!(session.writes.get(), 1);
}

#[test]
fn after_guest_exit_parent_checks_results_and_reverts_survivors() {
    let (session, change) = Mock::new(true);
    let run = |restore: bool| {
        session.writes.set(session.writes.get() + 1);
        if restore {
            session.state.replace(change.before().clone());
        } else {
            session.state.replace(change.after().clone());
            session.state.borrow_mut().tasks[0].key += 1;
        }
        Ok(())
    };
    assert_eq!(application(&session, &change, run), Err(Error::Reverted));
    assert_eq!(session.writes.get(), 2);
    assert_eq!(
        application(&session, &change, |_| Err(Error::Incomplete)),
        Err(Error::Incomplete)
    );
    assert_eq!(
        application(&session, &change, |_| Err(Error::Unsupported)),
        Err(Error::Unsupported)
    );
}
