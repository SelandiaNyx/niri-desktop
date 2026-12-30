//! One authorized control, never a loop over CPUs. Serialize all CPU
//! helpers before opening a per-field history: a global acceleration switch
//! must not race a policy-local edit from a second account. The kernel
//! observation and the power-manager gate are rebuilt after authorization.

use super::hardware::{self, changed, invalid};
use niridesk_config::{
    cpu::{Key, Reading, Request, kernel},
    history::History,
    proof::Operation,
};
use niridesk_fs::transaction::Directory;
use std::io;

pub(super) fn execute(req: &Request, actor: u32, body: Option<String>) -> io::Result<String> {
    let root = hardware::journal("cpu")?;
    apply(
        &root,
        req,
        actor,
        body.as_deref(),
        kernel::observe,
        kernel::change,
    )
}

fn apply(
    root: &Directory,
    req: &Request,
    actor: u32,
    body: Option<&str>,
    observe: impl Fn(Key) -> io::Result<Reading>,
    change: impl Fn(&Reading, &Reading) -> io::Result<()>,
) -> io::Result<String> {
    root.require_private()?;
    let _all_cpu = root.lock()?;
    let scope = req.key.scope();
    let dir = root.child(scope.as_ref(), true, true)?;
    let history = History::begin(&dir, &scope, actor, &req.base)?;
    let old = observe(req.key).map_err(|_| changed())?;
    if old.key() != req.key || old.version() != req.base {
        return Err(changed());
    }
    let value = match (req.operation, body) {
        (Operation::Save, Some(value)) => value,
        (Operation::Undo, None) => history
            .undo(&req.nonce)
            .map_err(|_| changed())?
            .original()
            .ok_or_else(invalid)?,
        _ => return Err(invalid()),
    };
    let next = old.change(value).ok_or_else(invalid)?;
    if next.version() != req.desired {
        return Err(invalid());
    }
    let backup = history.prepare(req.operation, &req.nonce, Some(old.current()))?;
    let verify = || {
        root.verify()?;
        dir.verify()
    };
    verify()?;
    hardware::commit(
        &old,
        &next,
        || observe(req.key),
        change,
        || {
            verify()?;
            backup.complete(&req.desired)
        },
    )?;
    Ok(req.desired.clone())
}

#[cfg(test)]
mod tests;
