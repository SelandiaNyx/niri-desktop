//! Exercise end-to-end transactions against a private peer and the installed
//! Niri validator. No command or file points at the active desktop.

use super::{fixture::*, *};
use crate::niri::display::{files::Store, session::run};
use DisplayError::*;
use PreviewOutcome::*;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

#[tokio::test]
async fn save_and_undo_a_first_edit_then_restore_absence() {
    run_case(async {
        let rig = Rig::new();
        assert!(!rig.context().can_undo);
        let result = run(rig.paths.clone(), &rig.client, rig.request(1.0), || async {
            assert_eq!(rig.scale(), 1.0);
            assert!(!rig.target.exists());
            assert!(!rig.paths.state.exists());
            assert!(matches!(Store::open(rig.paths.clone(), true), Err(Busy)));
            true
        })
        .await;
        assert_eq!(result, Ok(Saved));
        assert!(rig.context().can_undo);
        assert_eq!(rig.target.metadata().unwrap().mode() & 0o777, 0o600);
        assert!(
            fs::read_to_string(&rig.target)
                .unwrap()
                .contains("flipped-180")
        );
        let state = &rig.paths.state;
        assert_eq!(state.metadata().unwrap().mode() & 0o777, 0o700);
        let record = state.read_dir().unwrap().next().unwrap().unwrap();
        assert_eq!(record.metadata().unwrap().mode() & 0o777, 0o600);
        assert_eq!(
            run(
                rig.paths.clone(),
                &rig.client,
                PreviewRequest::Undo,
                || async { true }
            )
            .await,
            Ok(Undone)
        );
        assert_eq!(rig.scale(), 1.25);
        assert!(!rig.target.exists());
        assert!(!rig.context().can_undo);
        assert_eq!(
            run(
                rig.paths.clone(),
                &rig.client,
                PreviewRequest::Undo,
                || async { true }
            )
            .await,
            Err(NoUndo)
        );
    })
    .await;
}

#[tokio::test]
async fn cancel_does_not_write_and_broken_backup_blocks_publication() {
    run_case(async {
        let rig = Rig::new();
        let request = rig.request(1.5);
        assert_eq!(
            run(rig.paths.clone(), &rig.client, request.clone(), || async {
                false
            })
            .await,
            Ok(Reverted)
        );
        assert_eq!(rig.scale(), 1.25);
        assert!(!rig.paths.state.exists());
        assert!(!rig.target.exists());
        fs::write(&rig.paths.state, b"occupied").unwrap();
        assert_eq!(
            run(rig.paths.clone(), &rig.client, request, || async { true }).await,
            Err(Storage)
        );
        assert_eq!(rig.scale(), 1.25);
        assert!(!rig.target.exists());
        assert_eq!(fs::read(&rig.paths.state).unwrap(), b"occupied");
    })
    .await;
}

#[tokio::test]
async fn edit_in_dialog_wins_and_a_stale_form_cannot_apply() {
    run_case(async {
        let rig = Rig::new();
        let request = rig.request(1.5);
        let manual = "// manually added\n";
        assert_eq!(
            run(rig.paths.clone(), &rig.client, request.clone(), || async {
                crate::fs_safe::atomic_write_bytes_strict(
                    &rig.target,
                    manual.as_bytes(),
                    0o600,
                    true,
                )
                .unwrap();
                true
            })
            .await,
            Err(Conflict)
        );
        assert_eq!(rig.scale(), 1.25);
        assert_eq!(
            run(rig.paths.clone(), &rig.client, request, || async { true }).await,
            Err(Conflict)
        );
        assert_eq!(rig.peer.borrow().calls.len(), 2);
        assert!(!rig.paths.state.exists());
        assert_eq!(fs::read_to_string(&rig.target).unwrap(), manual);
    })
    .await;
}

#[tokio::test]
async fn undo_reinstates_exact_original_bytes_and_mode_and_honours_external_changes() {
    run_case(async {
        let rig = Rig::new();
        let text = "// 我的显示器\r\noutput \"out-a\" { scale 1.25; } // note\r\n";
        crate::fs_safe::atomic_write_bytes_strict(&rig.target, text.as_bytes(), 0o600, true)
            .unwrap();
        fs::set_permissions(&rig.target, fs::Permissions::from_mode(0o640)).unwrap();
        let save = run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
            true
        })
        .await;
        assert_eq!(save, Ok(Saved));
        assert_eq!(
            fs::read_to_string(&rig.target).unwrap(),
            text.replace("1.25", "1.5")
        );
        fs::write(&rig.target, "// edited\n").unwrap();
        assert!(!rig.context().can_undo);
        assert_eq!(
            run(
                rig.paths.clone(),
                &rig.client,
                PreviewRequest::Undo,
                || async { true }
            )
            .await,
            Err(NoUndo)
        );
        fs::write(&rig.target, text.replace("1.25", "1.5")).unwrap();
        assert_eq!(
            run(
                rig.paths.clone(),
                &rig.client,
                PreviewRequest::Undo,
                || async { true }
            )
            .await,
            Ok(Undone)
        );
        assert_eq!(fs::read_to_string(&rig.target).unwrap(), text);
        assert_eq!(rig.target.metadata().unwrap().mode() & 0o777, 0o640);
    })
    .await;
}

#[tokio::test]
async fn invalid_included_file_prevents_all_compositor_changes() {
    run_case(async {
        let rig = Rig::new();
        fs::write(
            rig.paths.niri.join("broken.kdl"),
            "unknown-output-setting\n",
        )
        .unwrap();
        fs::write(
            rig.paths.niri.join("config.kdl"),
            format!("{ROOT}include \"broken.kdl\"\n"),
        )
        .unwrap();
        assert_eq!(
            run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
                true
            })
            .await,
            Err(Configuration)
        );
        assert!(rig.peer.borrow().calls.is_empty());
        assert!(!rig.target.exists());
    })
    .await;
}

#[tokio::test]
async fn acknowledgement_without_effect_never_reaches_keep() {
    run_case(async {
        let rig = Rig::new();
        rig.peer.borrow_mut().ignore = Some(1);
        let outcome = run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
            panic!("showed a false confirmation")
        })
        .await;
        assert_eq!(outcome, Err(Unverified));
        assert_eq!(rig.scale(), 1.25);
        assert_eq!(rig.peer.borrow().calls.len(), 2);
        assert!(!rig.target.exists());
    })
    .await;
}

fn pair() -> Rig {
    let rig = Rig::new();
    let mut second = sample();
    second.name = "out-b".into();
    second.serial = Some("2".into());
    second.logical.as_mut().unwrap().x = 2000;
    rig.peer
        .borrow_mut()
        .outputs
        .insert(second.name.clone(), second);
    rig
}

#[tokio::test]
async fn lost_second_acknowledgement_rolls_back_both_outputs_in_reverse_order() {
    run_case(async {
        let rig = pair();
        rig.peer.borrow_mut().lost_reply = Some(2);
        let result = run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
            panic!("must not confirm")
        })
        .await;
        assert_eq!(result, Err(Rejected));
        assert_eq!(
            rig.peer.borrow().calls,
            vec![
                ("out-a".into(), 1.5),
                ("out-b".into(), 1.5),
                ("out-b".into(), 1.25),
                ("out-a".into(), 1.25)
            ]
        );
        assert!(!rig.target.exists());
    })
    .await;
}

#[tokio::test]
async fn hot_swap_never_sends_the_old_outputs_settings_to_a_replacement() {
    run_case(async {
        let rig = pair();
        let result = run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
            rig.peer
                .borrow_mut()
                .outputs
                .get_mut("out-b")
                .unwrap()
                .serial = Some("replaced".into());
            false
        })
        .await;
        assert_eq!(result, Err(RecoveryIncomplete));
        assert_eq!(
            rig.peer.borrow().calls,
            vec![
                ("out-a".into(), 1.5),
                ("out-b".into(), 1.5),
                ("out-a".into(), 1.25)
            ]
        );
        assert!(!rig.target.exists());
    })
    .await;
}

#[tokio::test]
async fn watcher_mismatch_reverses_file_and_live_preview() {
    run_case(async {
        let rig = Rig::new();
        rig.peer.borrow_mut().reset_on_publish = Some(rig.target.clone());
        assert_eq!(
            run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
                true
            })
            .await,
            Err(Unverified)
        );
        assert!(!rig.target.exists());
        assert_eq!(rig.scale(), 1.25);
    })
    .await;
}

#[tokio::test]
async fn watcher_failure_during_undo_keeps_previous_undo_slot() {
    run_case(async {
        let rig = Rig::new();
        let text = "output \"out-a\" { scale 1.25; }\n";
        crate::fs_safe::atomic_write_bytes_strict(&rig.target, text.as_bytes(), 0o600, true)
            .unwrap();
        assert_eq!(
            run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
                true
            })
            .await,
            Ok(Saved)
        );
        let expected = fs::read_to_string(&rig.target).unwrap();
        let path = rig.target.clone();
        let peer = rig.peer.clone();
        let watch = tokio::task::spawn_local(async move {
            for _ in 0..200 {
                if fs::read_to_string(&path).unwrap() == text {
                    peer.borrow_mut().reset_on_publish = Some(path);
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            panic!("undo not published");
        });
        let result = run(
            rig.paths.clone(),
            &rig.client,
            PreviewRequest::Undo,
            || async { true },
        )
        .await;
        watch.await.unwrap();
        assert_eq!(result, Err(Unverified));
        assert_eq!(fs::read_to_string(&rig.target).unwrap(), expected);
        assert_eq!(rig.scale(), 1.5);
        assert!(rig.context().can_undo);
    })
    .await;
}

#[tokio::test]
async fn initial_event_cannot_mask_failed_or_missing_reload() {
    run_case(async {
        for disconnect in [false, true] {
            let rig = Rig::new();
            rig.peer.borrow_mut().next_reload_failure = !disconnect;
            rig.peer.borrow_mut().next_reload_disconnect = disconnect;
            let result = run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
                true
            })
            .await;
            assert_eq!(result, Err(Unverified));
            assert!(!rig.target.exists());
            assert_eq!(rig.scale(), 1.25);
        }
    })
    .await;
}

#[tokio::test]
async fn first_override_preserves_fallback_and_never_edits_the_source() {
    run_case(async {
        let rig = Rig::new();
        let path = rig.paths.niri.join("monitor.kdl");
        let fallback = concat!(
            "output \"out-a\" {\n",
            "    scale 1.25 // keep this comment\n",
            "    background-color \"#123456\"\n",
            "    variable-refresh-rate on-demand=true\n",
            "}\n",
            "output \"out-b\" { off; }\n"
        );
        crate::fs_safe::atomic_write_bytes_strict(&path, fallback.as_bytes(), 0o600, true).unwrap();
        let root = format!("{ROOT}include optional=true \"monitor.kdl\"\n");
        fs::write(rig.paths.niri.join("config.kdl"), root).unwrap();
        assert_eq!(
            rig.context().targets["out-a"].refresh,
            RefreshPolicy::OnDemand
        );
        let result = run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
            true
        })
        .await;
        assert_eq!(result, Ok(Saved));
        let actual = fs::read_to_string(&rig.target).unwrap();
        assert_eq!(
            actual,
            fallback
                .split("output \"out-b")
                .next()
                .unwrap()
                .replace("1.25", "1.5")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), fallback);
        assert!(rig.context().can_undo);
        fs::write(&path, fallback.replace("#123456", "#abcdef")).unwrap();
        assert!(!rig.context().can_undo);
        assert_eq!(
            run(
                rig.paths.clone(),
                &rig.client,
                PreviewRequest::Undo,
                || async { true }
            )
            .await,
            Err(NoUndo)
        );
        fs::write(&path, fallback).unwrap();
        assert_eq!(
            run(
                rig.paths.clone(),
                &rig.client,
                PreviewRequest::Undo,
                || async { true }
            )
            .await,
            Ok(Undone)
        );
        assert!(!rig.target.exists());
        assert_eq!(fs::read_to_string(&path).unwrap(), fallback);
    })
    .await;
}

#[tokio::test]
async fn a_changed_manual_source_invalidates_preview_and_preserves_the_new_file() {
    run_case(async {
        let rig = Rig::new();
        let root = format!("{ROOT}include optional=true \"monitor.kdl\"\n");
        fs::write(rig.paths.niri.join("config.kdl"), root).unwrap();
        let path = rig.paths.niri.join("monitor.kdl");
        let text = "output \"out-a\" { scale 1.75; }\n";
        let result = run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
            crate::fs_safe::atomic_write_bytes_strict(&path, text.as_bytes(), 0o600, true).unwrap();
            true
        })
        .await;
        assert_eq!(result, Err(Conflict));
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert_eq!(rig.scale(), 1.25);
        assert!(!rig.target.exists());
    })
    .await;
}
