//! One authorization for one field on one reviewed system service. Check
//! both the chosen provider and competing services before and after the
//! transaction. A switch never targets a new provider after a refresh.

use super::{
    Inventory, Provider, TimeSyncChange, TimeSyncField as Field, TimeSyncIssue as E,
    TimeSyncOutcome, TimeSyncStatus, observe,
};
use crate::{
    system_ops::SystemdUnitAction as Action,
    systemd_ctrl::{
        ServiceError, ServicePlan, apply_service_action_guarded, prepare_package_service_action,
    },
};

fn action(field: Field, value: bool) -> Action {
    match (field, value) {
        (Field::Running, true) => Action::Start,
        (Field::Running, false) => Action::Stop,
        (Field::Startup, true) => Action::Enable,
        (Field::Startup, false) => Action::Disable,
    }
}

fn matches_plan(
    plan: &ServicePlan,
    inventory: &Inventory,
    provider: Provider,
    field: Field,
    target: bool,
) -> bool {
    let Some(state) = inventory.entries.get(&provider) else {
        return false;
    };
    let status = plan.before();
    !plan.user_scope()
        && plan.unit() == provider.unit
        && plan.package() == Some(provider.package)
        // An administrator override may replace ExecStart. Package file
        // ownership alone would not prove which clock daemon is launched.
        && plan.package_addition_count() == 0
        && plan.action() == action(field, target)
        && !plan.is_oneshot()
        && !plan.can_be_triggered()
        && state.get(field) == Some(!target)
        && matches!(
            (
                state.running,
                status.active.as_str(),
                status.sub_state.as_str()
            ),
            (true, "active", "running") | (false, "inactive", "dead")
        )
        && matches!(
            (state.startup, status.enablement.as_str()),
            (Some(true), "enabled") | (Some(false), "disabled") | (None, "static" | "indirect")
        )
}

impl TimeSyncStatus {
    pub async fn prepare(&self, field: Field, value: bool) -> Result<TimeSyncChange, E> {
        let (inventory, provider) = self.selection.as_ref().map_err(|e| *e)?;
        inventory.changed(*provider, field, value)?;
        if observe(Some(*provider)).await.selection != self.selection {
            return Err(E::Changed);
        }
        let plan = prepare_package_service_action(
            provider.package,
            provider.unit,
            false,
            action(field, value),
        )
        .await?;
        if !matches_plan(&plan, inventory, *provider, field, value) {
            return Err(E::Custom);
        }
        Ok(TimeSyncChange {
            baseline: inventory.clone(),
            provider: *provider,
            field,
            value,
            plan,
        })
    }
}

fn matches_selection(status: &TimeSyncStatus, provider: Provider, inventory: &Inventory) -> bool {
    status
        .selection
        .as_ref()
        .is_ok_and(|(fresh, unit)| fresh == inventory && unit == &provider)
}

/// The systemd transaction checks exact invocation, definition, package,
/// aliases, links and the durable install receipt. A second independent
/// inventory guards the selected clock provider and every competing one.
async fn commit<P, R, W>(
    provider: Provider,
    before: &Inventory,
    expected: &Inventory,
    mut read: impl FnMut() -> R,
    write: impl FnOnce() -> W,
) -> (TimeSyncStatus, Result<P, E>)
where
    R: Future<Output = TimeSyncStatus>,
    W: Future<Output = Result<Option<P>, ServiceError>>,
{
    let initial = read().await;
    if !matches_selection(&initial, provider, before) {
        return (initial, Err(E::Changed));
    }
    let result = write().await;
    let fresh = read().await;
    let checked = match result {
        Ok(inverse) if matches_selection(&fresh, provider, expected) => inverse.ok_or(E::NoUndo),
        Err(issue) if matches_selection(&fresh, provider, before) => Err(issue.into()),
        _ => Err(E::Unconfirmed),
    };
    (fresh, checked)
}

impl TimeSyncChange {
    pub async fn apply(self) -> TimeSyncOutcome {
        let Self {
            baseline,
            provider,
            field,
            value,
            plan,
        } = self;
        let Ok(expected) = baseline.changed(provider, field, value) else {
            return TimeSyncOutcome {
                status: observe(Some(provider)).await,
                inverse: Err(E::Changed),
            };
        };
        let expected_before = &baseline;
        let (status, inverse) = commit(
            provider,
            &baseline,
            &expected,
            || observe(Some(provider)),
            || async move {
                let result = apply_service_action_guarded(plan, async {
                    // Another provider can appear while the user chooses
                    // whether to grant authorization. The inverse follows
                    // exactly this path with its own updated baseline.
                    let live = observe(Some(provider)).await;
                    if matches_selection(&live, provider, expected_before) {
                        Ok(())
                    } else {
                        Err(ServiceError::Changed)
                    }
                })
                .await;
                result.result.map(|()| result.undo)
            },
        )
        .await;
        let inverse = inverse.and_then(|plan| {
            if !matches_plan(&plan, &expected, provider, field, !value) {
                return Err(E::NoUndo);
            }
            Ok(TimeSyncChange {
                baseline: expected,
                provider,
                field,
                value: !value,
                plan,
            })
        });
        TimeSyncOutcome { status, inverse }
    }
}

#[cfg(test)]
#[path = "transaction_tests.rs"]
mod tests;
