//! Build the rollback target after a verified trial. Another display tool
//! can change a single value during the confirmation countdown without any
//! hotplug or config-file event. Protect those values, still restore the
//! other fields, and require readback of the combined result. No persistence.

use std::collections::HashSet;

use super::model::{DisplayTarget, RefreshPolicy};
use super::plan::{Outputs, Plan, Step, Targets, same_device};
use crate::niri::{NiriOutput, NiriOutputAction as Action};

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Field {
    Mode,
    Scale,
    Transform,
    Position,
    Refresh,
}

impl Field {
    fn for_action(action: &Action) -> Option<Self> {
        match action {
            Action::Mode { .. } => Some(Self::Mode),
            Action::Scale(_) => Some(Self::Scale),
            Action::Transform(_) => Some(Self::Transform),
            Action::Position { .. } => Some(Self::Position),
            Action::Vrr { .. } => Some(Self::Refresh),
            _ => None,
        }
    }

    fn matches(self, expected: &DisplayTarget, actual: &DisplayTarget) -> bool {
        match self {
            Self::Mode => expected.mode_index == actual.mode_index,
            Self::Scale => (expected.scale - actual.scale).abs() < 0.0001,
            Self::Transform => expected.transform == actual.transform,
            Self::Position => expected.position == actual.position,
            // The compositor exposes instantaneous VRR, not the on-demand
            // policy. A game gaining focus is not a manual policy change.
            Self::Refresh => {
                expected.refresh == RefreshPolicy::OnDemand || expected.refresh == actual.refresh
            }
        }
    }

    fn keep(self, target: &mut DisplayTarget, current: &DisplayTarget) {
        match self {
            Self::Mode => target.mode_index = current.mode_index,
            Self::Scale => target.scale = current.scale,
            Self::Transform => target.transform = current.transform,
            Self::Position => target.position = current.position,
            Self::Refresh => target.refresh = current.refresh,
        }
    }
}

pub(super) struct Recovery<'a> {
    plan: &'a Plan,
    verified: bool,
    pub targets: Targets,
    superseded: HashSet<(String, Field)>,
    pub external: bool,
}

fn current(plan: &Plan, name: &str, new: &NiriOutput) -> Option<DisplayTarget> {
    let old = plan.outputs.get(name)?;
    // Mode indices are meaningful only within an identical list. A dock can
    // refresh it even if a panel reports no serial number or the same EDID.
    if !same_device(old, new) || old.modes != new.modes {
        return None;
    }
    DisplayTarget::observed(new)
}

impl<'a> Recovery<'a> {
    pub fn start(plan: &'a Plan, observed: Option<&Outputs>) -> Self {
        let mut result = Self {
            plan,
            verified: observed.is_some(),
            targets: plan.before.clone(),
            superseded: HashSet::new(),
            external: false,
        };
        if let Some(live) = observed {
            // Include untouched neighbours. A blanket position fix-up after
            // resizing would otherwise undo a user's drag on another screen.
            for (name, preview) in &plan.after {
                let Some(now) = live.get(name).and_then(|out| current(plan, name, out)) else {
                    continue;
                };
                for field in [
                    Field::Mode,
                    Field::Scale,
                    Field::Transform,
                    Field::Position,
                    Field::Refresh,
                ] {
                    if !field.matches(preview, &now) {
                        result.preserve(name, field, &now)
                    }
                }
            }
        }
        result
    }

    fn preserve(&mut self, name: &str, field: Field, now: &DisplayTarget) {
        if let Some(goal) = self.targets.get_mut(name)
            && !field.matches(goal, now)
        {
            field.keep(goal, now);
            self.external = true;
        }
        // Even a return to the initial value is evidence of a new
        // controller. Do not reclaim it if it changes a second time.
        self.superseded.insert((name.to_owned(), field));
    }

    /// None signals an unverified device. Some(false) is a deliberate skip.
    /// Re-read the affected field immediately before each inverse command.
    pub fn send_inverse(&mut self, step: &Step, outputs: &Outputs) -> Option<bool> {
        let name = &step.name;
        let now = current(self.plan, name, outputs.get(name)?)?;
        let field = Field::for_action(&step.apply)?;
        if !self.verified {
            // Lost acknowledgments can precede an actual change. While
            // applying or reversing a reload no stable preview was granted.
            return Some(true);
        }
        let after = self.plan.after.get(name)?;
        if self.superseded.contains(&(name.clone(), field)) || !field.matches(after, &now) {
            self.preserve(name, field, &now);
            return Some(false);
        }
        Some(true)
    }
}
