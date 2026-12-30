//! Single-attribute CPUFreq transactions. Rebuild the topology around the
//! bounded manager check and compare the pinned descriptor immediately
//! before writing. No request carries a path or a caller-chosen program.

mod review;
mod scan;
#[cfg(test)]
mod tests;

use super::{Inventory, Key, Reading};
use crate::{
    power_policy::{self, Domain, Issue},
    sysfs::{Sysfs, changed, denied, identity},
};
use scan::State;
use std::io::{self, ErrorKind, Write};

type Gate = Result<String, Issue>;

fn approve() -> Gate {
    power_policy::inspect(Domain::Cpu)
}

fn capture(kernel: &Sysfs, check: impl FnOnce() -> Gate) -> io::Result<(State, Gate)> {
    let state = State::read(kernel)?;
    if !state.candidate() {
        return Ok((state, Err(Issue::Unavailable)));
    }
    let gate = check();
    // Any ownership, hotplug or policy change while querying the manager
    // invalidates this observation. Never retry a stale request implicitly.
    if state != State::read(kernel)? {
        return Err(changed());
    }
    Ok((state, gate))
}

fn confirmed(state: &State, gate: &Gate, key: Key) -> io::Result<Reading> {
    state
        .inventory(gate)
        .controls()
        .find(|control| control.key == key)
        .and_then(|control| control.action.clone().ok())
        .ok_or_else(changed)
}

fn change_in(
    kernel: &Sysfs,
    old: &Reading,
    next: &Reading,
    check: impl FnOnce() -> Gate,
) -> io::Result<()> {
    if old.change(next.current()).as_ref() != Some(next) {
        return Err(denied());
    }
    let key = old.key();
    let mut pinned = scan::pin(kernel, key)?;
    let (mut state, gate) = capture(kernel, check)?;
    if confirmed(&state, &gate, key)? != *old {
        return Err(changed());
    }
    let target = state
        .policies
        .iter_mut()
        .flat_map(|row| {
            std::iter::once(&mut row.governor)
                .chain(&mut row.preference)
                .chain(&mut row.boost)
        })
        .chain(&mut state.globals)
        .find(|field| field.key == key)
        .ok_or_else(changed)?;
    if identity(&pinned)? != target.attr.node {
        return Err(changed());
    }
    target.attr.value = next.current().to_owned();

    // One write syscall on the same open instance. A short write can have
    // side effects, so never continue its suffix or issue a second command.
    let body = format!("{}\n", next.current());
    if pinned.write(body.as_bytes())? != body.len() {
        return Err(ErrorKind::WriteZero.into());
    }
    // Immediately check even unrelated policy values for accidental
    // coupling. The caller also repeats the manager check and exact readback
    // before recording the authorized result. Never overwrite a third state.
    if State::read(kernel).as_ref().ok() != Some(&state) {
        return Err(ErrorKind::Other.into());
    }
    Ok(())
}

/// Blocking. Invoke only from a worker after the user opens CPU controls.
pub fn scan() -> io::Result<Inventory> {
    let (state, gate) = capture(&Sysfs::system()?, approve)?;
    Ok(state.inventory(&gate))
}

pub fn observe(key: Key) -> io::Result<Reading> {
    let (state, gate) = capture(&Sysfs::system()?, approve)?;
    confirmed(&state, &gate, key)
}

pub fn change(old: &Reading, next: &Reading) -> io::Result<()> {
    change_in(&Sysfs::system()?, old, next, approve)
}
