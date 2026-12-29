//! In-memory manager only. These tests must never inspect the current
//! session, run systemctl, write the real journal, or enter Polkit.

use super::super::{Completion, Control, execute_guarded, prepare, prepare_trigger};
use super::*;
use crate::systemd_ctrl::tests::transactions::installed;
use SystemdUnitAction::*;
use std::cell::Cell;

fn snapshot(kind: RemoteServiceKind, active: bool) -> Snapshot {
    let mut state = installed(false);
    state.install = None;
    state.names = [kind.unit_name().to_owned()].into();
    state.fragment = format!("/usr/lib/systemd/system/{}", kind.unit_name()).into();
    if !active {
        state.status.active = "inactive".into();
        state.status.sub_state = "dead".into();
    }
    state
}

struct Fake {
    before: Snapshot,
    writes: Cell<usize>,
}

impl Control for Fake {
    async fn observe(&self, _: &Target, _: bool) -> Result<Snapshot, ServiceError> {
        Ok(self.before.clone())
    }
    async fn mutate(
        &self,
        _: &ServicePlan,
        gate: impl Future<Output = Result<(), ServiceError>> + Send,
    ) -> Result<Completion, ServiceError> {
        gate.await?;
        self.writes.set(self.writes.get() + 1);
        Ok(Completion::Readback)
    }
}

#[test]
fn guarded_callback_is_not_remote_authority_even_for_an_inverse() {
    for kind in RemoteServiceKind::ALL {
        let mut plan = review_remote_action(kind, Start, snapshot(kind, false)).unwrap();
        assert!(Scope::Remote.permits(&plan));
        assert!(!Scope::General.permits(&plan));
        assert!(!Scope::Guarded.permits(&plan));
        let inverse = plan.inverse(&snapshot(kind, true), true).unwrap();
        assert!(Scope::Remote.permits(&inverse));
        assert!(!Scope::General.permits(&inverse));
        assert!(!Scope::Guarded.permits(&inverse));
        assert_eq!(inverse.action(), Stop);
        plan.requires_gate = false;
        assert!(!Scope::Remote.permits(&plan));
        assert!(!Scope::Guarded.permits(&plan));
        plan.requires_gate = true;
        plan.target.package = Some("unrelated".to_owned());
        assert!(!Scope::Remote.permits(&plan));
    }
}

#[tokio::test]
async fn generic_unit_package_and_timer_cannot_switch_remote_targets() {
    for kind in RemoteServiceKind::ALL {
        let mut manager = Fake {
            before: snapshot(kind, false),
            writes: Cell::new(0),
        };
        for package in [None, Some(kind.package())] {
            for action in [Some(Start), Some(Restart), Some(Enable), None] {
                let result = prepare(&manager, kind.unit_name(), false, package, action).await;
                assert!(matches!(result, Err(ServiceError::Protected)));
            }
        }
        manager.before.names = ["nightly.timer".into()].into();
        manager.before.trigger_service = Some(kind.unit_name().into());
        let result = prepare_trigger(&manager, "nightly.timer", false).await;
        assert!(matches!(result, Err(ServiceError::Protected)));
        assert_eq!(manager.writes.get(), 0);
    }
}

#[tokio::test]
async fn changed_session_after_ready_cancels_before_the_only_write() {
    let kind = RemoteServiceKind::Sshd;
    let manager = Fake {
        before: snapshot(kind, true),
        writes: Cell::new(0),
    };
    let plan = review_remote_action(kind, Stop, manager.before.clone()).unwrap();
    let result = execute_guarded(&manager, plan, None, true, async {
        Err(ServiceError::Changed)
    })
    .await;
    assert_eq!(result.result, Err(ServiceError::Changed));
    assert_eq!(manager.writes.get(), 0);
    assert!(result.undo.is_none());
}

#[test]
fn changing_identity_or_adding_a_timer_invalidates_the_review() {
    let kind = RemoteServiceKind::Sshd;
    let plan = review_remote_action(kind, Stop, snapshot(kind, true)).unwrap();
    let mut changed = plan.clone();
    assert!(plan.same_remote_review(&changed));
    changed.before.invocation = "other".into();
    assert!(!plan.same_remote_review(&changed));
    changed = plan.clone();
    changed.application = Some(journal::ApplicationProof {
        scope: "editor.desktop".to_owned(),
        activation: None,
    });
    assert!(!plan.same_remote_review(&changed));
    assert!(!Scope::Remote.permits(&changed));
    changed = plan.clone();
    changed.timer = Some(Box::new((target(kind), snapshot(kind, true))));
    assert!(!plan.same_remote_review(&changed));
    assert!(!Scope::Remote.permits(&changed));
    assert!(!Scope::General.permits(&changed));
    assert!(!Scope::Guarded.permits(&changed));
}
