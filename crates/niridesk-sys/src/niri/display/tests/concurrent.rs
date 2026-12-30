//! Exercise a second display controller intervening in a confirmed trial.
//! The private peer records every write. No real output is ever addressed.

use super::{fixture::*, *};
use crate::niri::display::{recovery::Recovery, session::run};

fn two_panels() -> Rig {
    let rig = Rig::new();
    let mut peer = sample();
    peer.name = "out-b".into();
    peer.serial = Some("second".into());
    peer.logical.as_mut().unwrap().x = 2000;
    rig.peer
        .borrow_mut()
        .outputs
        .insert(peer.name.clone(), peer);
    rig
}

#[tokio::test]
async fn external_scale_during_countdown_is_preserved_and_the_other_output_is_restored() {
    run_case(async {
        for keep in [false, true] {
            let rig = two_panels();
            let outcome = run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
                rig.peer
                    .borrow_mut()
                    .outputs
                    .get_mut("out-b")
                    .unwrap()
                    .logical
                    .as_mut()
                    .unwrap()
                    .scale = 1.75;
                keep
            })
            .await;
            assert_eq!(outcome, Err(DisplayError::ExternalLayout));
            let peer = rig.peer.borrow();
            assert_eq!(peer.outputs["out-b"].logical.as_ref().unwrap().scale, 1.75);
            assert_eq!(peer.outputs["out-a"].logical.as_ref().unwrap().scale, 1.25);
            assert_eq!(
                peer.calls,
                vec![
                    ("out-a".into(), 1.5),
                    ("out-b".into(), 1.5),
                    ("out-a".into(), 1.25)
                ]
            );
            assert!(!rig.target.exists());
            assert!(!rig.paths.state.exists());
        }
    })
    .await
}

#[tokio::test]
async fn a_drag_on_an_untouched_neighbour_survives_scaling_rollback() {
    run_case(async {
        let rig = two_panels();
        let mut req = rig.request(1.5);
        let PreviewRequest::Apply { edits, .. } = &mut req else {
            panic!("apply request")
        };
        edits
            .iter_mut()
            .find(|edit| edit.observed.name == "out-b")
            .unwrap()
            .target
            .scale = 1.25;
        let outcome = run(rig.paths.clone(), &rig.client, req, || async {
            rig.peer
                .borrow_mut()
                .outputs
                .get_mut("out-b")
                .unwrap()
                .logical
                .as_mut()
                .unwrap()
                .x = 2180;
            false
        })
        .await;
        assert_eq!(outcome, Err(DisplayError::ExternalLayout));
        let peer = rig.peer.borrow();
        assert_eq!(peer.outputs["out-b"].logical.as_ref().unwrap().x, 2180);
        assert_eq!(
            peer.calls,
            vec![("out-a".into(), 1.5), ("out-a".into(), 1.25)]
        );
        assert!(!rig.target.exists());
    })
    .await
}

#[test]
fn recheck_changes_after_the_first_recovery_snapshot() {
    let plan = plan("", sample(), |target| target.scale = 1.5).unwrap();
    let mut now = plan.outputs.clone();
    now.get_mut("out-a")
        .unwrap()
        .logical
        .as_mut()
        .unwrap()
        .scale = 1.5;
    let mut recovery = Recovery::start(&plan, Some(&now));
    now.get_mut("out-a")
        .unwrap()
        .logical
        .as_mut()
        .unwrap()
        .scale = 2.0;
    assert_eq!(recovery.send_inverse(&plan.steps[0], &now), Some(false));
    assert!(recovery.external);
    assert_eq!(recovery.targets["out-a"].scale, 2.0);
    now.get_mut("out-a").unwrap().modes.reverse();
    assert_eq!(recovery.send_inverse(&plan.steps[0], &now), None);
}

#[test]
fn a_manual_mode_change_does_not_forfeit_our_own_scale_rollback() {
    let plan = plan("", sample(), |target| target.scale = 1.5).unwrap();
    let mut now = plan.outputs.clone();
    let panel = now.get_mut("out-a").unwrap();
    panel.logical.as_mut().unwrap().scale = 1.5;
    panel.current_mode = Some(1);
    let mut recovery = Recovery::start(&plan, Some(&now));
    assert_eq!(recovery.send_inverse(&plan.steps[0], &now), Some(true));
    assert_eq!(recovery.targets["out-a"].mode_index, 1);
    assert_eq!(recovery.targets["out-a"].scale, 1.25);
}

#[tokio::test]
async fn a_lost_first_rollback_snapshot_does_not_leave_a_trial_applied() {
    run_case(async {
        let rig = Rig::new();
        let outcome = run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
            rig.peer.borrow_mut().lose_next_snapshot = true;
            false
        })
        .await;
        assert_eq!(outcome, Ok(PreviewOutcome::Reverted));
        assert_eq!(rig.scale(), 1.25);
        assert_eq!(rig.peer.borrow().calls.len(), 2);
        assert!(!rig.target.exists());
    })
    .await
}

#[test]
fn once_an_external_edit_is_seen_the_same_field_is_never_overwritten_again() {
    let plan = plan("", sample(), |target| target.scale = 1.5).unwrap();
    let mut now = plan.outputs.clone();
    let mut recovery = Recovery::start(&plan, Some(&now));
    now.get_mut("out-a")
        .unwrap()
        .logical
        .as_mut()
        .unwrap()
        .scale = 1.5;
    assert_eq!(recovery.send_inverse(&plan.steps[0], &now), Some(false));
    assert!(recovery.external);
    assert_eq!(recovery.targets["out-a"].scale, 1.5);
}

#[test]
fn new_mode_list_invalidates_a_plan_even_if_the_current_mode_is_unchanged() {
    let plan = plan("", sample(), |t| t.scale = 1.5).unwrap();
    let mut live = plan.outputs.clone();
    live.get_mut("out-a").unwrap().modes.pop();
    assert!(!plan.topology_matches(&live));
    assert!(!plan.matches(&live, &plan.before));
}

#[tokio::test]
async fn a_late_drag_after_the_last_inverse_never_gets_a_blind_position_command() {
    run_case(async {
        let rig = two_panels();
        let outcome = run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
            rig.peer.borrow_mut().drag_after = Some(4);
            false
        })
        .await;
        // The change followed our inverse command. We cannot prove whether
        // it was a drag or automatic placement. Do not claim a full restore.
        assert_eq!(outcome, Err(DisplayError::RecoveryIncomplete));
        let peer = rig.peer.borrow();
        assert_eq!(peer.outputs["out-b"].logical.as_ref().unwrap().x, 2740);
        assert_eq!(peer.outputs["out-a"].logical.as_ref().unwrap().scale, 1.25);
        assert_eq!(peer.outputs["out-b"].logical.as_ref().unwrap().scale, 1.25);
        assert_eq!(peer.calls.len(), 4);
        assert!(!rig.target.exists());
    })
    .await
}
