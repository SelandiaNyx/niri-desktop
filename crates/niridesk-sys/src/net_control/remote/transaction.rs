//! Only this module constructs the remote gate. Manager approval and
//! session approval are independent. An unverified result never triggers a
//! second write, including a blind rollback that could sever a new session.

use std::time::Duration;
use tokio::sync::oneshot;

use super::{RemoteChange, RemoteField, RemoteIssue, safety};
use crate::system_ops::SystemdUnitAction::{self, Disable, Enable, Start, Stop};
use crate::systemd_ctrl::{
    ServiceError, ServiceOutcome, ServicePlan, apply_remote_action, observe_package_service,
};

pub(crate) struct RemoteGate {
    change: RemoteChange,
    expected: safety::Evidence,
    rejected: oneshot::Sender<RemoteIssue>,
}

/// Bind the post-authorization read to both the original manager record
/// and all sessions that were present when the user submitted the action.
pub(super) fn verify_state(
    plan: &ServicePlan,
    expected: &safety::Evidence,
    snapshot: &niridesk_config::services::Snapshot,
    local: Result<safety::Evidence, RemoteIssue>,
) -> Result<(), RemoteIssue> {
    if local? != *expected || !plan.matches_observation(snapshot) {
        return Err(ServiceError::Changed.into());
    }
    Ok(())
}

impl RemoteGate {
    pub(crate) fn matches(&self, plan: &ServicePlan) -> bool {
        self.change.agrees(plan) && self.change.plan.same_remote_review(plan)
    }

    async fn recheck(&self) -> Result<(), RemoteIssue> {
        let change = &self.change;
        let observed = observe_package_service(
            change.kind.unit_name(),
            change.kind.package(),
            change.field == RemoteField::Startup,
        );
        let (current, local) = tokio::join!(observed, change.approval());
        verify_state(&change.plan, &self.expected, &current?.snapshot, local)
    }

    /// Invoked only after authorization. The shared transport has four
    /// seconds for the entire gate and history write. Leave time for both.
    pub(crate) async fn verify(self) -> Result<(), ServiceError> {
        let result = tokio::time::timeout(Duration::from_secs(3), self.recheck())
            .await
            .unwrap_or(Err(ServiceError::Timeout.into()));
        if let Err(issue) = result {
            let _ = self.rejected.send(issue);
            return Err(ServiceError::Changed);
        }
        Ok(())
    }
}

impl RemoteChange {
    fn agrees(&self, plan: &ServicePlan) -> bool {
        plan.unit() == self.kind.unit_name()
            && !plan.user_scope()
            && plan.package() == Some(self.kind.package())
            && plan.trigger_timer().is_none()
            && plan.action() == self.field.action(self.enabled)
    }

    async fn approval(&self) -> Result<safety::Evidence, RemoteIssue> {
        let stop = self.plan.action() == Stop;
        let ssh = self.kind == super::RemoteServiceKind::Sshd;
        let (local, quiet) = tokio::join!(safety::local(), safety::quiet(stop, ssh));
        let evidence = local?;
        quiet?;
        Ok(evidence)
    }

    /// Call only after explicit confirmation of this exact direction.
    /// Success without an inverse means readback succeeded but undo is
    /// unavailable. Changes after the new snapshot invalidate the inverse.
    pub async fn apply(self) -> Result<Option<Self>, RemoteIssue> {
        if !self.agrees(&self.plan) {
            return Err(ServiceError::Protected.into());
        }
        let expected = self.approval().await?;
        let (rejected, mut issue) = oneshot::channel();
        let gate = RemoteGate {
            change: self.clone(),
            expected,
            rejected,
        };
        let outcome = apply_remote_action(self.plan.clone(), gate).await;
        if let Ok(reason) = issue.try_recv() {
            return Err(reason);
        }
        self.finish(outcome)
    }

    pub(super) fn finish(self, outcome: ServiceOutcome) -> Result<Option<Self>, RemoteIssue> {
        outcome.result?;
        let after = outcome.after.ok_or(ServiceError::Unverified)?;
        let before = self.plan.before();
        // Do not infer success from an exit code, and never describe a change
        // to the other dimension as a successful switch.
        let confirmed = match self.plan.action() {
            Start | Stop => {
                after.enablement == before.enablement
                    && (after.active.as_str(), after.sub_state.as_str())
                        == if self.enabled {
                            ("active", "running")
                        } else {
                            ("inactive", "dead")
                        }
            }
            Enable | Disable => {
                after.active == before.active
                    && after.sub_state == before.sub_state
                    && after.enablement == if self.enabled { "enabled" } else { "disabled" }
            }
            SystemdUnitAction::Restart => false,
        };
        if !confirmed {
            return Err(ServiceError::Unverified.into());
        }
        let Some(plan) = outcome.undo else {
            return Ok(None);
        };
        let reverse = Self {
            enabled: !self.enabled,
            plan,
            ..self
        };
        Ok((reverse.agrees(&reverse.plan) && reverse.plan.before() == &after).then_some(reverse))
    }
}
