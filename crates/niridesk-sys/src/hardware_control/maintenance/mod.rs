//! Two Studio maintenance rows. A running service and a boot link are
//! separate settings. Switching either requires a concrete package-owned
//! unit and a verified activation partner. The ordinary service authority
//! controls the job and its Polkit conversation; no caller provides argv.

mod inventory;
#[cfg(test)]
mod tests;
mod transaction;
mod verify;

use crate::systemd_ctrl::{ServiceError, ServicePlan};
use inventory::Inventory;
use verify::Evidence;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaintenanceKind {
    Memory,
    Trim,
}

impl MaintenanceKind {
    pub const fn unit(self) -> &'static str {
        match self {
            Self::Memory => "systemd-oomd.service",
            Self::Trim => "fstrim.timer",
        }
    }
    const fn package(self) -> &'static str {
        match self {
            Self::Memory => "systemd",
            Self::Trim => "util-linux",
        }
    }
    const fn companion(self) -> &'static str {
        match self {
            Self::Memory => "systemd-oomd.socket",
            Self::Trim => "fstrim.service",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaintenanceField {
    Running,
    Startup,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaintenanceIssue {
    Missing,
    Unavailable,
    PairedStartup,
    Linked,
    Custom,
    Competing,
    Busy,
    Failed,
    Changed,
    Cancelled,
    Denied,
    Unconfirmed,
    Snapshot,
}

impl From<ServiceError> for MaintenanceIssue {
    fn from(error: ServiceError) -> Self {
        use ServiceError::*;
        match error {
            Cancelled => Self::Cancelled,
            Denied => Self::Denied,
            Busy => Self::Busy,
            Missing | Incomplete | Unavailable => Self::Unavailable,
            Linked | Fixed => Self::Linked,
            Reload | Changed => Self::Changed,
            Timeout | Failed | Unverified => Self::Unconfirmed,
            Snapshot => Self::Snapshot,
            _ => Self::Custom,
        }
    }
}

/// Only the passive list queries populate the switches. Failure to find
/// an installed unit, a masked file and a reliable "off" are distinct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaintenanceStatus {
    kind: MaintenanceKind,
    state: Result<Inventory, MaintenanceIssue>,
}
impl MaintenanceStatus {
    pub fn kind(&self) -> MaintenanceKind {
        self.kind
    }
    pub fn value(&self, field: MaintenanceField) -> Option<bool> {
        self.state.as_ref().ok()?.primary.value(field)
    }
    pub fn issue(&self, field: MaintenanceField) -> Option<MaintenanceIssue> {
        match &self.state {
            Err(reason) => Some(*reason),
            Ok(data) => data.issue(self.kind, field),
        }
    }
    pub fn companion_running(&self) -> Option<bool> {
        self.state
            .as_ref()
            .ok()?
            .companion
            .value(MaintenanceField::Running)
    }
}

pub async fn read_maintenance_status(kind: MaintenanceKind) -> MaintenanceStatus {
    MaintenanceStatus {
        kind,
        state: inventory::read(kind).await,
    }
}

#[derive(Clone)]
pub struct MaintenanceChange {
    prior: MaintenanceStatus,
    field: MaintenanceField,
    value: bool,
    plan: ServicePlan,
    evidence: Evidence,
}
impl MaintenanceChange {
    pub fn kind(&self) -> MaintenanceKind {
        self.prior.kind
    }
    pub fn field(&self) -> MaintenanceField {
        self.field
    }
    pub fn target(&self) -> bool {
        self.value
    }
    pub fn matches(&self, current: &MaintenanceStatus) -> bool {
        self.prior == *current && current.issue(self.field).is_none()
    }
    pub fn companion_running(&self) -> bool {
        self.prior.companion_running().unwrap_or(false)
    }
}

pub struct MaintenanceOutcome {
    pub status: MaintenanceStatus,
    /// A verified setting can lack an exact inverse, e.g. when a socket
    /// was started as a dependency. No inverse can recreate trimmed data
    /// or a process killed while the service was running.
    pub result: Result<Option<MaintenanceChange>, MaintenanceIssue>,
}
