//! The Studio form, display watchdog and compositor use distinct lifetimes.
//! These private fixtures change identities without changing the visible text,
//! or replace either receipt during an in-flight trial. Never use host paths.

use super::{fixture::*, *};
use crate::fs_safe::atomic_write_bytes_strict;
use crate::niri::display::session::run;
use DisplayError::*;
use PreviewOutcome::*;
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};

fn replace_same(path: &Path) {
    let old = fs::metadata(path).unwrap();
    atomic_write_bytes_strict(path, &fs::read(path).unwrap(), old.mode() & 0o777, true).unwrap();
    assert_ne!(old.ino(), fs::metadata(path).unwrap().ino());
}

fn receipt(rig: &Rig) -> PathBuf {
    rig.paths
        .state
        .read_dir()
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
}

async fn save(rig: &Rig) {
    assert_eq!(
        run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
            true
        })
        .await,
        Ok(Saved)
    );
    assert!(rig.context().can_undo);
}

#[tokio::test]
async fn identical_editor_replacements_invalidate_apply_and_undo_forms_before_ipc() {
    run_case(async {
        let rig = Rig::new();
        save(&rig).await;
        let first_calls = rig.peer.borrow().calls.len();
        for path in [
            rig.target.clone(),
            rig.paths.niri.join("config.kdl"),
            receipt(&rig),
        ] {
            let stale = [rig.request(1.75), rig.undo()];
            replace_same(&path);
            assert!(rig.context().can_undo);
            for request in stale {
                let outcome = run(rig.paths.clone(), &rig.client, request, || async {
                    panic!("stale form")
                })
                .await;
                assert_eq!(outcome, Err(Conflict));
            }
            assert_eq!(rig.peer.borrow().calls.len(), first_calls);
            assert_eq!(rig.scale(), 1.5);
        }
        assert_eq!(
            run(rig.paths.clone(), &rig.client, rig.undo(), || async {
                true
            })
            .await,
            Ok(Undone)
        );
    })
    .await
}

#[tokio::test]
async fn replacing_receipt_during_keep_preserves_newer_history_and_reverts_live_trial() {
    run_case(async {
        let rig = Rig::new();
        save(&rig).await;
        let file = receipt(&rig);
        let current = fs::read(&rig.target).unwrap();
        let outcome = run(rig.paths.clone(), &rig.client, rig.undo(), || async {
            assert_eq!(rig.scale(), 1.25);
            fs::write(&file, b"newer history").unwrap();
            true
        })
        .await;
        assert_eq!(outcome, Err(Conflict));
        assert_eq!(rig.scale(), 1.5);
        assert_eq!(fs::read(&rig.target).unwrap(), current);
        assert_eq!(fs::read(file).unwrap(), b"newer history");
        assert!(!rig.context().can_undo);
    })
    .await
}

#[tokio::test]
async fn same_destination_relink_during_keep_cannot_publish_or_reuse_old_history() {
    run_case(async {
        let mut rig = Rig::new();
        let source = rig.paths.niri.clone();
        let link = source.with_file_name("alias");
        symlink(source.file_name().unwrap(), &link).unwrap();
        rig.paths.niri = link.clone();
        save(&rig).await;
        let file = receipt(&rig);
        let snapshot = fs::read(&file).unwrap();
        let current = fs::read(&rig.target).unwrap();
        let outcome = run(rig.paths.clone(), &rig.client, rig.undo(), || async {
            fs::rename(&link, link.with_file_name("old-alias")).unwrap();
            symlink(source.file_name().unwrap(), &link).unwrap();
            true
        })
        .await;
        assert_eq!(outcome, Err(Conflict));
        assert_eq!(rig.scale(), 1.5);
        assert_eq!(fs::read(&rig.target).unwrap(), current);
        assert_eq!(fs::read(file).unwrap(), snapshot);
        assert!(!rig.context().can_undo);
    })
    .await
}

#[tokio::test]
async fn legacy_records_are_untouched_and_cannot_supply_undo_data() {
    run_case(async {
        let rig = Rig::new();
        save(&rig).await;
        let file = receipt(&rig);
        let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        old["version"] = 1.into();
        old.as_object_mut().unwrap().remove("requested_scales");
        let bytes = serde_json::to_vec(&old).unwrap();
        let name = file
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .replace("undo-v2-", "undo-");
        let legacy = file.with_file_name(name);
        fs::rename(&file, &legacy).unwrap();
        fs::write(&legacy, &bytes).unwrap();
        assert!(!rig.context().can_undo);
        assert_eq!(
            run(rig.paths.clone(), &rig.client, rig.undo(), || async {
                panic!("legacy")
            })
            .await,
            Err(NoUndo)
        );
        assert_eq!(
            run(
                rig.paths.clone(),
                &rig.client,
                rig.request(1.75),
                || async { true }
            )
            .await,
            Ok(Saved)
        );
        assert!(rig.context().can_undo);
        assert_eq!(
            run(rig.paths.clone(), &rig.client, rig.undo(), || async {
                true
            })
            .await,
            Ok(Undone)
        );
        assert_eq!(rig.scale(), 1.5);
        assert_eq!(fs::read(legacy).unwrap(), bytes);
    })
    .await
}
