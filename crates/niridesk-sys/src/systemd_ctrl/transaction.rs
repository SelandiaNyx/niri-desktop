//! Review → confirm → compare → change once → observe → offer guarded undo.
//! No public API accepts an argv or a fabricated "before" state. Configuration
//! snapshots are durable. Runtime undo can restore activity, never process memory.
//! A timeout is ambiguous, so a job is never retried and readback is still attempted.

use std::time::Duration;

use super::journal::{self, Journal};
use super::snapshot::{self, Snapshot, Target};
use super::units::protects_session;
use super::{ServiceError, ServiceStatus, check_service_action, transport};
use crate::system_ops::SystemdUnitAction::{self, *};

/// Public, immutable review ticket. Only this module can construct one.
#[derive(Clone, Debug)]
pub struct ServicePlan {
    target: Target,
    action: SystemdUnitAction,
    before: Snapshot,
    // Undo can remain visible in another dialog after a newer install change.
    // It must still target the current receipt when the writer holds the lock.
    requires_receipt: bool,
    timer: Option<Box<(Target, Snapshot)>>,
}

#[derive(Debug)]
pub struct ServiceOutcome {
    pub result: Result<(), ServiceError>,
    pub after: Option<ServiceStatus>,
    pub undo: Option<ServicePlan>,
}

fn permanent(action: SystemdUnitAction) -> bool {
    matches!(action, Enable | Disable)
}

fn check(target: &Target, action: SystemdUnitAction, view: &Snapshot) -> Result<(), ServiceError> {
    check_service_action(&target.unit, target.user, action)?;
    if view.names.iter().any(|name| {
        protects_session(name, target.user, action)
            || (permanent(action) && protects_session(name, target.user, Disable))
    }) {
        return Err(ServiceError::Protected);
    }
    if view.pending {
        return Err(ServiceError::Busy);
    }
    let start = matches!(action, Start | Restart);
    let stop = matches!(action, Stop | Restart);
    if (start && view.unsafe_start) || (stop && view.unsafe_stop) {
        return Err(ServiceError::Protected);
    }
    if (start && !view.can_start) || (stop && !view.can_stop) {
        return Err(ServiceError::Manual);
    }
    if permanent(action) {
        let proof = view.install.as_ref().ok_or(ServiceError::Fixed)?;
        if proof.enabled == (action == Enable) {
            return Err(ServiceError::Changed);
        }
    } else if (action == Start && view.status.active == "active")
        || (action == Stop && view.status.active != "active")
    {
        return Err(ServiceError::Changed);
    }
    Ok(())
}

impl ServicePlan {
    pub fn unit(&self) -> &str {
        &self.target.unit
    }
    pub fn user_scope(&self) -> bool {
        self.target.user
    }
    pub fn package(&self) -> Option<&str> {
        self.target.package.as_deref()
    }
    pub fn package_addition_count(&self) -> usize {
        self.before.additions.len()
    }
    pub fn trigger_timer(&self) -> Option<&str> {
        self.timer.as_ref().map(|proof| proof.0.unit.as_str())
    }
    pub fn action(&self) -> SystemdUnitAction {
        self.action
    }
    pub fn before(&self) -> &ServiceStatus {
        &self.before.status
    }
    pub fn can_be_triggered(&self) -> bool {
        self.before.triggered
    }
    pub fn is_oneshot(&self) -> bool {
        self.before.oneshot
    }
    pub fn install_link_count(&self) -> usize {
        self.before
            .install
            .as_ref()
            .map_or(0, |proof| proof.links.len())
    }

    fn inverse(&self, after: &Snapshot) -> Option<Self> {
        // Do not equate "start" with rolling back a failed state, replay a
        // completed job, or offer a fictitious undo for restarting a process.
        let action = match self.action {
            Start if self.before.status.active == "inactive" && !self.before.oneshot => Stop,
            Stop if !self.before.oneshot => Start,
            Enable => Disable,
            Disable => Enable,
            _ => return None,
        };
        check(&self.target, action, after).ok()?;
        Some(Self {
            target: self.target.clone(),
            action,
            before: after.clone(),
            requires_receipt: permanent(action),
            timer: None,
        })
    }

    fn confirms(&self, after: &Snapshot) -> bool {
        let previous = &self.before;
        if after.pending || after.fragment != previous.fragment || after.digest != previous.digest {
            return false;
        }
        // A reload may change the state timestamp without replacing the invocation.
        // Prefer the manager's invocation ID. Completed jobs can already have lost it.
        let changed = if !previous.oneshot
            && !after.invocation.is_empty()
            && after.invocation.chars().any(|c| c != '0')
        {
            after.invocation != previous.invocation
        } else {
            after.changed_at > previous.changed_at
        };
        match self.action {
            Start | Restart if previous.oneshot => {
                changed && after.completed && after.status.active == "inactive"
            }
            Start => after.status.active == "active",
            Restart => changed && after.status.active == "active",
            Stop => after.status.active == "inactive",
            Enable | Disable => previous
                .install
                .as_ref()
                .zip(after.install.as_ref())
                .is_some_and(|(before, now)| {
                    before.links == now.links && now.enabled == (self.action == Enable)
                }),
        }
    }
}

pub(super) trait Control {
    async fn observe(&self, target: &Target, permanent: bool) -> Result<Snapshot, ServiceError>;
    async fn mutate(&self, target: &Target, action: SystemdUnitAction) -> Result<(), ServiceError>;
}

struct Manager;
impl Control for Manager {
    async fn observe(&self, target: &Target, permanent: bool) -> Result<Snapshot, ServiceError> {
        snapshot::observe(target, permanent).await
    }
    async fn mutate(&self, target: &Target, action: SystemdUnitAction) -> Result<(), ServiceError> {
        transport::mutate(&target.unit, target.user, action).await
    }
}

pub(super) async fn prepare(
    manager: &impl Control,
    unit: &str,
    user: bool,
    package: Option<&str>,
    action: Option<SystemdUnitAction>,
) -> Result<ServicePlan, ServiceError> {
    check_service_action(unit, user, action.unwrap_or(Enable))?;
    if let Some(pkg) = package {
        crate::validate_arch_package_name(pkg).map_err(|_| ServiceError::Package)?;
    }
    let target = Target {
        unit: unit.to_owned(),
        user,
        package: package.map(str::to_owned),
    };
    let before = manager
        .observe(&target, action.is_none_or(permanent))
        .await?;
    let action = action.unwrap_or_else(|| {
        if before.install.as_ref().is_some_and(|p| p.enabled) {
            Disable
        } else {
            Enable
        }
    });
    check(&target, action, &before)?;
    Ok(ServicePlan {
        target,
        action,
        before,
        requires_receipt: false,
        timer: None,
    })
}

/// Resolve the actual activation target, then review the service that would run.
pub async fn prepare_timer_run(timer: &str, user_scope: bool) -> Result<ServicePlan, ServiceError> {
    prepare_trigger(&Manager, timer, user_scope).await
}

pub(super) async fn prepare_trigger(
    manager: &impl Control,
    timer: &str,
    user: bool,
) -> Result<ServicePlan, ServiceError> {
    if !timer.ends_with(".timer") {
        return Err(ServiceError::Invalid);
    }
    check_service_action(timer, user, Start)?;
    let target = Target {
        unit: timer.to_owned(),
        user,
        package: None,
    };
    let view = manager.observe(&target, false).await?;
    if view.pending {
        return Err(ServiceError::Busy);
    }
    if view.unsafe_start {
        return Err(ServiceError::Protected);
    }
    let unit = view
        .trigger_service
        .as_deref()
        .ok_or(ServiceError::TimerTarget)?;
    let mut plan = prepare(manager, unit, user, None, Some(Start)).await?;
    plan.timer = Some(Box::new((target, view)));
    Ok(plan)
}

/// Review a command in the unified service manager.
pub async fn prepare_service_action(
    unit: &str,
    user_scope: bool,
    action: SystemdUnitAction,
) -> Result<ServicePlan, ServiceError> {
    prepare(&Manager, unit, user_scope, None, Some(action)).await
}

/// Application panel: actual vendor file ownership is rechecked at every boundary.
pub async fn prepare_package_service_action(
    package: &str,
    unit: &str,
    user_scope: bool,
    action: SystemdUnitAction,
) -> Result<ServicePlan, ServiceError> {
    prepare(&Manager, unit, user_scope, Some(package), Some(action)).await
}

/// Instances can lack a separate list-unit-files entry. Determine their exact
/// state before offering the corresponding explicit action for confirmation.
pub async fn prepare_service_enablement(
    unit: &str,
    user_scope: bool,
    package: Option<&str>,
) -> Result<ServicePlan, ServiceError> {
    prepare(&Manager, unit, user_scope, package, None).await
}

pub async fn prepare_service_undo(
    unit: &str,
    user_scope: bool,
) -> Result<ServicePlan, ServiceError> {
    let record = journal::latest(user_scope)?.ok_or(ServiceError::Changed)?;
    let target = record.target();
    if target.unit != unit {
        return Err(ServiceError::Changed);
    }
    let mut plan = prepare(
        &Manager,
        unit,
        user_scope,
        target.package.as_deref(),
        Some(record.action()),
    )
    .await?;
    record.check(&plan.before)?;
    plan.requires_receipt = true;
    Ok(plan)
}

fn failed(err: ServiceError, after: Option<Snapshot>) -> ServiceOutcome {
    ServiceOutcome {
        result: Err(err),
        after: after.map(|v| v.status),
        undo: None,
    }
}

pub(super) async fn execute(
    manager: &impl Control,
    plan: ServicePlan,
    mut journal: Option<Journal>,
) -> ServiceOutcome {
    let target = &plan.target;
    let persistent = permanent(plan.action);
    if let Some(proof) = &plan.timer {
        match manager.observe(&proof.0, false).await {
            Ok(now) if now == proof.1 => {}
            Ok(_) => return failed(ServiceError::Changed, None),
            Err(error) => return failed(error, None),
        }
    }
    let current = match manager.observe(target, persistent).await {
        Ok(state) => state,
        Err(error) => return failed(error, None),
    };
    if current != plan.before {
        return failed(ServiceError::Changed, Some(current));
    }
    if let Err(error) = check(target, plan.action, &current) {
        return failed(error, Some(current));
    }
    if persistent
        && let Err(error) = journal
            .as_mut()
            .ok_or(ServiceError::Snapshot)
            .and_then(|journal| {
                if plan.requires_receipt {
                    journal.check_undo(target, plan.action, &current)?;
                }
                journal.save(target, &current)
            })
    {
        return failed(error, Some(current));
    }

    let command = manager.mutate(target, plan.action).await;
    let mut observed = manager.observe(target, persistent).await;
    // systemctl waits for the job by default. A transient state can still follow,
    // e.g. socket activation. Bound retries strictly to observation.
    for delay in [100, 250] {
        if !observed.as_ref().is_ok_and(|view| view.pending) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(delay)).await;
        observed = manager.observe(target, persistent).await;
    }

    let rejected = matches!(
        command,
        Err(ServiceError::Cancelled | ServiceError::Denied | ServiceError::Missing)
    );
    let unchanged = observed
        .as_ref()
        .is_ok_and(|view| view.install == current.install && view.digest == current.digest);
    if let Some(journal) = &journal
        && (rejected || unchanged)
        && let Err(error) = journal.restore_previous()
    {
        return failed(error, observed.ok());
    }
    if let Err(error) = command {
        return failed(error, observed.ok());
    }
    let Ok(after) = observed else {
        return failed(ServiceError::Unverified, None);
    };
    if !plan.confirms(&after) {
        return failed(ServiceError::Unverified, Some(after));
    }
    let undo = plan.inverse(&after);
    ServiceOutcome {
        result: Ok(()),
        after: Some(after.status),
        undo,
    }
}

pub async fn apply_service_action(plan: ServicePlan) -> ServiceOutcome {
    // Both application panels and the domain card can target the same unit.
    // Reject concurrent writes rather than queueing stale confirmations. Scope
    // is limited to this domain. Readers and unrelated settings remain independent.
    static WRITER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let Ok(_guard) = WRITER.try_lock() else {
        return failed(ServiceError::Busy, None);
    };
    let journal = if permanent(plan.action) {
        match Journal::acquire(plan.user_scope()) {
            Ok(j) => Some(j),
            Err(error) => return failed(error, None),
        }
    } else {
        None
    };
    execute(&Manager, plan, journal).await
}
