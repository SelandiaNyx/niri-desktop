//! Temporary user-owned documents. No actual service, real user settings
//! or connected device is consulted, including the missing-service case.

use super::*;
use crate::fs_safe::sockets::SocketWorkspace;
use niridesk_ipc::PerformanceAction;
use std::fs;

#[test]
fn performance_groups_preserve_user_bytes_and_reject_cross_undo() {
    let dir = SocketWorkspace::new().unwrap();
    let root = dir.join("state/niridesk");
    fs::create_dir_all(&root).unwrap();
    let file = root.join("performance.json");
    let original =
        "{\n\"mode\":\"bal\", \"extension\": [98765432198765432100,1e10], \"gaming_vrr\":true\n}";
    fs::write(&file, original).unwrap();
    let first = PerformanceDocument::open_in(&root).unwrap();
    assert!(!first.saved().auto_enabled);
    let second = first.set(Some(PerfMode::Gaming), Some(true)).unwrap();
    assert_eq!(second.undo_saved(), Some(first.saved()));
    assert_eq!(
        first.set(Some(PerfMode::Eco), None).err().unwrap().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert!(
        fs::read_to_string(&file)
            .unwrap()
            .contains("[98765432198765432100,1e10]")
    );
    let restored = second.undo().unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
    let old = PerformanceWallpaper::fixture(restored.clone());
    let changed = old.set(false, true).unwrap();
    assert_eq!(changed.undo_flags(), Some((true, true)));
    let profile = PerformanceDocument::open_in(&root).unwrap();
    assert!(profile.undo().is_err());
    assert!(profile.undo_saved().is_none());
    assert!(old.set(false, false).is_err());
    assert_eq!(changed.undo().unwrap().flags(), (true, true));
    let profile = PerformanceDocument::open_in(&root)
        .unwrap()
        .set(Some(PerfMode::Eco), Some(true))
        .unwrap();
    let current = PerformanceWallpaper::fixture(profile);
    assert!(current.undo_flags().is_none());
    assert!(current.undo().is_err());
}

#[test]
fn performance_invalid_known_values_do_not_become_writable_defaults() {
    let dir = SocketWorkspace::new().unwrap();
    let root = dir.join("state/niridesk");
    fs::create_dir_all(&root).unwrap();
    let file = root.join("performance.json");
    for value in [
        r#"{"mode":"turbo"}"#,
        r#"{"work_mode":""}"#,
        r#"{"auto_dynamic":"yes"}"#,
        r#"{"mode":"eco","mode":"balanced"}"#,
    ] {
        fs::write(&file, value).unwrap();
        assert!(PerformanceDocument::open_in(&root).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), value);
    }
}

#[tokio::test]
async fn missing_power_owner_never_claims_application_or_activates_auto() {
    let dir = SocketWorkspace::new().unwrap();
    let root = dir.join("state/niridesk");
    let mut worker = PerfOrchestrator::fixture(root.clone(), None);
    let view = worker.inspect().await.unwrap();
    assert!(view.power.is_none());
    assert!(!view.saved.auto_enabled);
    for action in [
        PerformanceAction::SetMode {
            revision: view.revision,
            mode: PerfMode::Gaming,
        },
        PerformanceAction::SetAuto {
            revision: view.revision,
            enabled: true,
        },
    ] {
        assert_eq!(worker.request(action, None).await, Err(UNAVAILABLE));
    }
    assert!(!root.exists());
    // Disabling an existing policy must remain possible offline.
    let doc = PerformanceDocument::open_in(&root)
        .unwrap()
        .set(None, Some(true))
        .unwrap();
    assert_eq!(
        worker
            .request(
                PerformanceAction::SetAuto {
                    revision: view.revision,
                    enabled: false
                },
                None
            )
            .await,
        Err(CHANGED)
    );
    let fresh = worker.inspect().await.unwrap();
    assert_eq!(fresh.saved, doc.saved());
    let off = worker
        .request(
            PerformanceAction::SetAuto {
                revision: fresh.revision,
                enabled: false,
            },
            None,
        )
        .await
        .unwrap();
    assert!(!off.saved.auto_enabled);
    assert!(
        off.undo
            .is_some_and(|u| u.saved.auto_enabled && u.restore_power.is_none())
    );
}

#[tokio::test]
async fn dormant_focus_never_rewrites_private_options_or_reloads_a_broken_file() {
    let dir = SocketWorkspace::new().unwrap();
    let root = dir.join("state/niridesk");
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("performance.json");
    let raw = r#"{"mode":"eco","gaming_vrr":{"opaque":42},"gaming_auto_dnd":"invalid"}"#;
    fs::write(&file, raw).unwrap();
    let mut worker = PerfOrchestrator::fixture(root.clone(), None);
    let view = worker.inspect().await.unwrap();
    assert_eq!(view.saved.mode, PerfMode::Eco);
    let doc = PerformanceDocument::open_in(&root).unwrap();
    assert!(!doc.data.gaming_auto_dnd);
    let changed = doc.set(Some(PerfMode::Gaming), None).unwrap();
    assert!(
        fs::read_to_string(&file)
            .unwrap()
            .contains(r#""gaming_vrr":{"opaque":42}"#)
    );
    changed.undo().unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), raw);
    fs::write(&file, "invalid").unwrap();
    worker.focus(None).await;
    assert_eq!(worker.outcome().mode, PerfMode::Eco);
    assert!(worker.reload().await.is_err());
    assert_eq!(worker.outcome().mode, PerfMode::Eco);
    assert_eq!(fs::read_to_string(&file).unwrap(), "invalid");
}

#[test]
fn legacy_work_mode_remains_the_preference_without_opting_in() {
    let dir = SocketWorkspace::new().unwrap();
    let root = dir.join("state/niridesk");
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("performance.json");
    let raw = r#"{"work_mode":"power-saver", "private":"unmodified"}"#;
    fs::write(&file, raw).unwrap();
    let old = PerformanceDocument::open_in(&root).unwrap();
    assert_eq!(old.saved().mode, PerfMode::Eco);
    assert!(!old.saved().auto_enabled);
    old.set(Some(PerfMode::Eco), None).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), raw);
    let new = old.set(Some(PerfMode::Gaming), None).unwrap();
    assert_eq!(new.saved().mode, PerfMode::Gaming);
    assert_eq!(new.data.work_mode, "power-saver");
    new.undo().unwrap();
    assert_eq!(fs::read_to_string(file).unwrap(), raw);
}
