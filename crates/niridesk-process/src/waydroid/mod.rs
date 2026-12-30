//! Runtime CPU controls for the standard Waydroid LXC payload on unified cgroups.
//! The UI can inspect a candidate without elevation. Only the installed scheduler
//! verifies the live guest, session owner and package mapping, then changes the
//! pinned cgroup file or guest threads. Never accept a pathname or TID to control.
//! No dependency on Waydroid binaries, service overrides or persistent guest files.

mod authority;
mod cgroup;
mod cpus;
mod guest;
mod inspect;
mod transaction;
mod wire;

use cpus::Mask;
pub use guest::run_guest;

/// Private re-exec of this same executable after irrevocable privilege drop.
/// A command-line flag alone can neither authorize nor identify a task.
pub const GUEST_WORKER: &str = "--waydroid-guest-v1";
use thiserror::Error;
pub use transaction::run_authorized;
pub use wire::{Change, VERSION};

const MAX_TASKS: usize = 512;
const MAX_MEMBERS: usize = 4096;

/// No free-form flags, host process selector, LXC name, or service identifier.
#[derive(Debug, Clone, Eq, PartialEq)]
pub enum Target {
    Container,
    Package(String),
}

impl Target {
    pub fn package(name: &str) -> Result<Self, Error> {
        // Android package identifiers are case sensitive. A process suffix is
        // accepted only when inspecting argv[0], never from the request.
        if name.len() > 255
            || !name.contains('.')
            || !name.split('.').all(|segment| {
                segment
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphabetic)
                    && segment
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_')
            })
        {
            return Err(Error::Invalid);
        }
        Ok(Self::Package(name.to_owned()))
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Container => "@",
            Self::Package(name) => name,
        }
    }

    pub fn inspect(&self) -> Result<Snapshot, Error> {
        if let Self::Package(name) = self {
            Self::package(name)?;
        }
        inspect::observe(self, None).map(|live| live.snapshot)
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
struct Scope {
    parent: Mask,
    configured: Option<Mask>,
    effective: Mask,
    // Derived from the pinned cgroup independently by Studio and the
    // scheduler. Never trust a client argument about kernel behavior.
    allows_inheritance: bool,
}

#[derive(Debug, Clone, Eq, PartialEq)]
struct Task {
    leader: i32,
    host: i32,
    guest: i32,
    key: u64,
    mask: Mask,
}

/// A snapshot represents the exact running instance, including the task set.
/// Mutable public fields would make it too easy to authorize a stale UI action.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Snapshot {
    target: Target,
    boot: String,
    group: u64,
    init: u64,
    scope: Scope,
    uid: u32,
    tasks: Vec<Task>,
}

impl Snapshot {
    pub fn target(&self) -> &Target {
        &self.target
    }

    pub fn allowed(&self) -> &[u32] {
        if self.tasks.is_empty() {
            &self.scope.parent.0
        } else {
            &self.scope.effective.0
        }
    }

    pub fn inherited(&self) -> bool {
        self.tasks.is_empty() && self.scope.configured.is_none()
    }

    /// An app resets to the current allowed CPUs via sched_setaffinity.
    /// A whole payload instead needs to clear a populated cpuset.cpus.
    pub fn can_reset(&self) -> bool {
        !self.tasks.is_empty() || self.scope.allows_inheritance
    }

    pub fn thread_count(&self) -> usize {
        self.tasks.len()
    }

    pub fn mixed(&self) -> bool {
        self.tasks.windows(2).any(|w| w[0].mask != w[1].mask)
    }

    /// Present the union for heterogeneous applications, explicitly identified
    /// by mixed(). The undo receipt retains each distinct per-thread setting.
    pub fn selected(&self) -> Vec<u32> {
        if self.tasks.is_empty() {
            return self.scope.effective.0.clone();
        }
        let mut visible = std::collections::BTreeSet::new();
        for task in &self.tasks {
            visible.extend(&task.mask.0);
        }
        visible.into_iter().collect()
    }
}

/// Deliberately stable private exit statuses. Do not relay kernel error strings,
/// guest-controlled input, or polkit stderr to an untranslated user-facing view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[repr(u8)]
pub enum Error {
    #[error("invalid Waydroid CPU request")]
    Invalid = 20,
    #[error("no supported running Waydroid payload")]
    Offline,
    #[error("cgroup v2 cpuset control unavailable")]
    Controller,
    #[error("Waydroid identity or session owner not verified")]
    Unverified,
    #[error("Android package not running")]
    NotRunning,
    #[error("identity or CPU settings changed")]
    Changed,
    #[error("unsupported task, topology or process handle")]
    Unsupported,
    #[error("CPU selection outside allowed set")]
    Restricted,
    #[error("Waydroid update already in progress")]
    Busy,
    #[error("update refused, initial state confirmed")]
    Reverted,
    #[error("incomplete update or rollback")]
    Incomplete,
    #[error("inspection or permission failure")]
    Denied,
    #[error("settings are already in effect")]
    Unchanged,
    #[error("restoring CPU inheritance on this live payload is not verified")]
    Inheritance,
}

impl Error {
    pub const fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(code: i32) -> Option<Self> {
        use Error::*;
        [
            Invalid,
            Offline,
            Controller,
            Unverified,
            NotRunning,
            Changed,
            Unsupported,
            Restricted,
            Busy,
            Reverted,
            Incomplete,
            Denied,
            Unchanged,
            Inheritance,
        ]
        .into_iter()
        .find(|err| i32::from(err.code()) == code)
    }
}

#[cfg(test)]
mod tests;
