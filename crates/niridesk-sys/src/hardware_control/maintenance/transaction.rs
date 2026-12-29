//! Review a single field and guard the same field on every inverse.
//! Each attempt dispatches at most once. Always refresh both state bits,
//! including after dismissal, lost authority or an uncertain response.

use super::{
    MaintenanceChange as Change, MaintenanceField as Field, MaintenanceIssue as E,
    MaintenanceKind as Kind, MaintenanceOutcome as Outcome, MaintenanceStatus as Status,
    inventory::Inventory, read_maintenance_status as read, verify,
};
use crate::{
    system_ops::SystemdUnitAction as Action,
    systemd_ctrl::{ServiceError, apply_service_action_guarded, prepare_package_service_action},
};

fn action(field: Field, value: bool) -> Action {
    match (field, value) {
        (Field::Running, true) => Action::Start,
        (Field::Running, false) => Action::Stop,
        (Field::Startup, true) => Action::Enable,
        (Field::Startup, false) => Action::Disable,
    }
}

fn expected(prior: &Status, field: Field, value: bool) -> Result<Inventory, E> {
    prior
        .state
        .as_ref()
        .map_err(|e| *e)?
        .changed(prior.kind, field, value)
}

impl Status {
    pub async fn prepare(&self, field: Field, value: bool) -> Result<Change, E> {
        expected(self, field, value)?;
        let kind = self.kind;
        let plan = prepare_package_service_action(
            kind.package(),
            kind.unit(),
            false,
            action(field, value),
        )
        .await?;
        let current = read(kind).await;
        if current != *self {
            return Err(E::Changed);
        }
        let evidence =
            verify::inspect(kind, self.state.as_ref().map_err(|e| *e)?, Some(&plan)).await?;
        Ok(Change {
            prior: self.clone(),
            field,
            value,
            plan,
            evidence,
        })
    }
}

async fn unchanged(change: &Change) -> Result<(), E> {
    let current = read(change.kind()).await;
    if !change.matches(&current) {
        return Err(E::Changed);
    }
    let evidence = verify::inspect(
        change.kind(),
        current.state.as_ref().map_err(|e| *e)?,
        Some(&change.plan),
    )
    .await?;
    if evidence != change.evidence {
        return Err(E::Changed);
    }
    Ok(())
}

fn reconcile(
    command: Result<(), ServiceError>,
    desired: &Inventory,
    status: &Status,
) -> Result<(), E> {
    command.map_err(E::from)?;
    if status.state.as_ref() != Ok(desired) {
        return Err(E::Unconfirmed);
    }
    Ok(())
}

/// A service start may bring up an inactive socket. Stopping only the
/// service would leave that socket active, so it is not an exact inverse.
pub(super) fn reversible(prior: &Status, after: &Status, field: Field, value: bool) -> bool {
    prior.kind == after.kind
        && expected(after, field, !value).is_ok_and(|restore| Ok(restore) == prior.state)
}

impl Change {
    pub async fn apply(self) -> Outcome {
        let kind: Kind = self.kind();
        let (status, result) = match expected(&self.prior, self.field, self.value) {
            Err(error) => (read(kind).await, Err(error)),
            Ok(desired) => self.send(desired).await,
        };
        Outcome { status, result }
    }

    async fn send(self, desired: Inventory) -> (Status, Result<Option<Change>, E>) {
        let kind = self.kind();
        // Avoid prompting when the review already expired. Repeat this
        // predicate inside the authorization window for both directions.
        if let Err(error) = unchanged(&self).await {
            return (read(kind).await, Err(error));
        }
        let outcome = apply_service_action_guarded(self.plan.clone(), async {
            unchanged(&self).await.map_err(|_| ServiceError::Changed)
        })
        .await;
        let status = read(kind).await;
        if let Err(error) = reconcile(outcome.result, &desired, &status) {
            return (status, Err(error));
        }
        let Ok(evidence) = verify::inspect(kind, &desired, outcome.undo.as_ref()).await else {
            return (status, Err(E::Unconfirmed));
        };
        if !self.evidence.continuous(&evidence) {
            return (status, Err(E::Unconfirmed));
        }
        let inverse = outcome
            .undo
            .filter(|plan| {
                plan.action() == action(self.field, !self.value)
                    && reversible(&self.prior, &status, self.field, self.value)
            })
            .map(|plan| Change {
                prior: status.clone(),
                field: self.field,
                value: !self.value,
                plan,
                evidence,
            });
        (status, Ok(inverse))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware_control::maintenance::tests::status;

    #[test]
    fn one_field_receipts_require_the_exact_stage_and_never_overwrite_a_lost_reply() {
        let old = status(Kind::Trim, false, false, false);
        let desired = expected(&old, Field::Startup, true).unwrap();
        let installed = status(Kind::Trim, false, true, false);
        assert!(reconcile(Ok(()), &desired, &installed).is_ok());
        for changed in [
            &old,
            &status(Kind::Trim, true, true, false),
            &status(Kind::Memory, false, true, false),
        ] {
            assert_eq!(reconcile(Ok(()), &desired, changed), Err(E::Unconfirmed));
        }
        for (error, reason) in [
            (ServiceError::Cancelled, E::Cancelled),
            (ServiceError::Denied, E::Denied),
            (ServiceError::Timeout, E::Unconfirmed),
            (ServiceError::Unverified, E::Unconfirmed),
            (ServiceError::Changed, E::Changed),
        ] {
            assert_eq!(reconcile(Err(error), &desired, &installed), Err(reason));
        }
    }
}
