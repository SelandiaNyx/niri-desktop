//! Per-thread scheduling in the verified guest PID namespace, with no guest
//! executable, mount namespace switch, shell or host TID fallback. Linux affinity
//! takes a number, not a pidfd. Restrict lookup to guest PIDs and drop to the
//! one registered Android UID before using any numbers. The parent remains outside
//! the namespace and verifies the final state independently of the child.

mod channel;
mod sandbox;
mod worker;

pub use sandbox::run_guest;
pub(super) use worker::Worker;

use super::{Error, inspect::handle};
use rustix::{
    process::Pid,
    thread::{self, CpuSet},
};

const DEADLINE_MS: u64 = 1_500;

struct Step {
    id: Pid,
    key: u64,
    old: CpuSet,
    new: CpuSet,
}

trait Scheduler {
    fn read(&self, step: &Step) -> Result<CpuSet, Error>;
    fn write(&self, step: &Step, mask: &CpuSet) -> Result<(), Error>;
}

struct Guest;

impl Guest {
    fn check(step: &Step) -> Result<(), Error> {
        if handle(step.id, true)?.1 != step.key {
            return Err(Error::Changed);
        }
        Ok(())
    }
}

impl Scheduler for Guest {
    fn read(&self, step: &Step) -> Result<CpuSet, Error> {
        Self::check(step)?;
        let mask = thread::sched_getaffinity(Some(step.id)).map_err(|_| Error::Changed)?;
        Self::check(step)?;
        Ok(mask)
    }

    fn write(&self, step: &Step, mask: &CpuSet) -> Result<(), Error> {
        Self::check(step)?;
        thread::sched_setaffinity(Some(step.id), mask).map_err(|_| Error::Denied)
    }
}

// Restore all surviving workers, even when a different one exited. Only touch
// our own written values, including an immediately kernel-clipped last write.
// Do not silently replace a new independent edit or a recycled thread.
fn restore(
    scheduler: &impl Scheduler,
    steps: &[Step],
    clipped: Option<CpuSet>,
) -> Result<(), Error> {
    let mut complete = true;
    for (n, step) in steps.iter().rev().enumerate() {
        let live = scheduler.read(step);
        if live == Ok(step.old) {
            continue;
        }
        if step.old == step.new
            || !(live == Ok(step.new) || (n == 0 && clipped.is_some_and(|c| live == Ok(c))))
            || scheduler.write(step, &step.old).is_err()
            || scheduler.read(step) != Ok(step.old)
        {
            complete = false;
        }
    }
    if !complete {
        return Err(Error::Incomplete);
    }
    Ok(())
}

fn apply(scheduler: &impl Scheduler, steps: &[Step]) -> Result<(), Error> {
    if steps.is_empty() || steps.iter().any(|s| scheduler.read(s) != Ok(s.old)) {
        return Err(Error::Changed);
    }
    for (index, step) in steps.iter().enumerate() {
        if step.old == step.new {
            continue;
        }
        if scheduler.read(step) != Ok(step.old) || scheduler.write(step, &step.new).is_err() {
            restore(scheduler, &steps[..index], None)?;
            return Err(Error::Reverted);
        }
        let confirmed = scheduler.read(step);
        if confirmed != Ok(step.new) {
            restore(scheduler, &steps[..=index], confirmed.ok())?;
            return Err(Error::Reverted);
        }
    }
    if steps.iter().any(|s| scheduler.read(s) != Ok(s.new)) {
        restore(scheduler, steps, None)?;
        return Err(Error::Reverted);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
