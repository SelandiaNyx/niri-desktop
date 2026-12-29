//! The firewall panel alone can issue this authority. Ordinary package
//! and timer controls cannot substitute their own post-authorization callback.
//! Startup inverses retain the same shared journal requirement as other jobs.

use super::{
    ServiceError, ServiceOutcome, ServicePlan, Snapshot, SystemdUnitAction, Target, failed,
    journal, remote::Scope, reviewed, submit,
};
use crate::app_store_and_netsec::firewall_ports::FirewallGate;
use niridesk_config::firewall::Backend;
pub(super) use niridesk_config::services::requires_firewall_review as managed;

pub(super) fn involves(target: &Target, snapshot: &Snapshot) -> bool {
    let guarded = |unit: &str| managed(unit, target.user);
    guarded(&target.unit)
        || snapshot.names.iter().any(|n| guarded(n))
        || snapshot.trigger_service.as_deref().is_some_and(guarded)
}

fn target(backend: Backend) -> Target {
    Target {
        unit: backend.unit().into(),
        user: false,
        package: Some(backend.as_str().into()),
    }
}

impl ServicePlan {
    pub(crate) fn same_firewall_review(&self, other: &Self) -> bool {
        Scope::Firewall.permits(self)
            && Scope::Firewall.permits(other)
            && self.target == other.target
            && self.action == other.action
            && self.before == other.before
    }
}

pub(crate) fn review_firewall_action(
    backend: Backend,
    action: SystemdUnitAction,
    snapshot: Snapshot,
) -> Result<ServicePlan, ServiceError> {
    reviewed(target(backend), action, snapshot, true)
}

pub(crate) fn review_firewall_undo(
    backend: Backend,
    review: &ServicePlan,
) -> Result<ServicePlan, ServiceError> {
    let snapshot = &review.before;
    let record = journal::latest(false)?.ok_or(ServiceError::Changed)?;
    if !record.guarded() || record.target() != target(backend) {
        return Err(ServiceError::Changed);
    }
    record.check(snapshot)?;
    let mut plan = reviewed(record.target(), record.action(), snapshot.clone(), true)?;
    if !plan.action.permanent() || !review.same_firewall_review(&plan) {
        return Err(ServiceError::Changed);
    }
    plan.requires_receipt = true;
    Ok(plan)
}

pub(crate) async fn apply_firewall_service(
    mut plan: ServicePlan,
    gate: FirewallGate,
) -> ServiceOutcome {
    if !gate.matches(&plan) {
        return failed(ServiceError::Changed, None);
    }
    plan.firewall_revision = Some(gate.revision().to_owned());
    submit(plan, Scope::Firewall, gate.verify()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::systemd_ctrl::tests::transactions::installed;
    use SystemdUnitAction::*;

    #[test]
    fn package_timer_remote_and_generic_callbacks_cannot_supply_firewall_authority() {
        let mut snapshot = installed(false);
        snapshot.status.enablement = "disabled".into();
        snapshot.names = ["firewalld.service".into()].into();
        snapshot.fragment = "/usr/lib/systemd/system/firewalld.service".into();
        let mut plan =
            review_firewall_action(Backend::Firewalld, Enable, snapshot.clone()).unwrap();
        assert!(Scope::Firewall.permits(&plan));
        for scope in [Scope::Remote, Scope::General, Scope::Guarded] {
            assert!(!scope.permits(&plan));
        }
        plan.requires_gate = false;
        assert!(!Scope::Firewall.permits(&plan));
        plan.requires_gate = true;
        plan.timer = Some(Box::new((target(Backend::Firewalld), snapshot)));
        assert!(!Scope::Firewall.permits(&plan));
        plan.timer = None;
        plan.target.package = Some("another".into());
        assert!(!Scope::Firewall.permits(&plan));
        assert!(!Scope::General.permits(&plan));
    }
}
