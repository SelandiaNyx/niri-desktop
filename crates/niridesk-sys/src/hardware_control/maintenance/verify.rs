//! Bind the named vendor unit to its actual activation partner. Both
//! package checks run before confirmation and again after authorization.
//! A file with a familiar name, an unrelated listener or a changed job is
//! not a valid replacement. No defaults are inferred from suffixes.

use super::{MaintenanceIssue as E, MaintenanceKind as Kind, inventory::Inventory};
use crate::systemd_ctrl::{ServicePlan, ServiceRelations, observe_package_service};
use niridesk_config::services::Snapshot;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Evidence {
    primary_definition: String,
    companion: Snapshot,
}

impl Evidence {
    /// The socket may move from listening to serving when the service
    /// starts. The vendor definition and startup of that socket may not
    /// change. Nor may a timer operation silently replace its service.
    pub(super) fn continuous(&self, after: &Self) -> bool {
        let first = &self.companion;
        let second = &after.companion;
        self.primary_definition == after.primary_definition
            && first.digest == second.digest
            && first.fragment == second.fragment
            && first.names == second.names
            && first.status.enablement == second.status.enablement
            && (first.status.active != "active" || first.invocation == second.invocation)
    }
}

fn verify_names(kind: Kind, primary: bool, row: &ServiceRelations) -> Result<(), E> {
    let name = if primary {
        kind.unit()
    } else {
        kind.companion()
    };
    let view = &row.snapshot;
    if view.pending {
        return Err(E::Busy);
    }
    if !view.names.contains(name)
        || !view.additions.is_empty()
        || view.names.iter().any(|other| {
            other != name
                && !(kind == Kind::Memory
                    && primary
                    && other == "dbus-org.freedesktop.oom1.service")
        })
    {
        return Err(E::Custom);
    }
    Ok(())
}

pub(super) fn relation(
    kind: Kind,
    main: &ServiceRelations,
    other: &ServiceRelations,
) -> Result<(), E> {
    verify_names(kind, true, main)?;
    verify_names(kind, false, other)?;
    let linked = match kind {
        Kind::Trim => {
            // When an inactive timer is collected after the forward query,
            // a subsequent load of its service no longer lists TriggeredBy.
            // Accept that omission only for two idle, package-verified peers.
            // A live timer or a nonempty reverse set must match exactly.
            let idle = |unit: &ServiceRelations| {
                let state = &unit.snapshot.status;
                state.active == "inactive" && state.sub_state == "dead"
            };
            let reverse = other.triggered_by == [kind.unit()]
                || (other.triggered_by.is_empty()
                    && !other.snapshot.triggered
                    && idle(main)
                    && idle(other));
            main.snapshot.trigger_service.as_deref() == Some(kind.companion())
                && main.triggers == [kind.companion()]
                && reverse
        }
        Kind::Memory => {
            main.requires.iter().any(|unit| unit == kind.companion())
                && main.triggered_by == [kind.companion()]
                && other.triggers == [kind.unit()]
        }
    };
    if !linked || main.snapshot.unsafe_start || other.snapshot.unsafe_start {
        return Err(E::Custom);
    }
    Ok(())
}

pub(super) async fn inspect(
    kind: Kind,
    inventory: &Inventory,
    plan: Option<&ServicePlan>,
) -> Result<Evidence, E> {
    let primary = observe_package_service(
        kind.unit(),
        kind.package(),
        plan.is_some_and(|p| p.action().permanent()),
    )
    .await?;
    if let Some(plan) = plan
        && (plan.user_scope()
            || plan.package() != Some(kind.package())
            || plan.unit() != kind.unit()
            || plan.trigger_timer().is_some()
            || !plan.matches_observation(&primary.snapshot))
    {
        return Err(E::Changed);
    }
    // Each definition needs its own package and file identity. Do not
    // assume that loading a timer pins its companion until the second call.
    let partner = observe_package_service(kind.companion(), kind.package(), false).await?;
    relation(kind, &primary, &partner)?;
    if !inventory.primary.matches(&primary.snapshot.status)
        || !inventory.companion.matches(&partner.snapshot.status)
    {
        return Err(E::Changed);
    }
    Ok(Evidence {
        primary_definition: primary.snapshot.digest,
        companion: partner.snapshot,
    })
}
