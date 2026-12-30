//! CPU performance in Studio. The summary remains passive and lightweight.
//! Expanding the controls explicitly requests canonical policies, power
//! ownership checks and per-field receipts. No script or topology guessing.

mod change;
mod sample;
#[cfg(test)]
mod tests;

use crate::{
    hardware_control::journal::{Kind, Session},
    polkit,
};
pub use change::{Action, Selection};
use niridesk_config::cpu::kernel;
pub use niridesk_config::{
    cpu::{Block, Control, Inventory, Key, Policy, active_scaling},
    power_policy::Issue as PolicyIssue,
};
pub use sample::{CpuSiliconStatus, probe_cpu_silicon, probe_cpu_silicon_in};
use std::{collections::BTreeMap, io::ErrorKind};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Issue {
    Unsupported,
    Unavailable,
    Blocked(Block),
    NoHelper,
    NoSession,
    InvalidSelection,
    Changed,
    Cancelled,
    Denied,
    Unconfirmed,
}

pub struct Report {
    pub settings: Inventory,
    changes: BTreeMap<Key, Result<Action, Issue>>,
}

impl Report {
    pub fn action(&self, key: Key) -> Result<&Action, Issue> {
        self.changes
            .get(&key)
            .ok_or(Issue::Unavailable)?
            .as_ref()
            .map_err(|e| *e)
    }

    fn from_inventory(settings: Inventory, helper: bool, session: Option<Session>) -> Self {
        let changes = settings
            .controls()
            .map(|control| {
                let result = control
                    .action
                    .clone()
                    .map_err(Issue::Blocked)
                    .and_then(|current| {
                        if !helper {
                            return Err(Issue::NoHelper);
                        }
                        Action::load(current, session.clone().ok_or(Issue::NoSession)?)
                    });
                (control.key, result)
            })
            .collect();
        Self { settings, changes }
    }
}

/// Only call on a worker, on demand. An incomplete policy set remains
/// visible with its read-only reason. Never synthesize a global default.
pub fn inspect() -> Result<Report, Issue> {
    let settings = kernel::scan().map_err(|error| match error.kind() {
        ErrorKind::NotFound => Issue::Unsupported,
        ErrorKind::AlreadyExists => Issue::Changed,
        _ => Issue::Unavailable,
    })?;
    if settings.policies.is_empty() && settings.global.is_empty() {
        return Err(if settings.partial {
            Issue::Unavailable
        } else {
            Issue::Unsupported
        });
    }
    let any = settings.controls().any(|f| f.action.is_ok());
    Ok(Report::from_inventory(
        settings,
        any && polkit::config_helper_available(),
        any.then(|| Session::open(Kind::Cpu).ok()).flatten(),
    ))
}
