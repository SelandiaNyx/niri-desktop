//! Explicit review and one write. READY is the final point at which
//! rejecting a stale service or UFW policy is guaranteed to dispatch
//! nothing. A confirmation never belongs to a different state or manager.

use super::super::environment::{MutationGuard, submit};
use super::{
    Backend, FirewallField, FirewallSwitch, Issue, Result, ServiceError, ServicePlan, State,
    systemd_ctrl,
};
use niridesk_config::firewall::{Action, Request};
use std::time::Duration;

pub struct FirewallReview {
    change: FirewallSwitch,
}

impl FirewallSwitch {
    /// Only public evidence belongs in the unprivileged preview. The
    /// administrator compares every transient object before a stop.
    pub async fn review(self) -> Result<FirewallReview> {
        self.recheck().await?;
        Ok(FirewallReview { change: self })
    }
    async fn recheck(&self) -> Result<()> {
        let state = State::read().await?.ok_or(Issue::Stale)?;
        state.allows(self.field)?;
        if state != self.state || !self.same(&state.propose(self.field).await?) {
            return Err(Issue::Stale);
        }
        Ok(())
    }

    /// Some unit types reach Active before their name is on the bus.
    /// Only redo a read on this transition, never the authorization or job.
    async fn observe(&self) -> Result<Option<State>> {
        let mut state = State::read().await;
        if self.field == FirewallField::Protection
            && self.backend() == Backend::Firewalld
            && self.enabled
        {
            for delay in [60, 120, 240, 480, 700] {
                if !matches!(
                    state,
                    Err(Issue::Conflict | Issue::Unreadable | Issue::Stale)
                ) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(delay)).await;
                state = State::read().await;
            }
        }
        state
    }

    pub(super) fn readback(&self, after: &State) -> bool {
        let other = match self.field {
            FirewallField::Protection => FirewallField::Startup,
            FirewallField::Startup => FirewallField::Protection,
        };
        self.backend() == after.backend
            && !after.status.conflict
            && after.value(self.field) == self.enabled
            && after.value(other) == self.current(other)
            && after.zone == self.state.zone
            && after.saved_version == self.state.saved_version
            && (self.field != FirewallField::Startup
                || (self.state.policy_version == after.policy_version
                    && self.state.status.unit.running == after.status.unit.running))
            && (self.backend() != Backend::Ufw || self.state.count == after.count)
    }
}

/// Only this module can construct evidence accepted by the service
/// transaction. Guarded package and timer callbacks cannot grant it.
pub(crate) struct FirewallGate(FirewallReview);

impl FirewallGate {
    pub(crate) fn revision(&self) -> &str {
        &self.0.change.state.version
    }
    pub(crate) fn matches(&self, plan: &ServicePlan) -> bool {
        let expected = &self.0.change;
        expected
            .plan
            .as_ref()
            .is_some_and(|p| p.same_firewall_review(plan))
            && plan.unit() == expected.backend().unit()
            && plan.action() == expected.field.action(expected.enabled)
    }

    pub(crate) async fn verify(self) -> std::result::Result<(), ServiceError> {
        tokio::time::timeout(Duration::from_secs(3), self.0.verify())
            .await
            .map_err(|_| ServiceError::Busy)?
            .map_err(|issue| match issue {
                Issue::Stale => ServiceError::Changed,
                _ => ServiceError::Protected,
            })
    }
}

impl FirewallReview {
    pub fn change(&self) -> &FirewallSwitch {
        &self.change
    }
    async fn verify(&self) -> Result<()> {
        self.change.recheck().await
    }
    pub async fn apply(self) -> Result<Option<FirewallSwitch>> {
        let _guard = MutationGuard::acquire()?;
        let change = self.change.clone();
        let outcome = if let Some(plan) = change.plan.clone() {
            let submitted = systemd_ctrl::apply_firewall_service(plan, FirewallGate(self)).await;
            submitted
                .result
                .map(|()| submitted.undo)
                .map_err(Issue::from)
        } else {
            if change.backend() != Backend::Ufw || change.field != FirewallField::Protection {
                return Err(Issue::Invalid);
            }
            let request = Request::new(
                crate::fs_safe::effective_uid(),
                Action::EnableUfw(change.enabled),
                &change.state.version,
            )?;
            submit(&request, self.verify()).await.map(|()| None)
        };
        // Refresh even on error. No second write is issued after an
        // acknowledgement is lost or a service condition is skipped.
        let readback = if outcome.is_ok() {
            change.observe().await
        } else {
            State::read().await
        };
        let inverse = outcome?;
        let after = readback
            .ok()
            .flatten()
            .filter(|s| change.readback(s))
            .ok_or(Issue::Unverified)?;
        let Ok(mut undo) = after.propose(change.field).await else {
            return Ok(None);
        };
        if change.plan.is_some() {
            let Some(verified) = inverse else {
                return Ok(None);
            };
            if !undo
                .plan
                .as_ref()
                .is_some_and(|p| p.same_firewall_review(&verified))
            {
                return Ok(None);
            }
            undo.plan = Some(verified);
        }
        Ok(Some(undo))
    }
}
