//! Remote services share the systemd transaction engine, with one extra
//! precondition. Only a verified local session may switch a listener. The
//! portal is diagnostic only since login sessions cannot bound sharing or
//! remote input. No discovery starts a VPN client or connects to a host.

mod probe;
mod safety;
mod transaction;

#[cfg(test)]
mod tests;

use super::RemoteServiceKind;
use crate::system_ops::SystemdUnitAction;
use crate::systemd_ctrl::{ServiceError, ServicePlan};
pub(crate) use transaction::RemoteGate;

/// Local peripheral control checks seat ownership. A running network
/// listener alone has no bearing on an adapter or pairing operation.
pub(crate) async fn can_manage_peripherals() -> Result<(), RemoteIssue> {
    safety::local().await.map(|_| ())
}

/// A resolver change can disrupt a connection even when its addresses
/// stay intact. Share our bounded session checks without releasing IDs.
pub(crate) async fn can_edit_dns_locally() -> Result<(), RemoteIssue> {
    let (local, quiet) = tokio::join!(safety::local(), safety::quiet(true, false));
    local?;
    quiet
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteField {
    Running,
    Startup,
}

impl RemoteField {
    pub const ALL: [Self; 2] = [Self::Running, Self::Startup];

    pub(super) fn action(self, enabled: bool) -> SystemdUnitAction {
        use SystemdUnitAction::*;
        match (self, enabled) {
            (Self::Running, true) => Start,
            (Self::Running, false) => Stop,
            (Self::Startup, true) => Enable,
            (Self::Startup, false) => Disable,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteValue {
    On,
    Off,
    Missing,
    Unknown,
}

impl RemoteValue {
    fn next(self) -> Option<bool> {
        match self {
            Self::On => Some(false),
            Self::Off => Some(true),
            Self::Missing | Self::Unknown => None,
        }
    }
}

/// No raw session data, command output or systemd definitions are forwarded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteIssue {
    Missing,
    Unknown,
    Custom,
    Activation,
    RemoteSession,
    SessionsUnknown,
    Connections,
    Service(ServiceError),
}

impl From<ServiceError> for RemoteIssue {
    fn from(value: ServiceError) -> Self {
        Self::Service(value)
    }
}

/// No setter accepts an arbitrary unit, startup file, action string or
/// observed value from the caller. Undo is another reviewed change.
#[derive(Debug, Clone)]
pub struct RemoteChange {
    kind: RemoteServiceKind,
    field: RemoteField,
    enabled: bool,
    plan: ServicePlan,
}

impl RemoteChange {
    pub fn kind(&self) -> RemoteServiceKind {
        self.kind
    }
    pub fn field(&self) -> RemoteField {
        self.field
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn links(&self) -> usize {
        self.plan.install_link_count()
    }
}

#[derive(Debug, Clone)]
struct Setting {
    value: RemoteValue,
    next: Result<RemoteChange, RemoteIssue>,
}

#[derive(Debug, Clone)]
pub struct RemoteStatus {
    kind: RemoteServiceKind,
    running: Setting,
    startup: Setting,
    restore: Option<RemoteChange>,
}

impl RemoteStatus {
    pub fn kind(&self) -> RemoteServiceKind {
        self.kind
    }

    fn setting(&self, field: RemoteField) -> &Setting {
        match field {
            RemoteField::Running => &self.running,
            RemoteField::Startup => &self.startup,
        }
    }

    pub fn value(&self, field: RemoteField) -> RemoteValue {
        self.setting(field).value
    }

    pub fn change(&self, field: RemoteField) -> Result<&RemoteChange, &RemoteIssue> {
        self.setting(field).next.as_ref()
    }

    /// Only offer an in-memory inverse if the entire service identity still
    /// matches, including invocation, definition and activation relationships.
    pub fn accepts(&self, inverse: &RemoteChange) -> bool {
        self.kind == inverse.kind
            && self
                .change(inverse.field)
                .is_ok_and(|change| change.plan.same_remote_review(&inverse.plan))
    }

    /// A verified startup receipt survives Studio restarts. Live processes
    /// have no persistent "undo" because their identities are transient.
    pub fn startup_undo(&self) -> Option<&RemoteChange> {
        self.restore.as_ref()
    }
}

#[derive(Debug, Clone)]
pub struct RemotePanel {
    pub services: [RemoteStatus; 2],
    pub portal: RemoteValue,
    /// Only an environment indication. Never open the agent, list keys,
    /// retain its location, or infer that authentication works.
    pub agent_configured: bool,
}
