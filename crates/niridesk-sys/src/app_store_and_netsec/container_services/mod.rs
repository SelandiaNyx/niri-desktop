//! System manager tiles for Docker, Podman API, Waydroid and libvirt.
//! The current user's alternatives are independently visible and never
//! modified. Only explicit actions collect narrowly scoped workload evidence.
//! Service snapshots, authorization, readback and receipts use systemd_ctrl.

#[cfg(test)]
mod tests;
mod transaction;
mod transport;
use crate::systemd_ctrl::{self, ServiceError, ServicePlan};
pub use niridesk_config::services::container::{
    Activity, Kind, Phase, Reason, Startup, managed as requires_container_review,
};
use niridesk_config::services::{SystemdUnitAction as Action, container::Inventory};
use std::sync::Arc;
pub(crate) use transaction::Gate;
pub use transaction::Review;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    Restricted(Reason),
    Cancelled,
    Denied,
    Linked,
    Skipped,
    Unverified,
}
impl From<Reason> for Issue {
    fn from(reason: Reason) -> Self {
        Self::Restricted(reason)
    }
}
impl From<ServiceError> for Issue {
    fn from(error: ServiceError) -> Self {
        match error {
            ServiceError::Cancelled => Self::Cancelled,
            ServiceError::Denied | ServiceError::Missing => Self::Denied,
            ServiceError::Skipped => Self::Skipped,
            ServiceError::Fixed | ServiceError::Linked => Self::Linked,
            ServiceError::Busy => Reason::Busy.into(),
            ServiceError::Changed => Reason::Changed.into(),
            ServiceError::Failed
            | ServiceError::Timeout
            | ServiceError::Snapshot
            | ServiceError::Unverified => Self::Unverified,
            ServiceError::Unavailable | ServiceError::Incomplete => Reason::Unavailable.into(),
            _ => Reason::External.into(),
        }
    }
}

type Result<T> = std::result::Result<T, Issue>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Runtime,
    Startup,
}

impl Field {
    pub const ALL: [Self; 2] = [Self::Runtime, Self::Startup];
    fn action(self, on: bool) -> Action {
        match (self, on) {
            (Self::Runtime, true) => Action::Start,
            (Self::Runtime, false) => Action::Stop,
            (Self::Startup, true) => Action::Enable,
            (Self::Startup, false) => Action::Disable,
        }
    }
}

/// One immutable read. Errors are per-engine and per-scope. In particular a
/// missing service, a failed status read and a stopped service are distinct.
#[derive(Clone, PartialEq, Eq)]
pub struct Report {
    kind: Kind,
    system: Result<Arc<Inventory>>,
    user: Result<Arc<Inventory>>,
    socket: Result<Option<(u64, u64)>>,
    helper: bool,
    receipt: Option<Action>,
}

impl Report {
    pub fn kind(&self) -> Kind {
        self.kind
    }
    fn state(&self) -> Result<&Inventory> {
        self.system.as_deref().map_err(|e| *e)
    }
    pub fn activity(&self) -> Result<Activity> {
        self.state().map(Inventory::main)
    }
    pub fn user_activity(&self) -> Result<Activity> {
        self.user.as_deref().map(Inventory::main).map_err(|e| *e)
    }
    pub fn user_alternative(&self) -> Result<bool> {
        Ok(self.user.as_ref().map_err(|e| *e)?.alternative() || self.socket?.is_some())
    }
    pub fn alternate_system(&self) -> bool {
        self.state().is_ok_and(Inventory::alternative)
    }
    pub fn socket_active(&self) -> bool {
        self.state().is_ok_and(Inventory::socket_active)
    }

    pub fn value(&self, field: Field) -> Result<bool> {
        let status = self.activity()?;
        match (field, status.phase) {
            (_, Phase::Missing) => Err(Reason::Missing.into()),
            (_, Phase::Busy) => Err(Reason::Busy.into()),
            (Field::Runtime, state) => Ok(state == Phase::Running),
            (Field::Startup, _) => match status.startup {
                Startup::On => Ok(true),
                Startup::Off => Ok(false),
                Startup::Fixed => Err(Issue::Linked),
            },
        }
    }
    fn permits(&self, action: Action) -> Result<()> {
        self.state()?.permits(action)?;
        // Starting a system engine behind a user's local engine silently
        // changes the scope. A separately reviewed disable is still safe.
        if matches!(action, Action::Start | Action::Enable) && self.user_alternative()? {
            return Err(Reason::Alternative.into());
        }
        if !self.helper {
            return Err(Issue::Denied);
        }
        Ok(())
    }
    pub fn change(&self, field: Field) -> Result<Change> {
        let action = field.action(!self.value(field)?);
        self.permits(action)?;
        Ok(Change {
            state: self.clone(),
            field,
            action,
            inverse: None,
            receipt: false,
        })
    }
    pub fn startup_undo(&self) -> Option<Change> {
        let mut change = self.change(Field::Startup).ok()?;
        if self.receipt != Some(change.action) {
            return None;
        }
        change.receipt = true;
        Some(change)
    }
}

#[derive(Clone)]
pub struct Change {
    state: Report,
    field: Field,
    action: Action,
    inverse: Option<ServicePlan>,
    receipt: bool,
}
impl Change {
    pub fn kind(&self) -> Kind {
        self.state.kind
    }
    pub fn field(&self) -> Field {
        self.field
    }
    pub fn enable(&self) -> bool {
        matches!(self.action, Action::Start | Action::Enable)
    }
    pub fn matches(&self, current: &Report) -> bool {
        self.state == *current && current.permits(self.action).is_ok()
    }
}

pub async fn read_all() -> [Report; 4] {
    tokio::task::spawn_blocking(transport::read_all)
        .await
        .unwrap_or_else(|_| {
            Kind::ALL.map(|kind| Report {
                kind,
                system: Err(Reason::Unavailable.into()),
                user: Err(Reason::Unavailable.into()),
                socket: Err(Reason::Unavailable.into()),
                helper: false,
                receipt: None,
            })
        })
}

/// The live inventory card uses only these two installation hints before
/// the user requests a query. Never inspect a daemon at Studio startup.
pub async fn installed_clients() -> crate::ContainerVirtReport {
    tokio::task::spawn_blocking(|| crate::ContainerVirtReport {
        docker_installed: crate::cmd_env::resolve_polkit_target("docker").is_some(),
        podman_installed: crate::cmd_env::resolve_polkit_target("podman").is_some(),
        ..Default::default()
    })
    .await
    .unwrap_or_default()
}
