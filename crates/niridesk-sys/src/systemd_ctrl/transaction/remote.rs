//! Distinct authority for the remote panel. Public service, package and
//! timer APIs cannot request the remote scope. A generic post-authorization
//! callback is insufficient, including when replaying an inverse plan.

use super::{
    ServiceError, ServiceOutcome, ServicePlan, Snapshot, SystemdUnitAction, Target, failed,
    journal, reviewed, submit,
};
use crate::net_control::{RemoteGate, RemoteServiceKind};
pub(super) use niridesk_config::services::requires_remote_review as managed;

pub(super) fn involves(target: &Target, snapshot: &Snapshot) -> bool {
    managed(&target.unit, target.user)
        || snapshot.names.iter().any(|n| managed(n, target.user))
        || snapshot
            .trigger_service
            .as_deref()
            .is_some_and(|n| managed(n, target.user))
}

impl ServicePlan {
    /// A receipt-bearing inverse and a new review can describe the same
    /// target. The original inverse still carries its journal requirement.
    pub(crate) fn same_remote_review(&self, other: &Self) -> bool {
        self.requires_gate
            && other.requires_gate
            && self.application.is_none()
            && other.application.is_none()
            && self.timer.is_none()
            && other.timer.is_none()
            && self.target == other.target
            && self.before == other.before
            && self.action == other.action
    }
}

#[derive(Clone, Copy)]
pub(super) enum Scope {
    General,
    Guarded,
    Remote,
    Firewall,
    Container,
}

impl Scope {
    pub(super) fn permits(self, plan: &ServicePlan) -> bool {
        if (!matches!(self, Self::Container) && plan.container_revision.is_some())
            || (!matches!(self, Self::Firewall) && plan.firewall_revision.is_some())
        {
            return false;
        }
        let protected = involves(&plan.target, &plan.before)
            || plan.timer.as_deref().is_some_and(|(t, s)| involves(t, s));
        let firewall = super::firewall::involves(&plan.target, &plan.before)
            || plan
                .timer
                .as_deref()
                .is_some_and(|(t, s)| super::firewall::involves(t, s));
        let container = super::container::involves(&plan.target, &plan.before)
            || plan
                .timer
                .as_deref()
                .is_some_and(|(t, s)| super::container::involves(t, s));
        if container && !matches!(self, Self::Container) {
            return false;
        }
        match self {
            Self::General | Self::Guarded => !protected && !firewall,
            Self::Container => {
                container
                    && !protected
                    && !firewall
                    && plan.requires_gate
                    && plan.timer.is_none()
                    && plan.application.is_none()
                    && niridesk_config::services::container::Kind::from_target(&plan.target)
                        .is_some_and(|kind| kind.permitted(plan.action))
            }
            Self::Firewall => {
                firewall
                    && !protected
                    && plan.requires_gate
                    && plan.timer.is_none()
                    && plan.application.is_none()
                    && niridesk_config::services::firewall_target(&plan.target, plan.action)
            }
            Self::Remote => {
                protected
                    && !firewall
                    && plan.application.is_none()
                    && plan.requires_gate
                    && plan.timer.is_none()
                    && !plan.user_scope()
                    && RemoteServiceKind::ALL.iter().any(|kind| {
                        plan.unit() == kind.unit_name() && plan.package() == Some(kind.package())
                    })
            }
        }
    }
}

fn target(kind: RemoteServiceKind) -> Target {
    Target {
        unit: kind.unit_name().into(),
        user: false,
        package: Some(kind.package().into()),
    }
}

/// The network domain reads the exact service and activation relationships
/// once. The ordinary transaction rechecks both before issuing a request.
pub(crate) fn review_remote_action(
    kind: RemoteServiceKind,
    action: SystemdUnitAction,
    before: Snapshot,
) -> Result<ServicePlan, ServiceError> {
    reviewed(target(kind), action, before, true)
}

/// Only the last confirmed startup change can be restored after a restart.
/// The writer checks the same journal again under its exclusive lock.
pub(crate) fn review_remote_undo(
    kind: RemoteServiceKind,
    before: &Snapshot,
) -> Result<ServicePlan, ServiceError> {
    let record = journal::latest(false)?.ok_or(ServiceError::Changed)?;
    if !record.guarded() || record.target() != target(kind) {
        return Err(ServiceError::Changed);
    }
    record.check(before)?;
    let mut plan = reviewed(record.target(), record.action(), before.clone(), true)?;
    plan.requires_receipt = true;
    Ok(plan)
}

pub(crate) async fn apply_remote_action(plan: ServicePlan, gate: RemoteGate) -> ServiceOutcome {
    if !gate.matches(&plan) {
        return failed(ServiceError::Changed, None);
    }
    // Only the remote domain can construct this evidence. Verification is
    // lazy and runs on READY, after authorization and before journal staging.
    submit(plan, Scope::Remote, gate.verify()).await
}

#[cfg(test)]
mod tests;
