//! Synthetic roots and typed observations only. These tests never connect
//! to a desktop, inhibit a real session, or call a power service.

use super::*;
use crate::fs_safe::sockets::SocketWorkspace;
use niridesk_ipc::{
    PerfMode, PerformanceSettings, PerformanceUndo, PowerProfile, PowerStatus, SceneGoal,
    ScenePart, SceneProfile, SceneStage,
};
use std::{fs, os::unix::fs::symlink, path::Path};

const ECO: SceneGoal = SceneGoal::Apply(SceneProfile::Eco);
const GAMING: SceneGoal = SceneGoal::Apply(SceneProfile::Gaming);
const LEDGER: &str = "desktop-mode-snapshot-v2.json";

fn offline(root: &Path, goal: SceneGoal) -> ScenePlan {
    ScenePlan::inspect_in(root, None, Some(goal)).unwrap()
}

fn live(root: &Path) -> SceneLive {
    let current = local::Local::read(root).observe(None);
    SceneLive {
        session: [1; 32],
        quiet_generation: 0,
        rail_generation: 0,
        rail: true,
        quiet: false,
        telemetry: current.telemetry.unwrap(),
        night: current.night.unwrap(),
        awake: Some(SceneAwake::Available),
        performance: Some(PerformanceReview {
            revision: [2; 32],
            saved: current.power.unwrap().saved,
            power: Some(PowerStatus {
                active: PowerProfile::Balanced,
                saver: true,
                balanced: true,
                performance: true,
                held_elsewhere: false,
                degraded: None,
            }),
            temporary_game: false,
            undo: None,
        }),
    }
}

#[test]
fn absent_root_is_passively_read_and_first_creation_fully_reverses() {
    let dir = SocketWorkspace::new().unwrap();
    let root = dir.join("niridesk");
    let plan = offline(&root, ECO);
    assert_eq!(plan.review().stage, SceneStage::Ready);
    assert!(!root.exists());
    let applied = plan.apply_offline(|| true).unwrap();
    assert_eq!(applied.stage, SceneStage::Completed);
    assert!(applied.confirmed.contains(ScenePart::Performance));
    assert!(applied.skipped.contains(ScenePart::Awake));
    let undo = offline(&root, SceneGoal::Undo)
        .apply_offline(|| true)
        .unwrap();
    assert_eq!(undo.stage, SceneStage::Completed);
    assert_eq!(undo.active, None);
    assert!(!root.join("night-light.json").exists());
    assert!(!root.join("performance.json").exists());
}

#[test]
fn older_snapshot_and_unknown_fields_survive_even_when_optional_document_is_invalid() {
    let root = SocketWorkspace::new().unwrap();
    let old = root.join("desktop-mode-snapshot.json");
    let power = root.join("performance.json");
    let night = root.join("night-light.json");
    let raw = "{ \"enabled\": false, \"custom\" : [ 12, 3 ], \"schedule\": true }\n";
    fs::write(&old, "bogus").unwrap();
    fs::write(&power, "{\"mode\":\"unknown-future-profile\"}").unwrap();
    fs::write(&night, raw).unwrap();
    let plan = offline(&root, ECO);
    assert!(plan.review().legacy);
    assert!(plan.review().skipped.contains(ScenePart::Performance));
    plan.apply_offline(|| true).unwrap();
    assert!(
        fs::read_to_string(&night)
            .unwrap()
            .contains("\"custom\" : [ 12, 3 ]")
    );
    assert_eq!(
        offline(&root, GAMING).review().stage,
        SceneStage::RestoreFirst
    );
    offline(&root, SceneGoal::Undo)
        .apply_offline(|| true)
        .unwrap();
    assert_eq!(fs::read_to_string(night).unwrap(), raw);
    assert_eq!(fs::read_to_string(old).unwrap(), "bogus");
    assert!(
        fs::read_to_string(power)
            .unwrap()
            .contains("unknown-future")
    );
}

#[test]
fn offline_edits_stop_if_socket_appears_or_snapshot_was_replaced() {
    let root = SocketWorkspace::new().unwrap();
    assert!(offline(&root, ECO).apply_offline(|| false).is_err());
    assert!(!root.join(LEDGER).exists());
    let path = root.join("night-light.json");
    fs::write(&path, "{}").unwrap();
    let preview = offline(&root, ECO);
    fs::rename(&path, root.join("old")).unwrap();
    fs::write(&path, "{}").unwrap();
    assert!(preview.apply_offline(|| true).is_err());
    assert!(!root.join(LEDGER).exists());
    let calls = std::cell::Cell::new(0);
    let result = offline(&root, ECO).apply_offline(|| {
        calls.set(calls.get() + 1);
        calls.get() < 3
    });
    assert!(result.is_err());
    assert_eq!(calls.get(), 3);
    assert!(!root.join("performance.json").exists());
    let review = offline(&root, SceneGoal::Undo).review();
    assert!(review.changes.contains(ScenePart::Night));
}

#[test]
fn parallel_and_lost_transactions_cannot_double_apply() {
    let root = SocketWorkspace::new().unwrap();
    let a = offline(&root, ECO);
    let b = offline(&root, ECO);
    let mut tx = SceneTransaction::begin(a, None).unwrap();
    assert!(SceneTransaction::begin(b, None).is_err());
    assert_eq!(tx.next_command().unwrap(), Some(SceneCommand::Saved));
    assert!(tx.next_command().is_err());
    drop(tx);
    let view = ScenePlan::inspect_in(&root, None, None).unwrap().review();
    assert_eq!(view.stage, SceneStage::Incomplete);
    assert_eq!(view.active, Some(SceneProfile::Eco));
    assert_eq!(offline(&root, ECO).review().stage, SceneStage::RestoreFirst);
    offline(&root, SceneGoal::Undo)
        .apply_offline(|| true)
        .unwrap();
    assert!(!root.join("night-light.json").exists());
}

#[test]
fn changed_group_survives_partial_undo_and_keeping_does_not_reapply() {
    let root = SocketWorkspace::new().unwrap();
    offline(&root, ECO).apply_offline(|| true).unwrap();
    let p = root.join("performance.json");
    let custom = "{ \"mode\": \"eco\", \"auto_dynamic\":false, \"extra\":99 }";
    fs::write(&p, custom).unwrap();
    let plan = offline(&root, SceneGoal::Undo);
    assert!(plan.review().skipped.contains(ScenePart::Performance));
    let result = plan.apply_offline(|| true).unwrap();
    assert_eq!(result.stage, SceneStage::Incomplete);
    assert!(!root.join("night-light.json").exists());
    let kept = offline(&root, SceneGoal::Keep)
        .apply_offline(|| true)
        .unwrap();
    assert!(kept.active.is_none());
    assert_eq!(fs::read_to_string(p).unwrap(), custom);
}

#[test]
fn damaged_legacy_and_symlinked_v2_ledger_never_become_instructions() {
    let root = SocketWorkspace::new().unwrap();
    let p = root.join(LEDGER);
    symlink("nonexistent", &p).unwrap();
    assert!(ScenePlan::inspect_in(&root, None, None).is_err());
    fs::remove_file(&p).unwrap();
    offline(&root, ECO).apply_offline(|| true).unwrap();
    let original = fs::read_to_string(&p).unwrap();
    let preview = offline(&root, SceneGoal::Keep);
    fs::write(&p, &original).unwrap();
    assert!(preview.apply_offline(|| true).is_err());
    for bad in [
        original.replace("\"version\":2", "\"version\":3"),
        original.replace("\"version\":2", "\"version\":2,\"version\":2"),
        original.replace("\"profile\":\"eco\"", "\"profile\":\"focus\""),
        original.replace("\"kelvin\":4200", "\"kelvin\":666"),
    ] {
        assert_ne!(original, bad);
        fs::write(&p, &bad).unwrap();
        assert!(ScenePlan::inspect_in(&root, None, None).is_err());
        assert_eq!(fs::read_to_string(&p).unwrap(), bad);
    }
}

#[test]
fn manual_inhibitor_and_temporary_or_external_profile_are_never_seized() {
    let root = SocketWorkspace::new().unwrap();
    let mut state = live(&root);
    state.awake = Some(SceneAwake::Manual);
    state.performance.as_mut().unwrap().temporary_game = true;
    for goal in [ECO, GAMING] {
        let v = ScenePlan::inspect_in(&root, Some(state), Some(goal))
            .unwrap()
            .review();
        assert!(v.skipped.contains(ScenePart::Awake));
        assert!(v.skipped.contains(ScenePart::Performance));
    }
    let p = state.performance.as_mut().unwrap();
    p.temporary_game = false;
    p.power.as_mut().unwrap().held_elsewhere = true;
    let plan = ScenePlan::inspect_in(&root, Some(state), Some(GAMING)).unwrap();
    assert!(plan.review().skipped.contains(ScenePart::Performance));
    state.quiet = true;
    assert!(SceneTransaction::begin(plan, Some(state)).is_err());
    assert!(!root.join(LEDGER).exists());
}

#[test]
fn missing_live_ack_or_shell_restart_never_authorizes_inverse() {
    let root = SocketWorkspace::new().unwrap();
    let mut state = live(&root);
    let plan = ScenePlan::inspect_in(&root, Some(state), Some(GAMING)).unwrap();
    let mut tx = SceneTransaction::begin(plan, Some(state)).unwrap();
    assert!(matches!(
        tx.next_command().unwrap(),
        Some(SceneCommand::Quiet {
            generation: 0,
            before: false,
            target: true
        })
    ));
    state.quiet = true;
    tx.acknowledge(SceneResult::Verified).unwrap();
    assert!(matches!(
        tx.next_command().unwrap(),
        Some(SceneCommand::Rail { .. })
    ));
    state.rail = false;
    assert!(tx.acknowledge(SceneResult::Unconfirmed).is_err());
    assert!(tx.next_command().is_err());
    drop(tx);
    let inspect = |s| {
        ScenePlan::inspect_in(&root, Some(s), Some(SceneGoal::Undo))
            .unwrap()
            .review()
    };
    let same = inspect(state);
    assert!(same.skipped.contains(ScenePart::Rail));
    assert!(same.changes.contains(ScenePart::Quiet));
    state.quiet_generation += 2;
    assert_eq!(inspect(state).stage, SceneStage::Unavailable);
    state.quiet_generation = 0;
    state.session = [3; 32];
    assert_eq!(inspect(state).stage, SceneStage::Unavailable);
}

#[test]
fn live_performance_requires_exact_profile_and_session_receipt() {
    let root = SocketWorkspace::new().unwrap();
    let mut state = live(&root);
    state.quiet = true;
    state.rail = false;
    state.awake = Some(SceneAwake::Manual);
    let plan = ScenePlan::inspect_in(&root, Some(state), Some(GAMING)).unwrap();
    let mut tx = SceneTransaction::begin(plan, Some(state)).unwrap();
    assert!(matches!(
        tx.next_command().unwrap(),
        Some(SceneCommand::Performance { undo: false, .. })
    ));
    let doc = crate::dbus_services::PerformanceDocument::open_in(&root).unwrap();
    let p = state.performance.as_mut().unwrap();
    p.undo = Some(PerformanceUndo {
        saved: doc.saved(),
        restore_power: Some(PowerProfile::Balanced),
    });
    let doc = doc.set(Some(PerfMode::Gaming), Some(false)).unwrap();
    p.revision = [7; 32];
    p.saved = doc.saved();
    p.power.as_mut().unwrap().active = PowerProfile::Performance;
    tx.acknowledge(SceneResult::Performance(*p)).unwrap();
    assert_eq!(tx.next_command().unwrap(), None);
    drop(tx);
    let inspect = |s| {
        ScenePlan::inspect_in(&root, Some(s), Some(SceneGoal::Undo))
            .unwrap()
            .review()
    };
    assert!(inspect(state).changes.contains(ScenePart::Performance));
    assert!(
        offline(&root, SceneGoal::Undo)
            .review()
            .skipped
            .contains(ScenePart::Performance)
    );
    state.performance.as_mut().unwrap().undo = Some(PerformanceUndo {
        saved: PerformanceSettings {
            mode: PerfMode::Balanced,
            auto_enabled: false,
        },
        restore_power: Some(PowerProfile::Saver),
    });
    assert!(inspect(state).skipped.contains(ScenePart::Performance));
    state.performance.as_mut().unwrap().revision = [9; 32];
    assert!(inspect(state).skipped.contains(ScenePart::Performance));
}
