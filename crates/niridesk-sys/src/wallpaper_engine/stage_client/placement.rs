//! Read and apply only the current Full Stage's placement policy. Keep the
//! pidfd-bound client for both phases. A renderer restart must never let a
//! second process acknowledge the first one's work. No probe starts a daemon.

use std::time::Duration;

use niridesk_ipc::protocol::RailPlacementStatus as Status;
use niridesk_ipc::stage::StageRailPresentation;

use super::{
    StageClient, StageRailOutputPolicy as Policy, StageRequest, StageResponse, StageRole,
    StageSession,
};
use crate::RailPlacement;

/// A bounded session handle. Apply from the serialized backend command loop,
/// then inspect from an independent task so configure delays do not block it.
pub struct RailPlacementProbe {
    client: StageClient,
    pid: u32,
    target: Target,
}

impl StageSession {
    pub(crate) fn rail_placement_probe(
        &self,
        placement: &RailPlacement,
        focused: Option<&str>,
    ) -> Option<RailPlacementProbe> {
        let pid = self.rail_pid?;
        if !self.enabled || !self.rail_running || self.active_role != Some(StageRole::Full) {
            return None;
        }
        self.instance.as_ref()?.peer().verify(pid).ok()?;
        Some(RailPlacementProbe {
            client: self.client().with_timeout(Duration::from_millis(400)),
            pid,
            target: Target::new(placement, focused)?,
        })
    }
}

impl RailPlacementProbe {
    /// Acceptance only. Use readback before reporting a successful change.
    pub async fn submit(&self) -> bool {
        matches!(
            self.client.send_request(&self.target.request()).await,
            Ok(StageResponse::Ok { .. })
        )
    }

    /// Only an explicit Studio apply may wait through a configure. Normal
    /// compositor focus changes do not issue queries or schedule timers.
    pub async fn inspect(&self, wait_for_surface: bool) -> Status {
        let probe = async {
            let mut delay = Duration::from_millis(20);
            loop {
                let Ok(reply) = self
                    .client
                    .send_request(&StageRequest::InspectRailPlacement)
                    .await
                else {
                    return Status::Unconfirmed;
                };
                if let Some(status) = self.target.review(self.pid, reply) {
                    return status;
                }
                if !wait_for_surface {
                    return Status::Unconfirmed;
                }
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_millis(160));
            }
        };
        tokio::time::timeout(Duration::from_millis(1050), probe)
            .await
            .unwrap_or(Status::Unconfirmed)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Target {
    policy: Policy,
    primary: Option<String>,
    focused: Option<String>,
}

impl Target {
    fn new(placement: &RailPlacement, focus: Option<&str>) -> Option<Self> {
        let (policy, primary, focused) = match placement {
            RailPlacement::All => (Policy::All, None, None),
            RailPlacement::Primary => (Policy::Primary, None, None),
            RailPlacement::Focused => (
                Policy::Focused,
                None,
                focus
                    .filter(|s| RailPlacement::valid_connector(s))
                    .map(str::to_owned),
            ),
            RailPlacement::Output(name) if RailPlacement::valid_connector(name) => {
                (Policy::Primary, Some(name.clone()), None)
            }
            RailPlacement::Output(_) => return None,
        };
        Some(Self {
            policy,
            primary,
            focused,
        })
    }

    fn request(&self) -> StageRequest {
        StageRequest::SetOutputPolicy {
            policy: self.policy,
            primary_output: self.primary.clone(),
            focused_output: self.focused.clone(),
        }
    }

    // Pending is the sole retryable result. A different requested connector
    // matters even if both choices currently fall back to the same screen.
    fn review(&self, expected: u32, reply: StageResponse) -> Option<Status> {
        let StageResponse::RailPlacement {
            pid,
            policy,
            primary_output,
            focused_output,
            presentation,
        } = reply
        else {
            return Some(Status::Unconfirmed);
        };
        if pid != expected {
            return Some(Status::Unconfirmed);
        }
        if self.policy != policy || self.primary != primary_output || self.focused != focused_output
        {
            return Some(Status::NotLoaded);
        }
        Some(match presentation {
            StageRailPresentation::Submitted => Status::Applied,
            StageRailPresentation::Hidden => Status::Hidden,
            StageRailPresentation::Fallback => Status::Fallback,
            StageRailPresentation::Pending => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_policies_never_absorb_unrelated_focus() {
        assert_eq!(
            Target::new(&RailPlacement::Primary, Some("OUT-Z"))
                .unwrap()
                .primary,
            None
        );
        assert_eq!(
            Target::new(&RailPlacement::All, Some("OUT-Z"))
                .unwrap()
                .focused,
            None
        );
        assert_eq!(
            Target::new(&RailPlacement::Focused, Some("bad\nname"))
                .unwrap()
                .focused,
            None
        );
        assert!(Target::new(&RailPlacement::Output("bad\nname".into()), None).is_none());
    }

    #[test]
    fn receipt_needs_the_exact_saved_intent_and_renderer() {
        let target = Target::new(&RailPlacement::Output("offline".into()), Some("OUT-X")).unwrap();
        let reply = |pid, name: &str, presentation| StageResponse::RailPlacement {
            pid,
            policy: Policy::Primary,
            primary_output: Some(name.into()),
            focused_output: None,
            presentation,
        };
        use StageRailPresentation::{Fallback, Pending, Submitted};
        assert_eq!(target.review(8, reply(8, "offline", Pending)), None);
        assert_eq!(
            target.review(8, reply(9, "offline", Submitted)),
            Some(Status::Unconfirmed)
        );
        assert_eq!(
            target.review(8, reply(8, "other", Fallback)),
            Some(Status::NotLoaded)
        );
        assert_eq!(
            target.review(8, reply(8, "offline", Fallback)),
            Some(Status::Fallback)
        );
        assert_eq!(
            target.review(8, StageResponse::Ok { message: None }),
            Some(Status::Unconfirmed)
        );
    }

    #[tokio::test]
    async fn a_session_without_an_authenticated_renderer_is_inactive() {
        let mut session = StageSession::new();
        session.enabled = true;
        session.rail_running = true;
        session.active_role = Some(StageRole::Full);
        session.rail_pid = Some(std::process::id());
        assert!(
            session
                .rail_placement_probe(&RailPlacement::All, None)
                .is_none()
        );
    }
}
