//! Network time has two independent effects: running a clock service and
//! installing its boot links. timedated.SetNTP may stop or disable every
//! other configured daemon, so it cannot implement a one-service review.
//! Use the existing package-bound service transaction. Time itself and the
//! synchronization result cannot be rolled back by an inverse service action.

mod providers;
mod transaction;

use crate::systemd_ctrl::{ServiceError, ServicePlan};
use providers::{Inventory, Provider};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeSyncField {
    Running,
    Startup,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeSyncIssue {
    Missing,
    Custom,
    Multiple,
    Unavailable,
    Busy,
    Changed,
    Cancelled,
    Unauthorized,
    Linked,
    Unconfirmed,
    NoUndo,
}

impl From<ServiceError> for TimeSyncIssue {
    fn from(error: ServiceError) -> Self {
        use ServiceError::*;
        match error {
            Cancelled => Self::Cancelled,
            Denied => Self::Unauthorized,
            Busy => Self::Busy,
            Changed | Reload => Self::Changed,
            Linked | Fixed => Self::Linked,
            Missing | Unavailable | Incomplete => Self::Unavailable,
            Timeout | Failed | Unverified => Self::Unconfirmed,
            _ => Self::Custom,
        }
    }
}

#[derive(Clone)]
pub struct TimeSyncStatus {
    selection: Result<(Inventory, Provider), TimeSyncIssue>,
    aggregate: Option<bool>,
    synchronized: Option<bool>,
}

impl TimeSyncStatus {
    pub fn issue(&self) -> Option<TimeSyncIssue> {
        self.selection.as_ref().err().copied()
    }
    pub fn unit(&self) -> Option<&'static str> {
        self.selection.as_ref().ok().map(|(_, p)| p.unit)
    }
    pub fn value(&self, field: TimeSyncField) -> Option<bool> {
        match &self.selection {
            Ok((inventory, p)) => inventory.entries.get(p)?.get(field),
            Err(_) if field == TimeSyncField::Running => self.aggregate,
            _ => None,
        }
    }
    pub fn synchronized(&self) -> Option<bool> {
        self.synchronized
    }
}

#[derive(Clone)]
pub struct TimeSyncChange {
    baseline: Inventory,
    provider: Provider,
    field: TimeSyncField,
    value: bool,
    plan: ServicePlan,
}

impl TimeSyncChange {
    pub fn matches(&self, status: &TimeSyncStatus) -> bool {
        status
            .selection
            .as_ref()
            .is_ok_and(|(data, p)| *p == self.provider && data == &self.baseline)
    }
    pub async fn refresh(&self) -> TimeSyncStatus {
        observe(Some(self.provider)).await
    }
    pub fn unit(&self) -> &'static str {
        self.provider.unit
    }
    pub fn field(&self) -> TimeSyncField {
        self.field
    }
    pub fn target(&self) -> bool {
        self.value
    }
}

pub struct TimeSyncOutcome {
    pub status: TimeSyncStatus,
    /// The inverse is provided only if the exact state was confirmed.
    pub inverse: Result<TimeSyncChange, TimeSyncIssue>,
}

async fn observe(preferred: Option<Provider>) -> TimeSyncStatus {
    // Neither query starts a time daemon. An unavailable timedated means
    // unknown clock synchronization, never "synchronized" from unit activity.
    let (inventory, (aggregate, synchronized)) = tokio::join!(
        providers::inventory(),
        super::timedated::status(super::bus::Activation::Passive)
    );
    let selection = inventory.and_then(|inventory| {
        let selected = inventory.select(preferred, aggregate)?;
        Ok((inventory, selected))
    });
    TimeSyncStatus {
        selection,
        aggregate,
        synchronized,
    }
}

/// Explicit inspection. A summary from the passive OS probe alone is not
/// sufficient authority for starting a service or editing its installation.
pub async fn read_time_sync_status() -> TimeSyncStatus {
    observe(None).await
}
