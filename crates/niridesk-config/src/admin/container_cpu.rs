//! System Docker only. The root helper never calls an engine, accepts a
//! cgroup path, reads a user receipt or handles user-owned delegations. It
//! independently identifies the monitor, namespace and entire live leaf.

use super::hardware::{self, changed, invalid};
use niridesk_config::{
    container_cpu::{self as kernel, Engine, Limit, Request},
    history::History,
    proof::Operation,
};
use std::io;

pub(super) fn execute(request: &Request, actor: u32, body: Option<String>) -> io::Result<String> {
    if request.key.engine() != Engine::SystemDocker || actor == 0 {
        return Err(invalid());
    }
    kernel::verify_system_actor(actor)?;
    let root = hardware::journal("container-cpu")?;
    root.require_private()?;
    let scope = request.key.scope();
    // A single leaf has one writer across both controls and all accounts.
    // A second policy must not invalidate a pending inverse half-way through.
    let dir = root.child(scope.as_ref(), true, true)?;
    let observe = || kernel::observe(&request.key);
    let old = observe().map_err(|_| changed())?;
    if old.version() != request.base {
        return Err(changed());
    }
    let history = History::begin(&dir, &scope, actor, &old.receipt())?;
    let raw = match (request.operation, body.as_deref()) {
        (Operation::Save, Some(s)) => s,
        (Operation::Undo, None) => history
            .undo(&request.nonce)
            .map_err(|_| changed())?
            .original()
            .ok_or_else(invalid)?,
        _ => return Err(invalid()),
    };
    let selected = Limit::parse(raw).ok_or_else(invalid)?;
    let next = old.plan(request.operation, &selected).ok_or_else(invalid)?;
    if next.version() != request.desired {
        return Err(invalid());
    }
    let original = old.original(&selected).ok_or_else(invalid)?;
    let prepared = history.prepare(request.operation, &request.nonce, Some(&original.encode()))?;
    let verify = || {
        root.verify()?;
        dir.verify()
    };
    verify()?;
    hardware::commit(
        &old,
        &next,
        observe,
        |from, to| {
            let value = if from == &old { &selected } else { &original };
            kernel::change(from, to, value, || {
                verify().is_ok() && (from == &next || kernel::verify_system_actor(actor).is_ok())
            })
        },
        || {
            verify()?;
            prepared.complete(&next.receipt())
        },
    )?;
    Ok(request.desired.clone())
}
