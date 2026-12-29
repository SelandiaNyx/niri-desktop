//! Capture a fresh immutable service plan for an explicit action. Evidence
//! is compared again after authorization and inside the administrator.
//! An inverse is another review, not a direct stop or silent compensation.

use super::{
    Change, Field, Issue, Reason, Report, Result, ServiceError, ServicePlan, systemd_ctrl,
    transport,
};
use std::time::Duration;

pub struct Review {
    change: Change,
    plan: ServicePlan,
    version: String,
}

impl Change {
    pub async fn review(self) -> Result<Review> {
        let kind = self.kind();
        let observed = systemd_ctrl::observe_package_service(
            kind.unit(),
            kind.package(),
            self.action.permanent(),
        )
        .await?;
        let status = &observed.snapshot.status;
        if (status.active == "active") != self.state.value(Field::Runtime)?
            || (status.enablement == "enabled") != self.state.value(Field::Startup)?
        {
            return Err(Reason::Changed.into());
        }
        let current = systemd_ctrl::review_container_action(kind, self.action, observed.snapshot)?;
        let plan = if let Some(approved) = &self.inverse {
            if !current.same_container_review(approved) {
                return Err(Reason::Changed.into());
            }
            approved.clone()
        } else if self.receipt {
            tokio::task::spawn_blocking(move || systemd_ctrl::review_container_undo(kind, &current))
                .await
                .map_err(|_| Reason::Unavailable)??
        } else {
            current
        };
        let version = transport::verify(self.clone()).await?;
        Ok(Review {
            change: self,
            plan,
            version,
        })
    }

    pub(super) fn observed(&self, after: &Report) -> bool {
        let other = match self.field {
            Field::Runtime => Field::Startup,
            Field::Startup => Field::Runtime,
        };
        after.kind() == self.kind()
            && after.value(self.field) == Ok(self.enable())
            && self.state.value(other) == after.value(other)
            && self.state.user == after.user
            && self.state.socket == after.socket
            && after.state().is_ok_and(|s| s.local())
    }
}

impl Review {
    pub fn change(&self) -> &Change {
        &self.change
    }
    pub fn links(&self) -> usize {
        self.plan.install_link_count()
    }

    pub async fn apply(self) -> Result<Option<Change>> {
        let change = self.change.clone();
        let outcome = systemd_ctrl::apply_container_service(self.plan.clone(), Gate(self)).await;
        // A lost receipt, timeout or custom definition never authorizes
        // a retry. Report only what the same manager can verify.
        let after = transport::status(change.kind()).await;
        outcome.result?;
        let after = after.map_err(|_| Issue::Unverified)?;
        if !change.observed(&after) {
            return Err(Issue::Unverified);
        }
        let Some(plan) = outcome.undo else {
            return Ok(None);
        };
        let Ok(mut inverse) = after.change(change.field) else {
            return Ok(None);
        };
        if inverse.action != plan.action() {
            return Ok(None);
        }
        inverse.inverse = Some(plan);
        Ok(Some(inverse))
    }
}

/// The transport receives a typed gate that cannot be constructed by the
/// generic systemd, package, scheduled task or desktop integration routes.
pub(crate) struct Gate(Review);
impl Gate {
    pub(crate) fn revision(&self) -> &str {
        &self.0.version
    }
    pub(crate) fn matches(&self, plan: &ServicePlan) -> bool {
        self.0.plan.same_container_review(plan)
            && self.0.change.action == plan.action()
            && self.0.change.kind().unit() == plan.unit()
    }
    pub(crate) async fn verify(self) -> std::result::Result<(), ServiceError> {
        let proof = tokio::time::timeout(Duration::from_secs(3), transport::verify(self.0.change))
            .await
            .map_err(|_| ServiceError::Busy)?
            .map_err(|_| ServiceError::Changed)?;
        if proof != self.0.version {
            return Err(ServiceError::Changed);
        }
        Ok(())
    }
}
