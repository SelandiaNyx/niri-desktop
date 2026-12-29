//! Dedicated authority for four system manager units. Ordinary service,
//! application and timer controls cannot supply a container gate. A saved
//! startup inverse remains subject to the same one-entry systemd journal.

use super::{
    ServiceError, ServiceOutcome, ServicePlan, Snapshot, SystemdUnitAction, Target, failed,
    journal, remote::Scope, reviewed, submit,
};
use crate::app_store_and_netsec::container_services::Gate;
use niridesk_config::services::container::Kind;
pub(super) use niridesk_config::services::container::managed;

pub(super) fn involves(target: &Target, view: &Snapshot) -> bool {
    let protected = |unit: &str| managed(unit, target.user);
    protected(&target.unit)
        || view.names.iter().any(|name| protected(name))
        || view.trigger_service.as_deref().is_some_and(protected)
}

impl ServicePlan {
    pub(crate) fn same_container_review(&self, other: &Self) -> bool {
        Scope::Container.permits(self)
            && Scope::Container.permits(other)
            && self.target == other.target
            && self.action == other.action
            && self.before == other.before
    }
}

pub(crate) fn review_container_action(
    kind: Kind,
    action: SystemdUnitAction,
    snapshot: Snapshot,
) -> Result<ServicePlan, ServiceError> {
    reviewed(kind.target(), action, snapshot, true)
}

pub(crate) fn container_receipt() -> Option<(Kind, SystemdUnitAction)> {
    let record = journal::latest(false).ok().flatten()?;
    if !record.guarded() || record.application().is_some() {
        return None;
    }
    Some((Kind::from_target(&record.target())?, record.action()))
}

pub(crate) fn review_container_undo(
    kind: Kind,
    initial: &ServicePlan,
) -> Result<ServicePlan, ServiceError> {
    if !initial.action.permanent() {
        return Err(ServiceError::Protected);
    }
    let record = journal::latest(false)?.ok_or(ServiceError::Changed)?;
    if !record.guarded() || record.application().is_some() || record.target() != kind.target() {
        return Err(ServiceError::Changed);
    }
    record.check(&initial.before)?;
    let mut plan = reviewed(
        record.target(),
        record.action(),
        initial.before.clone(),
        true,
    )?;
    if !plan.same_container_review(initial) {
        return Err(ServiceError::Changed);
    }
    plan.requires_receipt = true;
    Ok(plan)
}

pub(crate) async fn apply_container_service(mut plan: ServicePlan, gate: Gate) -> ServiceOutcome {
    if !gate.matches(&plan) {
        return failed(ServiceError::Changed, None);
    }
    plan.container_revision = Some(gate.revision().to_owned());
    submit(plan, Scope::Container, gate.verify()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::systemd_ctrl::tests::transactions::installed;
    #[test]
    fn only_container_authority_accepts_matching_system_unit_and_no_trigger() {
        for kind in Kind::ALL {
            let mut snapshot = installed(false);
            snapshot.status.enablement = "disabled".into();
            snapshot.names = [kind.unit().into()].into();
            snapshot.fragment = format!("/usr/lib/systemd/system/{}", kind.unit()).into();
            let mut plan =
                review_container_action(kind, SystemdUnitAction::Enable, snapshot.clone()).unwrap();
            assert!(Scope::Container.permits(&plan));
            for other in [
                Scope::General,
                Scope::Guarded,
                Scope::Remote,
                Scope::Firewall,
            ] {
                assert!(!other.permits(&plan))
            }
            plan.requires_gate = false;
            assert!(!Scope::Container.permits(&plan));
            plan.requires_gate = true;
            plan.firewall_revision = Some("wrong authority".into());
            assert!(!Scope::Container.permits(&plan));
            plan.firewall_revision = None;
            plan.timer = Some(Box::new((kind.target(), snapshot)));
            assert!(!Scope::Container.permits(&plan));
            plan.timer = None;
            plan.target.user = true;
            assert!(!Scope::Container.permits(&plan));
        }
    }
}
