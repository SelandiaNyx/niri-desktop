//! Short-lived typed request for niridesk-scheduler and a local undo receipt.
//! The helper builds its own snapshot from the kernel. The opaque identity string
//! can only veto a write. No numeric host/guest ID is ever decoded from user input.
//! Undo compares the whole expected post-state before accepting prior masks.

use super::{Error, Mask, Snapshot, Target};
use crate::priority::{AUTH_TIMEOUT_MS, boot_ms, number};
use std::fmt::Write;

pub const VERSION: &str = "waydroid-v1";
const LIMIT: usize = 48 * 1024;
const INHERIT: &str = "inherit";
const TIME_FOR_WRITE_MS: u64 = 5_000;

#[derive(Debug, Clone)]
pub struct Change {
    pub(super) before: Snapshot,
    pub(super) after: Snapshot,
}

impl Change {
    pub fn before(&self) -> &Snapshot {
        &self.before
    }
    pub fn after(&self) -> &Snapshot {
        &self.after
    }

    pub fn helper_args(&self) -> Vec<String> {
        vec![
            VERSION.to_owned(),
            boot_ms().to_string(),
            self.before.target.name().to_owned(),
            self.before.seal(),
            self.after.policy(),
        ]
    }

    /// This is a previewable local record, never a capability. Restoring it is a
    /// new, independently authorized request to exactly the same running instance.
    pub fn undo_record(&self) -> String {
        format!("{}|{}", self.after.seal(), self.before.policy())
    }
}

impl Snapshot {
    fn policy(&self) -> String {
        if self.tasks.is_empty() {
            return self
                .scope
                .configured
                .as_ref()
                .map(Mask::text)
                .unwrap_or_else(|| INHERIT.into());
        }
        self.tasks
            .iter()
            .map(|task| task.mask.text())
            .collect::<Vec<_>>()
            .join("/")
    }

    fn seal(&self) -> String {
        let config = self
            .scope
            .configured
            .as_ref()
            .map(Mask::text)
            .unwrap_or_else(|| INHERIT.into());
        let mut stamp = format!(
            "{VERSION}:{}:{}:{}:{}:{}:{config}:{}:{}",
            self.boot,
            self.target.name(),
            self.group,
            self.init,
            self.scope.parent.text(),
            self.scope.effective.text(),
            self.uid
        );
        // Stable sorting by host TID is only for comparison, never lookup. pidfs
        // keys distinguish even two tasks that reused a TID in the same clock tick.
        for task in &self.tasks {
            let _ = write!(
                stamp,
                ":{}-{}-{}-{}",
                task.leader, task.host, task.guest, task.key
            );
        }
        stamp.push(':');
        stamp.push_str(&self.policy());
        stamp
    }

    pub(super) fn check_size(&self) -> Result<(), Error> {
        // Bound each execve argument independently, including a heterogeneous
        // application undo plan. Never silently truncate the thread list.
        if self.seal().len() > LIMIT {
            return Err(Error::Unsupported);
        }
        Ok(())
    }

    fn checked_change(&self, next: Self) -> Result<Change, Error> {
        if *self == next {
            return Err(Error::Unchanged);
        }
        // Shared by previews, undo records and the helper's own fresh scan.
        // Some kernels accept empty -> explicit but reject the inverse
        // while tasks remain. Never start a change we cannot reverse.
        if !self.can_reset() && (self.inherited() || next.inherited()) {
            return Err(Error::Inheritance);
        }
        self.check_size()?;
        next.check_size()?;
        Ok(Change {
            before: self.clone(),
            after: next,
        })
    }

    /// None inherits the live parent for the cgroup, or resets all current
    /// app threads to the allowed guest CPUs. Never infer inheritance from "all".
    pub fn change(&self, ids: Option<&[u32]>) -> Result<Change, Error> {
        let mask = ids.map(|n| Mask::select(n, self.allowed())).transpose()?;
        let mut next = self.clone();
        if self.tasks.is_empty() {
            next.scope.effective = mask.clone().unwrap_or_else(|| self.scope.parent.clone());
            next.scope.configured = mask;
        } else {
            let new = mask.unwrap_or_else(|| self.scope.effective.clone());
            for task in &mut next.tasks {
                task.mask = new.clone();
            }
        }
        self.checked_change(next)
    }

    fn decode_change(&self, policy: &str) -> Result<Change, Error> {
        if policy.is_empty() || policy.len() > LIMIT {
            return Err(Error::Invalid);
        }
        let mut next = self.clone();
        if self.tasks.is_empty() {
            if policy == INHERIT {
                return self.change(None);
            }
            let mask = Mask::parse(policy)?;
            if mask.text() != policy {
                return Err(Error::Invalid);
            }
            return self.change(Some(&mask.0));
        }
        let mut values = policy.split('/');
        for task in &mut next.tasks {
            let mask = Mask::parse(values.next().ok_or(Error::Invalid)?)?;
            task.mask = Mask::select(&mask.0, self.allowed())?;
        }
        if values.next().is_some() || next.policy() != policy {
            return Err(Error::Invalid);
        }
        self.checked_change(next)
    }

    pub fn undo(&self, record: &str) -> Result<Change, Error> {
        let (stamp, policy) = record.split_once('|').ok_or(Error::Invalid)?;
        if stamp != self.seal() {
            return Err(Error::Changed);
        }
        self.decode_change(policy)
    }
}

pub(super) struct Request<'a> {
    pub target: Target,
    issued: u64,
    expected: &'a str,
    policy: &'a str,
}

impl<'a> Request<'a> {
    pub fn decode(args: &'a [String], now: u64) -> Result<Self, Error> {
        let [version, time, name, stamp, policy] = args else {
            return Err(Error::Invalid);
        };
        if version != VERSION
            || stamp.is_empty()
            || stamp.len() > LIMIT
            || policy.is_empty()
            || policy.len() > LIMIT
            || !stamp.is_ascii()
            || !policy.is_ascii()
        {
            return Err(Error::Invalid);
        }
        let target = if name == "@" {
            Target::Container
        } else {
            Target::package(name)?
        };
        let issued = number(time).map_err(|_| Error::Invalid)?;
        let req = Self {
            target,
            issued,
            expected: stamp,
            policy,
        };
        req.fresh(now)?;
        Ok(req)
    }

    pub fn fresh(&self, now: u64) -> Result<(), Error> {
        if now
            .checked_sub(self.issued)
            .is_none_or(|age| age >= AUTH_TIMEOUT_MS - TIME_FOR_WRITE_MS)
        {
            return Err(Error::Changed);
        }
        Ok(())
    }

    pub fn plan(&self, current: &Snapshot) -> Result<Change, Error> {
        if self.target != current.target || self.expected != current.seal() {
            return Err(Error::Changed);
        }
        current.decode_change(self.policy)
    }
}
