//! Compare the actual post-action identity, state and one-shot evidence with
//! the reviewed plan. These decisions never query the manager or run a job.
//! A timer's activation target must survive both startup and runtime changes.
//! A new inverse carries the original domain, including launcher receipts.

use super::{Completion, ServicePlan, Snapshot, check, permanent};
use crate::system_ops::SystemdUnitAction::*;

impl ServicePlan {
    pub(super) fn inverse(&self, after: &Snapshot, guarded: bool) -> Option<Self> {
        // A timer trigger is consent to run a job, not to control its
        // activation service later under an unrelated generic scope.
        if self.timer.is_some()
            || (self.unit().ends_with(".timer")
                && self
                    .application
                    .as_ref()
                    .is_some_and(|app| app.activation.is_none()))
        {
            return None;
        }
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
            requires_gate: guarded,
            // A new assessment must supply the post-change policy revision.
            firewall_revision: None,
            container_revision: None,
            application: self.application.clone(),
            timer: None,
        })
    }

    pub(super) fn confirms(&self, after: &Snapshot, completion: Completion) -> bool {
        let previous = &self.before;
        if after.pending
            || after.fragment != previous.fragment
            || after.digest != previous.digest
            || previous.trigger_service != after.trigger_service
        {
            return false;
        }
        // Runtime controls do not install units. Install controls must
        // leave the invocation alone, including its active/substate pair.
        if permanent(self.action) {
            if previous.status.active != after.status.active
                || previous.status.sub_state != after.status.sub_state
                || previous.invocation != after.invocation
            {
                return false;
            }
            let Some(proof) = &previous.install else {
                return false;
            };
            // A service's own explicit Alias= links may change. No other
            // name may have appeared or vanished during the operation.
            if previous
                .names
                .symmetric_difference(&after.names)
                .any(|name| !proof.links.contains(std::path::Path::new(name)))
            {
                return false;
            }
        } else if previous.status.enablement != after.status.enablement
            || previous.names != after.names
        {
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
                after.status.active == "inactive"
                    && match completion {
                        Completion::Readback => changed && after.completed,
                        Completion::Ran(time) => {
                            after.oneshot
                                && after.status.sub_state == "dead"
                                && time > previous.changed_at
                                && (after.changed_at == 0
                                    || (after.completed && after.changed_at == time))
                        }
                    }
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
