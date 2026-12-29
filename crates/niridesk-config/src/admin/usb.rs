//! USB runtime scope only. The fixed /run journal is per attribute and
//! address. It is checked against the actual current instance, actor and
//! nonce on undo. The caller cannot specify paths, send an inverse, modify
//! delay or install rules. No shell, reboot or global device trigger.

use super::hardware::{self, changed, invalid};
use niridesk_config::{
    history::History,
    proof::Operation,
    usb::{Key, Reading, Request, kernel},
};
use niridesk_fs::transaction::Directory;
use std::io;

trait Access {
    fn observe(&self, key: &Key) -> io::Result<Reading>;
    fn change(&self, old: &Reading, next: &Reading) -> io::Result<()>;
}

struct Usb;
impl Access for Usb {
    fn observe(&self, key: &Key) -> io::Result<Reading> {
        kernel::observe(key)
    }
    fn change(&self, old: &Reading, next: &Reading) -> io::Result<()> {
        kernel::change(old, next)
    }
}

pub(super) fn execute(req: &Request, actor: u32, body: Option<String>) -> io::Result<String> {
    let state = hardware::journal(&req.key.scope())?;
    apply(&Usb, &state, req, actor, body.as_deref())
}

fn apply(
    usb: &impl Access,
    state: &Directory,
    req: &Request,
    actor: u32,
    body: Option<&str>,
) -> io::Result<String> {
    state.require_private()?;
    let scope = req.key.scope();
    let history = History::begin(state, &scope, actor, &req.base)?;
    // Re-open after authentication. Reusing the port number or matching
    // VID:PID alone cannot match the reviewed instance and attribute.
    let old = usb.observe(&req.key).map_err(|_| changed())?;
    if old.key() != &req.key || old.version() != req.base {
        return Err(changed());
    }
    let next = old.opposite();
    let expected = match (req.operation, body) {
        (Operation::Save, Some(text)) => text,
        (Operation::Undo, None) => history
            .undo(&req.nonce)
            .map_err(|_| changed())?
            .original()
            .ok_or_else(invalid)?,
        _ => return Err(invalid()),
    };
    if next.version() != req.desired || next.value().text() != expected {
        return Err(invalid());
    }
    let backup = history.prepare(req.operation, &req.nonce, Some(old.value().text()))?;
    state.verify()?;
    commit(usb, &old, &next, || {
        state.verify()?;
        backup.complete(&req.desired)
    })?;
    Ok(req.desired.clone())
}

fn commit(
    usb: &impl Access,
    old: &Reading,
    next: &Reading,
    finish: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    hardware::commit(
        old,
        next,
        || usb.observe(old.key()),
        |a, b| usb.change(a, b),
        finish,
    )
}

#[cfg(test)]
mod tests;
