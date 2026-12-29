//! Polkit entry point for a single confirmed Waydroid operation. Compare against
//! a fresh, authorized observation while holding the payload lock. Require a full
//! readback or try to restore the original, reporting any unresolved change.
//! There is no persistent LXC config, monitor cgroup or service write here.

use super::{
    Change, Error, Mask, Snapshot, Target,
    guest::Worker,
    inspect::{self, Live},
    wire::Request,
};
use crate::priority::{authorized_caller, boot_ms};

struct Session {
    live: Live,
    caller: u32,
}

trait Control {
    fn inspect(&self) -> Result<Snapshot, Error>;
    fn configured(&self) -> Result<Option<Mask>, Error>;
    fn write(&self, mask: &Option<Mask>) -> Result<(), Error>;
}

impl Control for Session {
    fn inspect(&self) -> Result<Snapshot, Error> {
        inspect::scan(
            &self.live.group,
            &self.live.snapshot.target,
            Some(self.caller),
        )
        .map(|(snapshot, _)| snapshot)
    }

    fn configured(&self) -> Result<Option<Mask>, Error> {
        self.live.group.configured()
    }

    fn write(&self, mask: &Option<Mask>) -> Result<(), Error> {
        self.live.group.write(mask)
    }
}

fn container(session: &impl Control, plan: &Change) -> Result<(), Error> {
    let old = &plan.before.scope.configured;
    let next = &plan.after.scope.configured;
    if &session.configured()? != old {
        return Err(Error::Changed);
    }
    let written = session.write(next);
    if written.is_ok() && session.inspect().as_ref() == Ok(&plan.after) {
        return Ok(());
    }
    // cpuset.cpus.effective can silently differ from cpuset.cpus. Compare
    // configured separately so that the clipped case can also be rolled back.
    match session.configured() {
        Ok(value) if &value == next => session.write(old).map_err(|_| Error::Incomplete)?,
        Ok(value) if &value == old => {}
        _ => return Err(Error::Incomplete),
    }
    if session.inspect().as_ref() != Ok(&plan.before) {
        return Err(Error::Incomplete);
    }
    Err(written.err().unwrap_or(Error::Reverted))
}

fn application(
    session: &impl Control,
    plan: &Change,
    run: impl Fn(bool) -> Result<(), Error>,
) -> Result<(), Error> {
    let result = run(false);
    if result == Ok(()) && session.inspect().as_ref() == Ok(&plan.after) {
        return Ok(());
    }
    // The child rolls back immediately on a failed syscall. A parent-side
    // mismatch (new task, exit, hotplug), lost child or timeout still needs a
    // pass over every surviving, unchanged identity in the original namespace.
    if matches!(result, Ok(()) | Err(Error::Incomplete)) && run(true).is_err() {
        return Err(Error::Incomplete);
    }
    if result.is_err_and(|e| !matches!(e, Error::Incomplete | Error::Reverted)) {
        return result;
    }
    if session.inspect().as_ref() != Ok(&plan.before) {
        return Err(Error::Incomplete);
    }
    Err(Error::Reverted)
}

/// Only the installed, single-purpose scheduler calls this function. pkexec
/// supplies the host caller. The guest UID is derived after authentication.
pub fn run_authorized(args: &[String]) -> Result<(), Error> {
    let request = Request::decode(args, boot_ms())?;
    let caller = authorized_caller().map_err(|_| Error::Denied)?;
    super::authority::verify_host()?;
    let live = inspect::observe(&request.target, Some(caller))?;
    let plan = request.plan(&live.snapshot)?;
    let session = Session { live, caller };
    // The prompt may have taken most of the budget. Leave enough time to
    // verify and roll back rather than starting a write near pkexec's timeout.
    request.fresh(boot_ms())?;
    match &plan.before.target {
        Target::Container => container(&session, &plan),
        Target::Package(_) => {
            let worker = Worker::prepare(&session.live.init, &plan)?;
            application(&session, &plan, |rollback| worker.run(rollback))
        }
    }
}

#[cfg(test)]
mod tests;
