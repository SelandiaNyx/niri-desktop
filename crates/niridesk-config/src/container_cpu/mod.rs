//! Run-only resource changes on a single local container. The model binds
//! the monitor, init, member and thread set, host boot, cgroup chain and both
//! controllers to each review. No engine calls, no persisted settings, no
//! controller enablement, process moves or sibling/parent mutations.
//!
//! The system helper has its own authenticated history. User containers
//! can only use already delegated controls as their original account.

mod group;
mod identity;
mod members;
mod request;
#[cfg(test)]
mod tests;
mod values;

pub use identity::{Birth, InventoryStart, verify_system_actor};
pub use request::{Engine, Key, LIMIT, Request, VERSION};
pub use values::{Limit, Quota};

use crate::proof::{self, Operation};
use group::{Group, Layer};
use members::Members;
use std::{
    fs::Metadata,
    io::{self, ErrorKind, Write},
    os::unix::fs::MetadataExt,
};
use values::Mask;

fn changed() -> io::Error {
    ErrorKind::AlreadyExists.into()
}
fn denied() -> io::Error {
    ErrorKind::PermissionDenied.into()
}
fn unavailable() -> io::Error {
    ErrorKind::Unsupported.into()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Stamp {
    dev: u64,
    ino: u64,
    uid: u32,
    gid: u32,
    mode: u32,
}
impl Stamp {
    fn of(m: &Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            uid: m.uid(),
            gid: m.gid(),
            mode: m.mode(),
        }
    }
    fn allows(self, owner: u32) -> bool {
        self.uid == owner && self.mode & 0o200 != 0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reading {
    key: Key,
    boot: Vec<u8>,
    path: String,
    chain: Vec<Layer>,
    members: Members,
    writable: bool,
    reset: bool,
}

impl Reading {
    pub fn key(&self) -> &Key {
        &self.key
    }
    pub fn origin(&self) -> Option<Birth> {
        self.members.birth(self.key.init)
    }
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn version(&self) -> String {
        proof::content("container-cpu-v1", Some(&format!("{self:?}")))
    }
    /// A fresh undo review can follow legitimate thread churn. Bind the
    /// exact installed settings, controller owners, monitor, init, boot and
    /// entire parent chain. The actual undo still uses the full version
    /// above, including every newly inspected process and thread.
    pub fn receipt(&self) -> String {
        let stable = (
            &self.key,
            &self.boot,
            &self.path,
            &self.chain,
            &self.members.monitor,
            self.origin(),
            self.writable,
            self.reset,
        );
        proof::content("container-cpu-receipt-v1", Some(&format!("{stable:?}")))
    }
    pub fn counts(&self) -> (usize, usize) {
        self.members.count()
    }
    pub fn effective(&self) -> &str {
        self.chain
            .last()
            .map(|g| g.effective.text.as_str())
            .unwrap_or_default()
    }
    pub fn core_ids(&self) -> &[u32] {
        self.chain
            .last()
            .map(|g| g.effective.ids.as_slice())
            .unwrap_or_default()
    }
    pub fn parent(&self) -> &str {
        self.chain
            .iter()
            .rev()
            .nth(1)
            .map(|g| g.effective.text.as_str())
            .unwrap_or_default()
    }
    pub fn configured(&self) -> Option<&str> {
        self.chain.last()?.mask.as_ref().map(|m| m.1.as_str())
    }
    pub fn quota(&self) -> Option<Quota> {
        self.chain.last()?.quota.as_ref().map(|q| q.1)
    }
    pub fn ancestor_cap(&self) -> Option<Quota> {
        self.chain
            .iter()
            .rev()
            .skip(1)
            .filter_map(|g| g.quota.as_ref())
            .map(|q| q.1)
            .filter(|q| q.micros.is_some())
            .reduce(|a, b| if a.less(&b) { a } else { b })
    }
    pub fn custom_affinity(&self) -> bool {
        !self.members.uniform()
    }

    pub fn protected_inheritance(&self) -> bool {
        self.configured() == Some("") && !self.reset
    }

    pub fn can_edit(&self, limit: &Limit) -> bool {
        let Some(leaf) = self.chain.last() else {
            return false;
        };
        let uid = self.key.engine.owner();
        if !self.writable || !leaf.node.allows(uid) {
            return false;
        }
        match limit {
            Limit::Cores(_) => {
                !self.protected_inheritance()
                    && self.members.uniform()
                    && leaf.mask.as_ref().is_some_and(|r| r.0.allows(uid))
            }
            Limit::Time(_) => {
                self.members.fair()
                    && leaf
                        .quota
                        .as_ref()
                        .is_some_and(|q| q.0.allows(uid) && q.2 == 0)
            }
        }
    }

    pub fn original(&self, selected: &Limit) -> Option<Limit> {
        match selected {
            Limit::Cores(_) => Some(Limit::Cores(self.configured()?.to_owned())),
            Limit::Time(_) => Some(Limit::Time(self.quota()?.micros)),
        }
    }

    /// Only the exact previous value saved by the transaction may widen
    /// a limit. A normal save can only reduce current capacity.
    pub fn plan(&self, op: Operation, limit: &Limit) -> Option<Self> {
        if !self.can_edit(limit) {
            return None;
        }
        let mut next = self.clone();
        let leaf = next.chain.last_mut()?;
        match limit {
            Limit::Cores(raw) => {
                if raw.is_empty() && !self.reset {
                    return None;
                }
                let parent = Mask::parse(self.parent())?;
                let mask = if raw.is_empty() {
                    parent.clone()
                } else {
                    Mask::parse(raw)?
                };
                if !mask.within(&parent) || mask == leaf.effective {
                    return None;
                }
                if op == Operation::Save && !mask.within(&leaf.effective) {
                    return None;
                }
                leaf.mask.as_mut()?.1 = raw.clone();
                leaf.effective = mask;
            }
            Limit::Time(micros) => {
                let previous = self.quota()?;
                let target = Quota {
                    micros: *micros,
                    period: previous.period,
                };
                let full = Quota {
                    micros: Some(previous.period * leaf.effective.ids.len() as u64),
                    period: previous.period,
                };
                if previous == target
                    || micros.is_some_and(|v| !(1000..=i64::MAX as u64 / 1000).contains(&v))
                    || (op == Operation::Save
                        && (!target.less(&previous)
                            || !target.less(&full)
                            || self.ancestor_cap().is_some_and(|cap| !target.less(&cap))))
                {
                    return None;
                }
                leaf.quota.as_mut()?.1 = target;
            }
        }
        Some(next)
    }
}

pub fn observe(key: &Key) -> io::Result<Reading> {
    if key.engine != Engine::SystemDocker && !identity::writer_access(key) {
        return Err(denied());
    }
    // A private root mapping cannot establish system authority. Mount
    // aliases below cgroup2 are separately excluded by openat2.
    let pid = rustix::process::getpid().as_raw_nonzero().get();
    for name in ["uid_map", "gid_map"] {
        if !identity::text(pid, name)?
            .split_ascii_whitespace()
            .eq(["0", "0", "4294967295"])
        {
            return Err(denied());
        }
    }
    let before = identity::pin(key.init, false)?;
    let state = Group::open(key)?.inspect(key)?;
    if state.origin().map(|b| b.pidfs) != Some(before.metadata()?.ino()) {
        return Err(changed());
    }
    Ok(state)
}

/// One kernfs buffer, never a truncate, partial continuation or retry.
/// Authorization, backup and readback belong to the caller. Retain the
/// checked target descriptor so a path replacement cannot redirect it.
pub fn change(
    old: &Reading,
    next: &Reading,
    selected: &Limit,
    active: impl FnOnce() -> bool,
) -> io::Result<()> {
    let key = &old.key;
    if !identity::writer_access(key) || old.plan(Operation::Undo, selected).as_ref() != Some(next) {
        return Err(denied());
    }
    let pin = identity::pin(key.init, false)?;
    let group = Group::open(key)?;
    if group.chain != old.chain || group.path != old.path || !group.writable {
        return Err(changed());
    }
    let mut leaf = group.target(key, selected)?;
    let body = selected.write_value();
    if body.len() > LIMIT
        || pin.metadata()?.ino() != old.origin().ok_or_else(changed)?.pidfs
        || observe(key)? != *old
        || !active()
    {
        return Err(changed());
    }
    if leaf.write(body.as_bytes())? != body.len() {
        return Err(ErrorKind::WriteZero.into());
    }
    Ok(())
}
