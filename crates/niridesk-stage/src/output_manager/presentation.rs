//! Read-only evidence for Studio's placement control. A policy accepted in
//! the IPC loop can still be waiting for output reconciliation or configure.
//! Compare the whole submitted surface set to avoid acknowledging a stale
//! primary, a missing replica or a newly rebound connector prematurely.

use niridesk_protocol::stage::{StageRailPresentation as Presentation, StageResponse};

use super::{OutputManager, StageRailOutputPolicy as Policy};

impl OutputManager {
    pub(crate) fn placement_response(
        &self,
        visible: bool,
        outputs_changed: bool,
        bound: usize,
        submitted: impl Fn(u32) -> bool,
    ) -> StageResponse {
        let targets = self.resolve_rail_target_outputs();
        let presentation = if !visible {
            Presentation::Hidden
        } else if outputs_changed
            || targets.is_empty()
            || targets.len() != bound
            || !targets.iter().copied().all(submitted)
        {
            Presentation::Pending
        } else {
            let fallback = match self.policy {
                Policy::Primary => self
                    .primary_output_name
                    .as_deref()
                    .is_some_and(|name| self.find_by_connector(name).is_none()),
                Policy::Focused => self
                    .focused_output_name
                    .as_deref()
                    .and_then(|name| self.find_by_connector(name))
                    .is_none(),
                Policy::All => false,
            };
            if fallback {
                Presentation::Fallback
            } else {
                Presentation::Submitted
            }
        };
        StageResponse::RailPlacement {
            pid: std::process::id(),
            policy: self.policy,
            primary_output: self.primary_output_name.clone(),
            focused_output: self.focused_output_name.clone(),
            presentation,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(m: &OutputManager, views: &[u32], dirty: bool, visible: bool) -> Presentation {
        let StageResponse::RailPlacement { presentation, .. } =
            m.placement_response(visible, dirty, views.len(), |id| views.contains(&id))
        else {
            panic!("missing placement response")
        };
        presentation
    }

    fn connect(m: &mut OutputManager, id: u32, connector: &str) {
        m.register_output(id);
        m.update_name(id, connector.to_owned());
        m.mark_done(id);
    }

    #[test]
    fn unplug_and_reconnect_wait_for_the_replacement_surface() {
        let mut m = OutputManager::new();
        m.set_policy(Policy::Primary, Some("OUT-B".into()), None);
        assert_eq!(evidence(&m, &[], false, true), Presentation::Pending);
        connect(&mut m, 1, "OUT-A");
        connect(&mut m, 3, "OUT-B");
        assert_eq!(evidence(&m, &[1], false, true), Presentation::Pending);
        assert_eq!(evidence(&m, &[3], false, true), Presentation::Submitted);
        m.remove_output(3);
        assert_eq!(evidence(&m, &[1], true, true), Presentation::Pending);
        assert_eq!(evidence(&m, &[1], false, true), Presentation::Fallback);
        connect(&mut m, 9, "OUT-B");
        assert_eq!(evidence(&m, &[3], false, true), Presentation::Pending);
        assert_eq!(evidence(&m, &[9], false, true), Presentation::Submitted);
    }

    #[test]
    fn focus_and_mirroring_require_exact_submitted_sets() {
        let mut m = OutputManager::new();
        connect(&mut m, 1, "OUT-A");
        connect(&mut m, 3, "OUT-B");
        m.set_policy(Policy::Focused, None, None);
        assert_eq!(evidence(&m, &[1], false, true), Presentation::Fallback);
        m.set_policy(Policy::Focused, None, Some("OUT-B".into()));
        assert_eq!(evidence(&m, &[1, 3], false, true), Presentation::Pending);
        assert_eq!(evidence(&m, &[3], false, true), Presentation::Submitted);
        m.set_policy(Policy::All, None, None);
        assert_eq!(evidence(&m, &[1], false, true), Presentation::Pending);
        assert_eq!(evidence(&m, &[1, 3], false, true), Presentation::Submitted);
        assert_eq!(evidence(&m, &[], false, false), Presentation::Hidden);
    }
}
