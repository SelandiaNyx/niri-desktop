//! Simulated per-thread scheduler. These tests never enter a PID namespace,
//! start an elevated helper, or change a real thread's affinity.

use super::*;
use std::cell::{Cell, RefCell};

struct Sim {
    masks: RefCell<Vec<CpuSet>>,
    deny: Option<u64>,
    clip: Option<u64>,
    writes: RefCell<Vec<u64>>,
    stale: Cell<Option<u64>>,
}

impl Scheduler for Sim {
    fn read(&self, s: &Step) -> Result<CpuSet, Error> {
        if self.stale.get() == Some(s.key) {
            return Err(Error::Changed);
        }
        Ok(self.masks.borrow()[s.key as usize])
    }
    fn write(&self, s: &Step, mask: &CpuSet) -> Result<(), Error> {
        if self.deny == Some(s.key) {
            return Err(Error::Denied);
        }
        self.writes.borrow_mut().push(s.key);
        let mut value = *mask;
        if self.clip == Some(s.key) && mask == &s.new {
            value.unset(3);
        }
        self.masks.borrow_mut()[s.key as usize] = value;
        Ok(())
    }
}

fn fake() -> (Vec<Step>, Sim) {
    let mut steps = Vec::new();
    let mut masks = vec![];
    for n in 0..3 {
        let mut old = CpuSet::new();
        old.set(n);
        let mut new = CpuSet::new();
        new.set(3);
        new.set(4);
        steps.push(Step {
            id: Pid::from_raw(n as i32 + 4).unwrap(),
            key: n as u64,
            old,
            new,
        });
        masks.push(old);
    }
    (
        steps,
        Sim {
            masks: RefCell::new(masks),
            deny: None,
            clip: None,
            writes: RefCell::new(vec![]),
            stale: Cell::new(None),
        },
    )
}

#[test]
fn no_writes_on_changed_task_and_distinct_thread_masks_can_be_restored() {
    let (steps, sim) = fake();
    sim.stale.set(Some(2));
    assert_eq!(apply(&sim, &steps), Err(Error::Changed));
    assert!(sim.writes.borrow().is_empty());
    sim.stale.set(None);
    apply(&sim, &steps).unwrap();
    assert!(steps.iter().all(|s| sim.read(s) == Ok(s.new)));
    restore(&sim, &steps, None).unwrap();
    assert!(steps.iter().all(|s| sim.read(s) == Ok(s.old)));
}

#[test]
fn denied_or_silently_clipped_writes_roll_back_in_reverse_order() {
    let (steps, mut sim) = fake();
    sim.deny = Some(2);
    assert_eq!(apply(&sim, &steps), Err(Error::Reverted));
    assert_eq!(*sim.writes.borrow(), [0, 1, 1, 0]);
    assert!(steps.iter().all(|s| sim.read(s) == Ok(s.old)));
    sim.deny = None;
    sim.writes.borrow_mut().clear();
    sim.clip = Some(1);
    assert_eq!(apply(&sim, &steps), Err(Error::Reverted));
    assert_eq!(*sim.writes.borrow(), [0, 1, 1, 0]);
    assert!(steps.iter().all(|s| sim.read(s) == Ok(s.old)));
}

#[test]
fn disappearing_task_or_change_by_someone_else_never_clobbers_other_settings() {
    let (steps, sim) = fake();
    apply(&sim, &steps).unwrap();
    sim.stale.set(Some(2));
    let mut external = CpuSet::new();
    external.set(9);
    sim.masks.borrow_mut()[1] = external;
    sim.writes.borrow_mut().clear();
    assert_eq!(restore(&sim, &steps, None), Err(Error::Incomplete));
    assert_eq!(*sim.writes.borrow(), [0]);
    assert_eq!(sim.read(&steps[0]), Ok(steps[0].old));
    assert_eq!(sim.read(&steps[1]), Ok(external));
}
