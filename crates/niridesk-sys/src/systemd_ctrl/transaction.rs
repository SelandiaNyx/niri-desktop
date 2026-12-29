//! Review → confirm → compare → change once → observe → offer guarded undo.
//! No public API accepts an argv or a fabricated "before" state. Configuration
//! snapshots are durable. Runtime undo can restore activity, never process memory.
//! A timeout is ambiguous, so a job is never retried and readback is still attempted.

mod confirmation;
mod desktop;
pub use desktop::DesktopServiceScope;

use std::time::Duration;

use super::journal::{self, Journal};
use super::oneshot::Completion;
use super::snapshot::{self, Snapshot, Target};
use super::{ServiceError, ServiceStatus, check_service_action};
use crate::system_ops::SystemdUnitAction::{self, *};
use niridesk_config::services::check;

mod authorization;
mod container;
mod firewall;
mod remote;
pub(crate) use container::{
    apply_container_service, container_receipt, review_container_action, review_container_undo,
};
pub(crate) use firewall::{apply_firewall_service, review_firewall_action, review_firewall_undo};
pub(crate) use remote::{apply_remote_action, review_remote_action, review_remote_undo};

/// Public, immutable review ticket. Only this module can construct one.
#[derive(Clone, Debug)]
pub struct ServicePlan {
    target: Target,
    action: SystemdUnitAction,
    before: Snapshot,
    // Undo can remain visible in another dialog after a newer install change.
    // It must still target the current receipt when the writer holds the lock.
    requires_receipt: bool,
    requires_gate: bool,
    firewall_revision: Option<String>,
    container_revision: Option<String>,
    application: Option<journal::ApplicationProof>,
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

impl ServicePlan {
    /// A specialized panel can require exact identity when reviewing
    /// a related unit. This does not permit replacement of the plan.
    pub(crate) fn matches_observation(&self, snapshot: &Snapshot) -> bool {
        self.before == *snapshot
    }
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
    /// Actual activation relation reported by the manager. Never derive a name
    /// from the timer's filename or a stale list-timers display string.
    pub fn timer_target(&self) -> Option<&str> {
        self.before.trigger_service.as_deref()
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
}

pub(super) trait Control {
    async fn observe(&self, target: &Target, permanent: bool) -> Result<Snapshot, ServiceError>;
    async fn mutate(
        &self,
        plan: &ServicePlan,
        gate: impl Future<Output = Result<(), ServiceError>> + Send,
    ) -> Result<Completion, ServiceError>;
}

struct Manager;
impl Control for Manager {
    async fn observe(&self, target: &Target, permanent: bool) -> Result<Snapshot, ServiceError> {
        snapshot::observe(target, permanent).await
    }
    async fn mutate(
        &self,
        plan: &ServicePlan,
        gate: impl Future<Output = Result<(), ServiceError>> + Send,
    ) -> Result<Completion, ServiceError> {
        super::oneshot::submit(plan, gate).await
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
    if remote::managed(unit, user)
        || firewall::managed(unit, user)
        || container::managed(unit, user)
    {
        return Err(ServiceError::Protected);
    }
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
    reviewed(target, action, before, false)
}

fn reviewed(
    target: Target,
    action: SystemdUnitAction,
    before: Snapshot,
    requires_gate: bool,
) -> Result<ServicePlan, ServiceError> {
    check(&target, action, &before)?;
    Ok(ServicePlan {
        target,
        action,
        before,
        requires_receipt: false,
        requires_gate,
        firewall_revision: None,
        container_revision: None,
        application: None,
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
    if remote::involves(&target, &view)
        || firewall::involves(&target, &view)
        || container::involves(&target, &view)
    {
        return Err(ServiceError::Protected);
    }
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
    if target.unit != unit || record.guarded() {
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

#[cfg(test)]
pub(super) async fn execute(
    manager: &impl Control,
    plan: ServicePlan,
    journal: Option<Journal>,
) -> ServiceOutcome {
    execute_guarded(manager, plan, journal, false, async { Ok(()) }).await
}

pub(super) async fn execute_guarded(
    manager: &impl Control,
    plan: ServicePlan,
    mut journal: Option<Journal>,
    guarded: bool,
    gate: impl Future<Output = Result<(), ServiceError>> + Send,
) -> ServiceOutcome {
    if plan.requires_gate && !guarded {
        return failed(ServiceError::Changed, None);
    }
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
    if persistent {
        let Some(log) = &mut journal else {
            return failed(ServiceError::Snapshot, Some(current));
        };
        log.bind_application(plan.application.as_ref());
        if plan.requires_receipt
            && let Err(error) = log.check_undo(target, plan.action, &current, guarded)
        {
            return failed(error, Some(current));
        }
    }

    // Only stage the rollback record when the peer is ready *and* the
    // caller's reviewed domain (clock provider, remote service, …) agrees.
    // A denied or abandoned authorization has no journal side effect.
    let mut staged = false;
    let before_commit = async {
        gate.await?;
        if let Some(log) = &mut journal {
            log.save(target, &current, guarded)?;
            staged = true;
        }
        Ok(())
    };
    let command = manager.mutate(&plan, before_commit).await;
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
        Err(ServiceError::Cancelled
            | ServiceError::Denied
            | ServiceError::Missing
            | ServiceError::Changed
            | ServiceError::Busy)
    );
    let unchanged = observed
        .as_ref()
        .is_ok_and(|view| view.install == current.install && view.digest == current.digest);
    if let Some(journal) = &journal
        && staged
        && (rejected || unchanged)
        && let Err(error) = journal.restore_previous()
    {
        return failed(error, observed.ok());
    }
    let completion = match command {
        Ok(value) => value,
        Err(error) => return failed(error, observed.ok()),
    };
    let Ok(after) = observed else {
        return failed(ServiceError::Unverified, None);
    };
    if !plan.confirms(&after, completion) {
        return failed(ServiceError::Unverified, Some(after));
    }
    if let Some(log) = &journal
        && let Err(problem) = log.complete(&after)
    {
        return failed(problem, Some(after));
    }
    let undo = plan.inverse(&after, guarded);
    ServiceOutcome {
        result: Ok(()),
        after: Some(after.status),
        undo,
    }
}

pub async fn apply_service_action(plan: ServicePlan) -> ServiceOutcome {
    submit(plan, remote::Scope::General, async { Ok(()) }).await
}

/// Additional domain guards execute after authentication and immediately
/// before the helper receives COMMIT. A failed guard cannot send a command.
/// Guarded inverses also require this entry point and a new live comparison.
pub(crate) async fn apply_service_action_guarded(
    plan: ServicePlan,
    gate: impl Future<Output = Result<(), ServiceError>> + Send,
) -> ServiceOutcome {
    submit(plan, remote::Scope::Guarded, gate).await
}

// The system helper re-reads its target after COMMIT. A user manager has no
// helper and a domain review (including several owner lookups) can consume
// time. Finish it first, then compare the session unit again before recording
// any undo information. Keep the source timer and the actual unit separate.
async fn final_guard(
    manager: &impl Control,
    user_plan: Option<&ServicePlan>,
    gate: impl Future<Output = Result<(), ServiceError>> + Send,
) -> Result<(), ServiceError> {
    gate.await?;
    let Some(plan) = user_plan else { return Ok(()) };
    if let Some(timer) = &plan.timer
        && manager.observe(&timer.0, false).await? != timer.1
    {
        return Err(ServiceError::Changed);
    }
    if manager
        .observe(&plan.target, permanent(plan.action))
        .await?
        != plan.before
    {
        return Err(ServiceError::Changed);
    }
    Ok(())
}

async fn submit(
    plan: ServicePlan,
    scope: remote::Scope,
    gate: impl Future<Output = Result<(), ServiceError>> + Send,
) -> ServiceOutcome {
    if !scope.permits(&plan) {
        return failed(ServiceError::Protected, None);
    }
    let guarded = !matches!(scope, remote::Scope::General);
    if plan.requires_gate && !guarded {
        return failed(ServiceError::Changed, None);
    }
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
    let reviewed = (guarded && plan.user_scope()).then(|| plan.clone());
    let ready = final_guard(&Manager, reviewed.as_ref(), gate);
    execute_guarded(&Manager, plan, journal, guarded, ready).await
}
