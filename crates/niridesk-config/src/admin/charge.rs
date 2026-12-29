//! Authenticated battery threshold only. An inspected instance and its
//! permitted values are re-derived from kernel data after authorization.
//! Saving can select only a preset. Undo cannot supply a new percentage.

use super::hardware::{self, changed, invalid};
use niridesk_config::{
    charge::{Key, Reading, Request, kernel, percentage},
    history::History,
    proof::Operation,
};
use niridesk_fs::transaction::Directory;
use std::io;

pub(super) fn execute(req: &Request, actor: u32, body: Option<String>) -> io::Result<String> {
    let state = hardware::journal(&req.key.scope())?;
    apply(
        &state,
        req,
        actor,
        body.as_deref(),
        kernel::observe,
        kernel::change,
    )
}

fn apply(
    state: &Directory,
    req: &Request,
    actor: u32,
    body: Option<&str>,
    observe: impl Fn(&Key) -> io::Result<Reading>,
    change: impl Fn(&Reading, &Reading) -> io::Result<()>,
) -> io::Result<String> {
    state.require_private()?;
    let scope = req.key.scope();
    let history = History::begin(state, &scope, actor, &req.base)?;
    let old = observe(&req.key).map_err(|_| changed())?;
    if old.key() != &req.key || old.version() != req.base {
        return Err(changed());
    }
    let desired = match (req.operation, body) {
        (Operation::Save, Some(v)) => v,
        (Operation::Undo, None) => history
            .undo(&req.nonce)
            .map_err(|_| changed())?
            .original()
            .ok_or_else(invalid)?,
        _ => return Err(invalid()),
    };
    let next = percentage(desired)
        .and_then(|v| old.change(v, req.operation))
        .ok_or_else(invalid)?;
    if next.version() != req.desired {
        return Err(invalid());
    }
    let backup = history.prepare(req.operation, &req.nonce, Some(&old.end().to_string()))?;
    state.verify()?;
    hardware::commit(
        &old,
        &next,
        || observe(&req.key),
        change,
        || {
            state.verify()?;
            backup.complete(&req.desired)
        },
    )?;
    Ok(req.desired.clone())
}

#[cfg(test)]
mod tests;
